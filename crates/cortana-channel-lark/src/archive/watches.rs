use std::collections::BTreeMap;

use rusqlite::functions::FunctionFlags;

use super::*;
use crate::{NewWatch, Watch, WatchStatus, WatchTrigger};

/// Register Unicode substring matching because SQLite only folds ASCII by default.
pub(super) fn register(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        "contains_ci",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text = ctx.get::<String>(0)?;
            let filter = ctx.get::<String>(1)?;
            Ok(text.to_lowercase().contains(&filter.to_lowercase()))
        },
    )
}

// The direct chat is evidence of a peer's name even when the CLI only reports an
// open ID in a group. Never associate an owner or bot with a direct chat's name.
const PEER: &str = "m.is_me=0 AND m.is_bot=0 AND m.sender_id<>'' AND m.sender_type IN ('','user')";
const SENDER: &str = "(w.sender_id='' OR m.sender_id=w.sender_id)
    AND (w.sender_name='' OR contains_ci(m.sender_name,w.sender_name)
        OR (m.chat_mode='p2p' AND contains_ci(m.chat_name,w.sender_name))
        OR EXISTS (
            SELECT 1 FROM chats d CROSS JOIN messages p ON p.chat_id=d.chat_id
            WHERE d.mode='p2p' AND contains_ci(d.name,w.sender_name)
              AND p.sender_id=m.sender_id AND p.is_me=0 AND p.is_bot=0
              AND p.sender_id<>'' AND p.sender_type IN ('','user')))";

// Keep the watch and cursor ahead of the message scan. Without this join order,
// SQLite can walk the full chat by timestamp just to satisfy ORDER BY.
fn matches_sql() -> String {
    format!(
        "FROM watches w
        LEFT JOIN watch_cursors c ON c.watch_id=w.id AND c.chat_id=?1
        CROSS JOIN messages m ON m.chat_id=?1 AND m.id>COALESCE(c.last_seq,w.created_after_seq)
        WHERE w.status='active' AND (w.expires_at IS NULL OR w.expires_at>?2)
          AND (w.chat_id='' OR w.chat_id=?1)
          AND {PEER} AND m.create_ts>0 AND (w.chat_name='' OR contains_ci(m.chat_name,w.chat_name))
          AND (w.keyword='' OR contains_ci(m.content,w.keyword)) AND {SENDER}"
    )
}

/// Check for remaining batches without reading their context or attachments.
pub(super) fn has_matches(conn: &Connection, chat_id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT EXISTS(SELECT 1 {})", matches_sql()))?
        .query_row(params![chat_id, now()], |row| row.get(0))
}

fn known_chats(conn: &Connection, watch_id: Option<i64>) -> rusqlite::Result<Vec<Chat>> {
    // A keyword alone cannot identify a chat for fast polling. Chat filters can
    // identify one even before the watched sender has ever spoken there.
    // Group peers first so alias checks run once per distinct sender and name.
    rows(
        conn,
        &format!(
            "SELECT DISTINCT c.chat_id,c.name,c.mode FROM watches w CROSS JOIN chats c
        WHERE w.status='active' AND (?1 IS NULL OR w.id=?1)
          AND (w.chat_id='' OR w.chat_id=c.chat_id)
          AND (w.chat_name='' OR contains_ci(c.name,w.chat_name))
          AND (w.chat_id<>'' OR w.chat_name<>''
            OR (w.sender_name<>'' AND c.mode='p2p' AND contains_ci(c.name,w.sender_name))
            OR ((w.sender_id<>'' OR w.sender_name<>'') AND EXISTS (
                SELECT 1 FROM (
                    SELECT m.sender_id,m.sender_name,c.mode AS chat_mode,c.name AS chat_name
                    FROM messages m WHERE m.chat_id=c.chat_id AND {PEER}
                    GROUP BY m.sender_id,m.sender_name
                ) m WHERE {SENDER})))
        ORDER BY c.chat_id"
        ),
        [watch_id],
        |row| {
            Ok(Chat {
                chat_id: row.get(0)?,
                name: row.get(1)?,
                mode: row.get(2)?,
            })
        },
    )
}

fn expire(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE watches SET status='expired',updated_at=?1
         WHERE status='active' AND expires_at IS NOT NULL AND expires_at<=?1",
        [now()],
    )?;
    Ok(())
}

fn watch(row: &Row<'_>) -> rusqlite::Result<Watch> {
    let status = match row.get_ref("status")?.as_str()? {
        "active" => WatchStatus::Active,
        "done" => WatchStatus::Done,
        "cancelled" => WatchStatus::Cancelled,
        "expired" => WatchStatus::Expired,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(Watch {
        id: row.get("id")?,
        chat_id: row.get("chat_id")?,
        chat_name: row.get("chat_name")?,
        sender_id: row.get("sender_id")?,
        sender_name: row.get("sender_name")?,
        keyword: row.get("keyword")?,
        instruction: row.get("instruction")?,
        origin: row.get("origin")?,
        thread: row.get("thread")?,
        once: row.get("once")?,
        created_after_seq: row.get("created_after_seq")?,
        expires_at: row.get("expires_at")?,
        status,
        trigger_count: row.get("trigger_count")?,
        last_message_id: row.get("last_message_id")?,
        last_triggered_at: row.get("last_triggered_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

impl LarkArchive {
    /// Save a validated watch starting after the current archive sequence and
    /// return it with the known chats selected for fast polling.
    pub async fn create_watch(&self, request: NewWatch) -> Result<(Watch, Vec<Chat>)> {
        let invalid = |reason| archive_error(io::Error::new(io::ErrorKind::InvalidInput, reason));
        if request.instruction.trim().is_empty()
            || request.origin.trim().is_empty()
            || request.thread.trim().is_empty()
        {
            return Err(invalid("监听指令、来源会话和话题不能为空。"));
        }
        if [
            &request.chat_id,
            &request.chat_name,
            &request.sender_id,
            &request.sender_name,
            &request.keyword,
        ]
        .iter()
        .all(|s| s.trim().is_empty())
        {
            return Err(invalid("请至少指定一个会话、发送者或关键词。"));
        }
        self.run(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT INTO watches(chat_id,chat_name,sender_id,sender_name,keyword,instruction,
                    origin,thread,once,expires_at,created_after_seq,status,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,
                    COALESCE((SELECT MAX(id) FROM messages),0),'active',?11,?11)",
                params![
                    request.chat_id.trim(),
                    request.chat_name.trim(),
                    request.sender_id.trim(),
                    request.sender_name.trim(),
                    request.keyword.trim(),
                    request.instruction.trim(),
                    request.origin.trim(),
                    request.thread.trim(),
                    request.once,
                    request.expires_at,
                    now()
                ],
            )?;
            let id = tx.last_insert_rowid();
            expire(&tx)?;
            let saved = tx.query_row("SELECT * FROM watches WHERE id=?", [id], watch)?;
            let chats = known_chats(&tx, Some(id))?;
            tx.commit()?;
            Ok((saved, chats))
        })
        .await
    }

    /// List watches newest first, expiring overdue watches before filtering.
    pub async fn list_watches(&self, include_inactive: bool, limit: usize) -> Result<Vec<Watch>> {
        self.run(move |conn| {
            expire(conn)?;
            rows(
                conn,
                "SELECT * FROM watches WHERE ? OR status='active' ORDER BY id DESC LIMIT ?",
                params![include_inactive, sql_limit(limit)],
                watch,
            )
        })
        .await
    }

    /// Stop a watch, returning whether it was still active.
    pub async fn cancel_watch(&self, id: i64) -> Result<bool> {
        self.run(move |conn| {
            expire(conn)?;
            Ok(conn.execute(
                "UPDATE watches SET status='cancelled',updated_at=? WHERE id=? AND status='active'",
                params![now(), id],
            )? != 0)
        })
        .await
    }

    /// Return all unexpired active watches.
    pub async fn active_watches(&self) -> Result<Vec<Watch>> {
        self.list_watches(false, usize::MAX).await
    }

    /// Return archived chats identified by an active watch's chat or peer filters.
    pub async fn watched_chats(&self) -> Result<Vec<Chat>> {
        self.run(|conn| {
            expire(conn)?;
            known_chats(conn, None)
        })
        .await
    }

    /// Recheck status and expiry immediately before dispatching a captured batch.
    pub(crate) async fn watch_is_active(&self, id: i64) -> Result<bool> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM watches WHERE id=? AND status='active'
               AND (expires_at IS NULL OR expires_at>?))",
                params![id, now()],
                |row| row.get(0),
            )
        })
        .await
    }

    /// Read unacknowledged peer messages in one chat, grouped by watch without
    /// advancing any cursor. Repeated reads retry the batch until completion.
    pub async fn pending_watch_triggers(&self, chat_id: &str) -> Result<Vec<WatchTrigger>> {
        let chat_id = chat_id.to_owned();
        self.run(move |conn| {
            expire(conn)?;
            let tx = conn.transaction()?;
            let mut batches = BTreeMap::<i64, Vec<Message>>::new();
            {
                let mut stmt = tx.prepare_cached(&format!(
                    "SELECT w.id AS watch_id,m.* {} ORDER BY m.create_ts,m.id",
                    matches_sql()
                ))?;
                let mut rows = stmt.query(params![chat_id, now()])?;
                while let Some(row) = rows.next()? {
                    batches
                        .entry(row.get("watch_id")?)
                        .or_default()
                        .push(message(row)?);
                }
            }
            let mut triggers = Vec::new();
            for (id, messages) in batches {
                let watch = tx.query_row("SELECT * FROM watches WHERE id=?", [id], watch)?;
                let first = &messages[0];
                let mut context = context_side(&tx, first, true, 12)?;
                context.reverse();
                let reply_to = missing_parent(&tx, &messages, &context)?;
                let mut resources = Vec::new();
                let mut max_seq = first.id;
                for item in &messages {
                    max_seq = max_seq.max(item.id);
                    resources.extend(attachments(&tx, &item.message_id)?);
                }
                triggers.push(WatchTrigger {
                    watch,
                    chat_id: chat_id.clone(),
                    chat_name: first.chat_name.clone(),
                    chat_mode: first.chat_mode.clone(),
                    messages,
                    context,
                    reply_to,
                    attachments: resources,
                    max_seq,
                });
            }
            tx.commit()?;
            Ok(triggers)
        })
        .await
    }

    /// Acknowledge a successfully enqueued batch, silencing its passive actions
    /// atomically. Returns false for inactive watches or already committed batches.
    pub async fn complete_watch_trigger(
        &self,
        watch_id: i64,
        chat_id: &str,
        max_seq: i64,
        matched_message_ids: &[String],
    ) -> Result<bool> {
        let chat_id = chat_id.to_owned();
        let ids = matched_message_ids.to_owned();
        self.run(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            expire(&tx)?;
            let stamp = now();
            let Some(last) = ids.last() else { return Ok(false) };
            let changed = tx.execute(
                "UPDATE watches SET trigger_count=trigger_count+1, last_message_id=?1,
                    last_triggered_at=?2, updated_at=?2, status=CASE WHEN once=1 THEN 'done' ELSE status END
                 WHERE id=?3 AND status='active' AND ?4>COALESCE(
                    (SELECT last_seq FROM watch_cursors WHERE watch_id=?3 AND chat_id=?5),created_after_seq)",
                params![last,stamp,watch_id,max_seq,chat_id],
            )?;
            if changed == 0 {
                tx.commit()?;
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO watch_cursors(watch_id,chat_id,last_seq,updated_at) VALUES(?,?,?,?)
                 ON CONFLICT(watch_id,chat_id) DO UPDATE SET
                    last_seq=MAX(last_seq,excluded.last_seq),updated_at=excluded.updated_at",
                params![watch_id,chat_id,max_seq,stamp],
            )?;
            for id in ids {
                tx.prepare_cached("UPDATE actions SET status='silent',reason='handled_by_watch',updated_at=?
                    WHERE chat_id=? AND message_id=? AND status IN ('pending','failed')")?
                    .execute(params![stamp,chat_id,id])?;
            }
            tx.commit()?;
            Ok(true)
        }).await
    }
}
