use super::*;

fn request() -> NewWatch {
    NewWatch {
        instruction: "  Summarize the reply.  ".into(),
        origin: "cli".into(),
        thread: "owner~t1".into(),
        ..NewWatch::default()
    }
}

fn attachment(id: &str) -> Attachment {
    Attachment {
        message_id: id.into(),
        kind: "file".into(),
        key: "key".into(),
        name: "design.pdf".into(),
        path: "private/design.pdf".into(),
        bytes: 42,
    }
}

fn ids(messages: &[Message]) -> Vec<&str> {
    messages.iter().map(|m| m.message_id.as_str()).collect()
}

#[tokio::test]
async fn group_direct_replies_require_same_chat_owner_or_cortana_and_include_surroundings() {
    let fake = Fake::new();
    let client = LarkClient::open(fake.config()).await.unwrap();
    let archive = client.archive();
    let other = chat("other", "group");
    let c = chat("group", "group");
    archive
        .ingest(
            other.clone(),
            vec![message(&other, "outside", "ou_owner", 1, "elsewhere")],
            None,
        )
        .await
        .unwrap();
    let mut bot = message(&c, "bot", "ou_owner", 2, "[Cortana 代答] 版本");
    bot.is_bot = true;
    let mut messages = vec![bot, message(&c, "peer", "ou_other", 3, "unrelated")];
    for (id, parent) in [
        ("yes", "owner"),
        ("no", "peer"),
        ("cross", "outside"),
        ("missing", ""),
    ] {
        let mut m = message(&c, id, "ou_peer", 4, "question");
        m.reply_to_id = Some(parent.into());
        messages.push(m);
    }
    // Same timestamp, with the owner parent returned after the reply.
    messages.push(message(&c, "owner", "ou_owner", 4, "original"));
    archive.ingest(c.clone(), messages, None).await.unwrap();
    for id in ["no", "cross", "missing"] {
        assert!(archive.action(id).await.unwrap().is_none());
    }
    let first = archive
        .latest_actionable(&c.chat_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.message.message_id, "yes");
    assert_eq!(first.reply_to.as_ref().unwrap().message_id, "owner");
    assert!(client.allows_auto_reply(&first.message).await.unwrap());
    let mut burst: Vec<_> = (5..=17)
        .map(|n| message(&c, &format!("m{n}"), "ou_other", n, "context"))
        .collect();
    let mut target = message(&c, "target", "ou_peer", 18, "follow up");
    target.reply_to_id = Some("bot".into());
    burst.push(target);
    burst.extend((18..=24).map(|n| message(&c, &format!("m{n}"), "ou_owner", n, "owner update")));
    archive.ingest(c.clone(), burst, None).await.unwrap();
    archive
        .record_attachment(attachment("target"))
        .await
        .unwrap();
    let item = archive
        .latest_actionable(&c.chat_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.message.message_id, "target");
    assert!(item.reply_to.as_ref().unwrap().is_bot);
    assert_eq!(item.context.len(), 12);
    assert_eq!(item.context[0].message_id, "m6");
    assert_eq!(ids(&item.after), ["m18", "m19", "m20", "m21", "m22", "m23"]);
    assert_eq!(item.attachments, [attachment("target")]);
    assert_eq!(
        client.pre_send_check(&item, true).await.unwrap(),
        PreSendDecision::Proceed
    );
}

#[tokio::test]
async fn assessment_failures_share_the_bounded_automatic_retry_queue() {
    let fake = Fake::new();
    let client = LarkClient::open(fake.config()).await.unwrap();
    let archive = client.archive();
    let c = chat("test", "p2p");
    seed(&client, &c, "question").await;
    for attempt in 1..=3 {
        archive
            .record_assessment_failure("question", "triage_error", "rate limit", true)
            .await
            .unwrap();
        let action = archive.action("question").await.unwrap().unwrap();
        assert_eq!(action.status, ActionStatus::Failed);
        assert_eq!(action.retry_count, attempt);
        assert_eq!(action.last_error.as_deref(), Some("rate limit"));
        assert_eq!(
            archive.retry_chats().await.unwrap().contains(&c),
            attempt < 3
        );
        assert_eq!(
            archive
                .latest_actionable(&c.chat_id)
                .await
                .unwrap()
                .is_some(),
            attempt < 3
        );
    }
}

#[tokio::test]
async fn watch_lifecycle_excludes_old_messages_and_expires_or_cancels_rules() {
    let fake = Fake::new();
    let archive = LarkArchive::open(&fake.0).await.unwrap();
    let c = chat("room", "group");
    let old = archive
        .ingest(
            c.clone(),
            vec![message(&c, "old", "ou_peer", 99, "before")],
            None,
        )
        .await
        .unwrap();
    let valid = NewWatch {
        chat_id: " room ".into(),
        ..request()
    };
    for invalid in [
        NewWatch {
            keyword: " ".into(),
            ..request()
        },
        NewWatch {
            instruction: " ".into(),
            ..valid.clone()
        },
        NewWatch {
            origin: " ".into(),
            ..valid.clone()
        },
        NewWatch {
            thread: String::new(),
            ..valid.clone()
        },
    ] {
        assert!(archive.create_watch(invalid).await.is_err());
    }
    let (watch, known) = archive.create_watch(valid.clone()).await.unwrap();
    assert_eq!(known, std::slice::from_ref(&c));
    assert_eq!(watch.instruction, "Summarize the reply.");
    assert_eq!(watch.chat_id, "room");
    assert_eq!(watch.created_after_seq, old[0].id);
    assert!(
        archive
            .pending_watch_triggers("room")
            .await
            .unwrap()
            .is_empty()
    );
    let (expired, _) = archive
        .create_watch(NewWatch {
            expires_at: Some(now()),
            ..valid
        })
        .await
        .unwrap();
    assert_eq!(
        archive.list_watches(true, 1).await.unwrap()[0].status,
        WatchStatus::Expired
    );
    assert!(!archive.cancel_watch(expired.id).await.unwrap());
    assert_eq!(
        archive.active_watches().await.unwrap(),
        std::slice::from_ref(&watch)
    );
    archive
        .ingest(
            c.clone(),
            vec![message(&c, "late", "ou_peer", 1, "arrived late")],
            None,
        )
        .await
        .unwrap();
    let trigger = archive
        .pending_watch_triggers("room")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(ids(&trigger.messages), ["late"]);
    assert!(archive.cancel_watch(watch.id).await.unwrap());
    assert!(!archive.cancel_watch(watch.id).await.unwrap());
    assert!(
        !archive
            .complete_watch_trigger(watch.id, "room", trigger.max_seq, &["late".into()])
            .await
            .unwrap()
    );
    assert!(archive.watched_chats().await.unwrap().is_empty());
    assert!(
        archive
            .pending_watch_triggers("room")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        archive.list_watches(true, 2).await.unwrap()[1].status,
        WatchStatus::Cancelled
    );
}

#[tokio::test]
async fn watches_match_only_new_human_peers_and_resolve_private_names_in_groups() {
    let fake = Fake::new();
    let db = LarkArchive::open(&fake.0).await.unwrap();
    let mut dm = chat("dm", "p2p");
    dm.name = "Élodie".into();
    let group = chat("Alpha", "group");
    let by_name = NewWatch {
        sender_name: "élOd".into(),
        ..request()
    };
    db.create_watch(by_name.clone()).await.unwrap();
    let mut direct = message(&dm, "direct", "ou_123", 1, "hello");
    direct.sender_name = direct.sender_id.clone();
    db.ingest(dm.clone(), vec![direct], None).await.unwrap();
    assert_eq!(
        ids(&db.pending_watch_triggers("dm").await.unwrap()[0].messages),
        ["direct"]
    );
    let (combo, _) = db
        .create_watch(NewWatch {
            chat_id: "Alpha".into(),
            chat_name: "ALPH".into(),
            sender_id: "ou_123".into(),
            keyword: "ÄBC".into(),
            ..by_name.clone()
        })
        .await
        .unwrap();
    for wrong in [
        NewWatch {
            chat_id: "alpha".into(),
            ..request()
        },
        NewWatch {
            chat_name: "beta".into(),
            ..request()
        },
        NewWatch {
            sender_id: "OU_123".into(),
            ..request()
        },
        NewWatch {
            sender_name: "bob".into(),
            ..request()
        },
        NewWatch {
            keyword: "xyz".into(),
            ..request()
        },
    ] {
        db.create_watch(wrong).await.unwrap();
    }
    let mut group_message = message(&group, "match", "ou_123", 4, "xÄbc!");
    group_message.sender_name = "ou_123".into();
    let mut named_peer = message(&group, "named", "ou_different", 5, "äbc");
    named_peer.sender_name = "ÉLODIE".into();
    let mut bot = group_message.clone();
    bot.is_bot = true;
    bot.message_id = "bot".into();
    let mut app = group_message.clone();
    app.message_id = "app".into();
    app.sender_type = "app".into();
    db.ingest(
        group.clone(),
        vec![
            bot,
            app,
            group_message,
            named_peer,
            message(&group, "zero", "ou_123", 0, "äbc"),
            message(&group, "owner", "ou_owner", 2, "äbc"),
            message(&group, "other", "ou_123", 3, "other"),
        ],
        None,
    )
    .await
    .unwrap();
    let triggers = db.pending_watch_triggers("Alpha").await.unwrap();
    assert_eq!(triggers.len(), 2);
    assert_eq!(ids(&triggers[0].messages), ["other", "match", "named"]);
    assert_eq!(triggers[1].watch.id, combo.id);
    assert_eq!(ids(&triggers[1].messages), ["match"]);
    assert!(db.action("match").await.unwrap().is_none());
    assert!(db.has_pending("Alpha", None).await.unwrap());
    let (_, known) = db.create_watch(by_name).await.unwrap();
    assert_eq!(known, [group, dm]);
}

#[tokio::test]
async fn burst_acknowledgement_is_per_chat_and_uses_insertion_order_for_late_arrivals() {
    let fake = Fake::new();
    let db = LarkArchive::open(&fake.0).await.unwrap();
    let a = chat("a", "p2p");
    let b = chat("b", "p2p");
    let history = (1..=14)
        .map(|n| message(&a, &format!("h{n}"), "ou_owner", n, "context"))
        .collect();
    db.ingest(a.clone(), history, None).await.unwrap();
    let (watch, _) = db
        .create_watch(NewWatch {
            sender_id: "ou_peer".into(),
            ..request()
        })
        .await
        .unwrap();
    db.ingest(
        b.clone(),
        vec![message(&b, "b1", "ou_peer", 10, "other chat")],
        None,
    )
    .await
    .unwrap();
    db.ingest(
        a.clone(),
        vec![message(&a, "later", "ou_peer", 20, "later")],
        None,
    )
    .await
    .unwrap();
    let mut early = message(&a, "early", "ou_peer", 15, "early");
    early.reply_to_id = Some("h1".into());
    db.ingest(a.clone(), vec![early], None).await.unwrap();
    db.record_attachment(attachment("later")).await.unwrap();
    db.record_assessment_failure("early", "verify_error", "offline", true)
        .await
        .unwrap();
    let pending = db.pending_watch_triggers("a").await.unwrap();
    assert_eq!(pending.len(), 1);
    let batch = &pending[0];
    assert_eq!(batch.max_seq, batch.messages[0].id);
    assert_eq!(ids(&batch.messages), ["early", "later"]);
    assert_eq!(batch.context.len(), 12);
    assert_eq!(batch.context[0].message_id, "h3");
    assert_eq!(batch.reply_to.as_ref().unwrap().message_id, "h1");
    assert_eq!(batch.attachments, [attachment("later")]);
    let ids = ["early".into(), "later".into()];
    assert!(
        db.complete_watch_trigger(watch.id, "a", batch.max_seq, &ids)
            .await
            .unwrap()
    );
    assert!(
        !db.complete_watch_trigger(watch.id, "a", batch.max_seq, &ids)
            .await
            .unwrap()
    );
    assert!(db.pending_watch_triggers("a").await.unwrap().is_empty());
    for id in &ids {
        let action = db.action(id).await.unwrap().unwrap();
        assert_eq!(action.status, ActionStatus::Silent);
        assert_eq!(action.assessment.reason, "handled_by_watch");
    }
    assert!(db.latest_actionable("a").await.unwrap().is_none());
    let b1 = db.pending_watch_triggers("b").await.unwrap().pop().unwrap();
    assert_eq!(b1.watch.trigger_count, 1);
    assert_eq!(b1.watch.last_message_id.as_deref(), Some("later"));
    assert!(b1.watch.last_triggered_at.is_some());
    assert!(b1.max_seq < batch.max_seq);
    assert!(
        db.complete_watch_trigger(watch.id, "b", b1.max_seq, &["b1".into()])
            .await
            .unwrap()
    );
    db.ingest(
        a.clone(),
        vec![message(&a, "again", "ou_peer", 16, "new")],
        None,
    )
    .await
    .unwrap();
    let again = db.pending_watch_triggers("a").await.unwrap();
    assert_eq!(again[0].messages.len(), 1);
    assert_eq!(again[0].messages[0].message_id, "again");
    assert_eq!(again[0].watch.trigger_count, 2);
}

#[tokio::test]
async fn fast_poll_adds_archived_and_newly_named_chats_but_skips_ignored_ones() {
    let fake = Fake::new();
    let client = LarkClient::open(LarkConfig {
        fast_poll_chats: 1,
        ignore_chat_ids: ["ignored".into()].into(),
        ..fake.config()
    })
    .await
    .unwrap();
    let db = client.archive();
    let owner = client.identify().await.unwrap();
    for id in [
        "stored",
        "ignored",
        "cold",
        "renamed",
        "private",
        "bob_dm",
        "peer_room",
    ] {
        let c = chat(id, if id == "bob_dm" { "p2p" } else { "group" });
        let messages = if id == "peer_room" {
            vec![message(&c, "prior", "ou_prior", 1, "older")]
        } else {
            vec![]
        };
        db.ingest(c, messages, Some(1)).await.unwrap();
    }
    for rule in [
        NewWatch {
            chat_id: "stored".into(),
            sender_name: "bob".into(),
            ..request()
        },
        NewWatch {
            chat_id: "ignored".into(),
            ..request()
        },
        NewWatch {
            chat_name: "RELEASE".into(),
            ..request()
        },
        NewWatch {
            sender_name: "alice".into(),
            ..request()
        },
        NewWatch {
            sender_id: "ou_prior".into(),
            ..request()
        },
    ] {
        db.create_watch(rule).await.unwrap();
    }
    fake.output(
        "chats",
        json!({"chats":[
            {"chat_id":"hot"},{"chat_id":"cold"},{"chat_id":"renamed","name":"Release notes"},
            {"chat_id":"private","name":"Alice","chat_mode":"p2p"},
            {"chat_id":"bob_dm","name":"Bob","chat_mode":"p2p"},{"chat_id":"ignored"}
        ]}),
    );
    let (polled, error) = client.poll_tick(false, &owner).await.unwrap();
    assert!(error.is_none());
    assert_eq!(
        polled.into_iter().collect::<HashSet<_>>(),
        ["hot", "stored", "peer_room", "renamed", "private"]
            .map(String::from)
            .into()
    );
    assert_eq!(fake.call_count("messages-ignored"), 0);
}

struct CaptureWatches {
    events: mpsc::UnboundedSender<(String, bool)>,
    attempts: AtomicUsize,
    fail_first: bool,
    pause_first: Option<Arc<Notify>>,
}

#[async_trait]
impl Handler for CaptureWatches {
    fn on_messages_archived(&self, _: usize) {}

    async fn handle_watch_trigger(
        &self,
        trigger: WatchTrigger,
        _: &LarkClient,
    ) -> Result<(), PollError> {
        self.events
            .send((trigger.messages[0].message_id.clone(), true))
            .unwrap();
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            if let Some(pause) = &self.pause_first {
                pause.notified().await;
            }
            if self.fail_first {
                return Err(PollError::Local("enqueue failed".into()));
            }
        }
        Ok(())
    }

    async fn handle_actionable(
        &self,
        item: ActionableMessage,
        client: &LarkClient,
    ) -> Result<(), PollError> {
        client
            .archive()
            .mark_done(&item.message.message_id, "passive")
            .await?;
        self.events.send((item.message.message_id, false)).unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn once_watch_only_enqueues_once_across_concurrent_chat_workers() {
    let fake = Fake::new();
    fake.output(
        "chats",
        json!({"chats":[{"chat_id":"a","chat_mode":"p2p"},{"chat_id":"b","chat_mode":"p2p"}]}),
    );
    for id in ["a", "b"] {
        fake.output(
            &format!("messages-{id}"),
            json!({"messages":[raw(id,"ou_peer","go")]}),
        );
    }
    let client = LarkClient::open(fake.config()).await.unwrap();
    let db = client.archive();
    db.create_watch(NewWatch {
        once: true,
        keyword: "go".into(),
        ..request()
    })
    .await
    .unwrap();
    let (events, mut next) = mpsc::unbounded_channel();
    let (stop, run, _states) = start_polling(
        &client,
        CaptureWatches {
            events,
            attempts: AtomicUsize::new(0),
            fail_first: false,
            pause_first: None,
        },
    );
    let (claimed, is_watch) = poll_result(next.recv()).await.unwrap();
    let (other, passive) = poll_result(next.recv()).await.unwrap();
    assert!(is_watch && !passive);
    assert_ne!(claimed, other);
    let watch = db.list_watches(true, 1).await.unwrap().pop().unwrap();
    assert_eq!(watch.status, WatchStatus::Done);
    assert_eq!(watch.trigger_count, 1);
    assert_eq!(
        db.action(&claimed)
            .await
            .unwrap()
            .unwrap()
            .assessment
            .reason,
        "handled_by_watch"
    );
    assert!(
        !db.complete_watch_trigger(watch.id, &other, 10, std::slice::from_ref(&other))
            .await
            .unwrap()
    );
    stop.send(()).unwrap();
    poll_result(run).await.unwrap().unwrap();
}

#[tokio::test]
async fn enqueue_failure_retries_on_next_poll_without_releasing_the_message_to_passive_reply() {
    let fake = Fake::new();
    fake.output(
        "chats",
        json!({"chats":[{"chat_id":"a","chat_mode":"p2p"}]}),
    );
    fake.output(
        "messages-a",
        json!({"messages":[raw("target","ou_peer","go")]}),
    );
    let client = LarkClient::open(fake.config()).await.unwrap();
    let db = client.archive();
    db.create_watch(NewWatch {
        chat_id: "a".into(),
        ..request()
    })
    .await
    .unwrap();
    let (events, mut next) = mpsc::unbounded_channel();
    let (stop, run, _states) = start_polling(
        &client,
        CaptureWatches {
            events,
            attempts: AtomicUsize::new(0),
            fail_first: true,
            pause_first: None,
        },
    );
    assert_eq!(
        poll_result(next.recv()).await.unwrap(),
        ("target".into(), true)
    );
    assert_eq!(db.pending_watch_triggers("a").await.unwrap().len(), 1);
    assert_eq!(
        db.action("target").await.unwrap().unwrap().status,
        ActionStatus::Pending
    );
    advance_poll_clock(client.config().poll_interval_secs).await;
    assert_eq!(
        poll_result(next.recv()).await.unwrap(),
        ("target".into(), true)
    );
    poll_result(async {
        while db.has_pending("a", None).await.unwrap() {
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(db.active_watches().await.unwrap()[0].trigger_count, 1);
    assert_eq!(
        db.action("target").await.unwrap().unwrap().status,
        ActionStatus::Silent
    );
    stop.send(()).unwrap();
    poll_result(run).await.unwrap().unwrap();
}

#[tokio::test]
async fn worker_rechecks_watch_only_group_messages_arriving_while_enqueue_is_busy() {
    let fake = Fake::new();
    fake.output(
        "chats",
        json!({"chats":[{"chat_id":"group","chat_mode":"group"}]}),
    );
    fake.output(
        "messages-group",
        json!({"messages":[raw("first","ou_peer","one")]}),
    );
    let client = LarkClient::open(fake.config()).await.unwrap();
    let db = client.archive();
    db.create_watch(NewWatch {
        chat_id: "group".into(),
        ..request()
    })
    .await
    .unwrap();
    let (events, mut next) = mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    let (stop, run, _states) = start_polling(
        &client,
        CaptureWatches {
            events,
            attempts: AtomicUsize::new(0),
            fail_first: false,
            pause_first: Some(release.clone()),
        },
    );
    assert_eq!(
        poll_result(next.recv()).await.unwrap(),
        ("first".into(), true)
    );
    let c = chat("group", "group");
    db.ingest(
        c.clone(),
        vec![message(&c, "second", "ou_peer", 2, "two")],
        None,
    )
    .await
    .unwrap();
    release.notify_one();
    assert_eq!(
        poll_result(next.recv()).await.unwrap(),
        ("second".into(), true)
    );
    assert_eq!(fake.call_count("chats"), 1);
    stop.send(()).unwrap();
    poll_result(run).await.unwrap().unwrap();
}
