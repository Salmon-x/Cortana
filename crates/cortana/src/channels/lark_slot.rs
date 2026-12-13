use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};

use cortana_channel_lark::{CliError, Identity, LarkCli, LarkConfig, PollStatus};
use cortana_core::BoxError;
use serde_json::{Value, json};
use tokio::{
    sync::{Mutex as AsyncMutex, oneshot},
    time,
};

use crate::{
    app::App,
    claude_prompts::Owners,
    config::LarkSetup,
    config_write::ChannelError,
    lark::{ActiveLark, LARK, LarkHandler},
};

use super::{
    Host,
    lease::{Holder, Lease},
    now,
    supervisor::{Phase, Recent, Session, StopReason},
};

const EXTERNAL_RECHECK: Duration = Duration::from_secs(2);

pub(super) async fn verify_lark(settings: &LarkSetup) -> Result<(), ChannelError> {
    LarkCli::new(settings.config.clone())
        .whoami()
        .await
        .map(|_| ())
        .map_err(|error| {
            let code = match error {
                CliError::CliMissing => "lark_cli_missing",
                CliError::Unauthorized(_) => "lark_unauthorized",
                CliError::Transient { .. } => "verify_unreachable",
                CliError::Other(_) => "invalid",
            };
            ChannelError::new(code, error.to_string())
        })
}

pub(super) struct LarkSlot {
    shared: Arc<Shared>,
    worker: AsyncMutex<Option<Session>>,
}

struct Shared {
    app: Arc<App>,
    owners: Arc<Owners>,
    host: Host,
    data_dir: PathBuf,
    info: Mutex<Info>,
}

struct Info {
    phase: Phase,
    detail: String,
    since: u64,
    holder: Option<Holder>,
    identity: Option<Identity>,
    retry_at: Option<u64>,
    pending_reload: bool,
    recent: VecDeque<Recent>,
}

impl LarkSlot {
    pub(super) fn new(app: Arc<App>, owners: Arc<Owners>, host: Host, data_dir: PathBuf) -> Self {
        let (phase, detail) = starting(app.lark.current().as_deref());
        Self {
            shared: Arc::new(Shared {
                app,
                owners,
                host,
                data_dir,
                info: Mutex::new(Info {
                    phase,
                    detail: detail.into(),
                    since: now(),
                    holder: None,
                    identity: None,
                    retry_at: None,
                    pending_reload: false,
                    recent: VecDeque::new(),
                }),
            }),
            worker: AsyncMutex::default(),
        }
    }

    pub(super) fn snapshot(&self) -> Value {
        self.shared.snapshot(&self.shared.info.lock().unwrap())
    }

    pub(super) fn observe_disk(&self, settings: Option<LarkSetup>) {
        let settings = self.shared.app.lark.resolve(settings);
        let current = self.shared.app.lark.current();
        self.shared.info.lock().unwrap().pending_reload =
            current.as_ref().map(|active| &active.setup) != settings.as_ref();
    }

    pub(super) async fn start(&self) {
        let mut worker = self.worker.lock().await;
        if worker.is_none() {
            *worker = self.spawn();
        }
    }

    pub(super) async fn shutdown(&self) {
        Session::stop(&mut *self.worker.lock().await, StopReason::Shutdown).await;
    }

    pub(super) async fn run_cli(&self, shutdown: impl Future<Output = ()>) -> Result<(), BoxError> {
        self.start().await;
        Session::until(&mut *self.worker.lock().await, shutdown, "飞书已停用。").await
    }

    pub(super) async fn apply(&self, settings: Option<LarkSetup>, force: bool) {
        let mut worker = self.worker.lock().await;
        let settings = self.shared.app.lark.resolve(settings);
        let current = self.shared.app.lark.current();
        self.shared.info.lock().unwrap().pending_reload = false;
        if !force && current.as_ref().map(|active| &active.setup) == settings.as_ref() {
            return;
        }
        self.shared.app.lark.configure(settings);
        Session::stop(&mut worker, StopReason::Reload).await;
        let current = self.shared.app.lark.current();
        let (phase, detail) = starting(current.as_deref());
        self.shared.publish(phase, detail, None, None, None);
        *worker = self.spawn();
    }

    fn spawn(&self) -> Option<Session> {
        let active = self
            .shared
            .app
            .lark
            .current()
            .filter(|active| active.setup.enabled)?;
        let shared = self.shared.clone();
        Some(Session::spawn(move |stop| shared.run(active, stop)))
    }
}

impl Shared {
    fn snapshot(&self, info: &Info) -> Value {
        let active = self.app.lark.current();
        let defaults = LarkConfig::default();
        let config = active
            .as_ref()
            .map_or(&defaults, |active| &active.setup.config);
        let ordered = |entries: &std::collections::HashSet<String>| {
            let mut list: Vec<_> = entries.iter().cloned().collect();
            list.sort_unstable();
            list
        };
        json!({
            "name": LARK, "label": "飞书", "configured": active.is_some(),
            "enabled": active.as_ref().is_some_and(|active| active.setup.enabled),
            "state": info.phase, "detail": info.detail, "since": info.since,
            "holder": info.holder, "retry_at": info.retry_at, "pending_reload": info.pending_reload,
            "identity": info.identity.as_ref().map(|identity| json!({
                "username": if identity.name.is_empty() { &identity.open_id } else { &identity.name },
            })),
            "settings": {
                "command": active.as_ref().map_or("lark-cli", |active| active.setup.command.as_str()),
                "auto_reply": config.auto_reply,
                "poll_interval_secs": config.poll_interval_secs,
                "full_poll_interval_secs": config.full_poll_interval_secs,
                "download_attachments": config.download_attachments,
                "fetch_docs": config.fetch_docs,
                "fast_poll_chats": config.fast_poll_chats,
                "max_chats": config.max_chats,
                "poll_concurrency": config.poll_concurrency,
                "lookback_hours": config.lookback_hours,
                "overlap_secs": config.overlap_secs,
                "cli_timeout_secs": config.cli_timeout_secs,
                "ignore_chat_ids": ordered(&config.ignore_chat_ids),
                "identity_prefix": config.identity_prefix,
                "min_confidence": config.min_confidence,
                "max_auto_replies_per_chat_6h": config.max_auto_replies_per_chat_6h,
                "pre_send_min_interval_secs": config.pre_send_min_interval_secs,
                "never_auto_reply_chats": ordered(&config.never_auto_reply_chats),
                "never_auto_reply_senders": ordered(&config.never_auto_reply_senders),
                "max_attachment_bytes": config.max_attachment_bytes,
                "doc_cache_ttl_secs": config.doc_cache_ttl_secs,
            },
            "fields": [
                {"key": "command", "kind": "text", "label": "lark-cli 命令", "required": true},
                {"key": "auto_reply", "kind": "bool", "label": "自动代答"},
                {"key": "poll_interval_secs", "kind": "integer", "label": "快速轮询间隔（秒）", "required": true, "help": "至少 10 秒。"},
                {"key": "full_poll_interval_secs", "kind": "integer", "label": "完整轮询间隔（秒）", "required": true,
                 "advanced": true, "group": "轮询与归档", "help": "至少等于快速轮询间隔。"},
                {"key": "fast_poll_chats", "kind": "integer", "label": "快速轮询会话数",
                 "advanced": true, "group": "轮询与归档", "required": true},
                {"key": "max_chats", "kind": "integer", "label": "最多跟踪会话数",
                 "advanced": true, "group": "轮询与归档", "required": true},
                {"key": "poll_concurrency", "kind": "integer", "label": "并发请求数",
                 "advanced": true, "group": "轮询与归档", "required": true, "help": "可设为 1 到 16。"},
                {"key": "lookback_hours", "kind": "integer", "label": "首次回看时长（小时）",
                 "advanced": true, "group": "轮询与归档", "required": true},
                {"key": "overlap_secs", "kind": "integer", "label": "重复检查时长（秒）",
                 "advanced": true, "group": "轮询与归档", "required": true},
                {"key": "cli_timeout_secs", "kind": "integer", "label": "命令超时（秒）",
                 "advanced": true, "group": "轮询与归档", "required": true},
                {"key": "ignore_chat_ids", "kind": "string_list", "label": "忽略的会话 ID",
                 "advanced": true, "group": "轮询与归档"},
                {"key": "identity_prefix", "kind": "text", "label": "代答前缀",
                 "advanced": true, "group": "自动代答", "required": true, "help": "代答时附在消息开头，保留末尾空格。"},
                {"key": "min_confidence", "kind": "decimal", "label": "最低置信度",
                 "advanced": true, "group": "自动代答", "required": true, "help": "0 到 1 之间，越高越谨慎。"},
                {"key": "max_auto_replies_per_chat_6h", "kind": "integer", "label": "每个会话 6 小时内最多代答次数",
                 "advanced": true, "group": "自动代答", "required": true},
                {"key": "pre_send_min_interval_secs", "kind": "integer", "label": "发前等待（秒）",
                 "advanced": true, "group": "自动代答", "required": true},
                {"key": "never_auto_reply_chats", "kind": "string_list", "label": "不代答的会话 ID",
                 "advanced": true, "group": "自动代答"},
                {"key": "never_auto_reply_senders", "kind": "string_list", "label": "不代答的发送者 ID",
                 "advanced": true, "group": "自动代答"},
                {"key": "download_attachments", "kind": "bool", "label": "下载附件", "advanced": true, "group": "附件与文档"},
                {"key": "max_attachment_bytes", "kind": "integer", "label": "单个附件上限（字节）",
                 "advanced": true, "group": "附件与文档", "required": true},
                {"key": "fetch_docs", "kind": "bool", "label": "读取飞书文档", "advanced": true, "group": "附件与文档"},
                {"key": "doc_cache_ttl_secs", "kind": "integer", "label": "文档缓存时长（秒）",
                 "advanced": true, "group": "附件与文档", "required": true},
            ],
            "recent": info.recent,
        })
    }

    fn publish(
        &self,
        phase: Phase,
        detail: impl Into<String>,
        holder: Option<Holder>,
        identity: Option<Identity>,
        retry_at: Option<u64>,
    ) {
        let detail = detail.into();
        let mut info = self.info.lock().unwrap();
        if info.phase == phase
            && info.detail == detail
            && info.holder == holder
            && info.identity == identity
            && info.retry_at == retry_at
        {
            return;
        }
        let at = now();
        if info.phase != phase {
            info.since = at;
        }
        info.phase = phase;
        info.detail = detail.clone();
        info.holder = holder;
        info.identity = identity;
        info.retry_at = retry_at;
        let level = match phase {
            Phase::Failed => {
                tracing::warn!(channel = LARK, %detail);
                "error"
            }
            Phase::Retrying => {
                tracing::warn!(channel = LARK, %detail);
                "warn"
            }
            _ => "info",
        };
        if info.recent.len() == 50 {
            info.recent.pop_front();
        }
        info.recent.push_back(Recent {
            at,
            level,
            text: detail,
        });
        if let Some(desktop) = &self.owners.desktop {
            desktop.channel_event(self.snapshot(&info));
        }
    }

    async fn run(
        self: Arc<Self>,
        active: Arc<ActiveLark>,
        mut stop: oneshot::Receiver<StopReason>,
    ) -> Result<(), BoxError> {
        let result = self.run_active(&active, &mut stop).await;
        match &result {
            Ok(()) => self.publish(Phase::Disabled, "飞书已停止。", None, None, None),
            Err(error) if self.info.lock().unwrap().phase != Phase::External => {
                self.publish(Phase::Failed, error.to_string(), None, None, None);
            }
            Err(_) => (),
        }
        result
    }

    async fn run_active(
        &self,
        active: &ActiveLark,
        stop: &mut oneshot::Receiver<StopReason>,
    ) -> Result<(), BoxError> {
        loop {
            match Lease::acquire(&self.data_dir, LARK, self.host)? {
                Lease::Busy(holder) => {
                    let text = match holder {
                        Some(holder) => format!(
                            "飞书正在由其他进程运行（PID {}）。请退出该进程后再启动。",
                            holder.pid
                        ),
                        None => "飞书正在由其他进程运行。请退出该进程后再启动。".into(),
                    };
                    self.publish(Phase::External, &text, holder, None, None);
                    if self.host == Host::Cli {
                        return Err(text.into());
                    }
                    tokio::select! {
                        biased;
                        _ = &mut *stop => return Ok(()),
                        () = time::sleep(EXTERNAL_RECHECK) => continue,
                    }
                }
                Lease::Acquired { file, holder } => {
                    let _lease = file;
                    self.publish(
                        Phase::Starting,
                        "飞书正在检查本机登录身份。",
                        Some(holder),
                        None,
                        None,
                    );
                    let client = tokio::select! {
                        biased;
                        _ = &mut *stop => return Ok(()),
                        result = active.client() => result?,
                    };
                    let handler = Arc::new(LarkHandler(self.app.clone()));
                    client
                        .run_identified(handler, |status| self.observe(holder, status), async {
                            let _ = stop.await;
                        })
                        .await?;
                    return Ok(());
                }
            }
        }
    }

    fn observe(&self, holder: Holder, status: PollStatus) {
        match status {
            PollStatus::Connected { identity } => self.publish(
                Phase::Running,
                "飞书正在轮询。",
                Some(holder),
                Some(identity),
                None,
            ),
            PollStatus::Retrying { error, retry_at } => {
                let identity = self.info.lock().unwrap().identity.clone();
                let retry_at = retry_at
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|duration| u64::try_from(duration.as_millis()).ok());
                self.publish(
                    Phase::Retrying,
                    error.to_string(),
                    Some(holder),
                    identity,
                    retry_at,
                );
            }
        }
    }
}

fn starting(active: Option<&ActiveLark>) -> (Phase, &'static str) {
    if active.is_some_and(|active| active.setup.enabled) {
        (Phase::Starting, "飞书即将启动。")
    } else {
        (Phase::Disabled, "飞书已停用。")
    }
}
