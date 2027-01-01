use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use gpui::{App, Context, Entity, Task};
use gpui_tokio::Tokio;
use serde::de::DeserializeOwned;

use crate::comments::ReviewComment;
use space_doc::{SessionMessageEntry, TranscriptDesync, TranscriptFrame};
use space_engine::{EngineConfig, EngineRuntime, InstanceLock};
use space_proto::{
    ChangeRequestSummary, Chat, ChatIndicator, CheckoutChangeRequestStatus, Device, EngineInfo,
    HarnessId, Session, SidebarPreferencesState, Space, WorkspaceScope,
};
use space_rpc::{RpcClient, RpcError, RpcService, memory_client, methods};

use crate::change_requests::{
    ChangeRequestClientState, ChangeRequestWatchKey, desired_watch_targets, watch_params,
};

const TRANSCRIPT_CACHE_CAP: usize = 12;
const TRANSCRIPT_CACHE_BYTES: usize = 64 * 1024 * 1024;

struct CachedTranscript {
    prepared: Option<Arc<crate::transcript::PreparedTranscript>>,
    chat_id: String,
    entries: Vec<SessionMessageEntry>,
    context_usage: Option<space_proto::ContextUsage>,
    bytes: usize,
}

struct WatchPreparation {
    worker: Option<crate::transcript::TranscriptPreparation>,
    executor: gpui::BackgroundExecutor,
}
impl WatchPreparation {
    fn new(executor: gpui::BackgroundExecutor) -> Self {
        Self {
            worker: Some(Default::default()),
            executor,
        }
    }
    fn prepare(
        &mut self,
        update: &space_doc::TranscriptUpdate,
    ) -> Result<Arc<crate::transcript::PreparedTranscript>, TranscriptDesync> {
        self.worker.as_mut().unwrap().prepare(update)
    }
}
impl Drop for WatchPreparation {
    fn drop(&mut self) {
        let worker = self.worker.take();
        self.executor
            .spawn(async move {
                drop(worker);
            })
            .detach();
    }
}

#[derive(Debug, Clone)]
pub struct EngineBootConfig {
    pub data_dir: PathBuf,

    pub ipc_port: u16,

    pub default_harness: HarnessId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineMode {
    InProcess,

    Remote { url: String },
}

#[async_trait]
trait EngineBackend: Send + Sync {
    fn client(&self) -> &RpcClient;
    fn mode(&self) -> EngineMode;
    async fn media_client(&self) -> Result<RpcClient, RpcError> {
        Err(RpcError::Failed("voice media unavailable".into()))
    }

    async fn shutdown(&self);

    async fn closed(&self) {
        std::future::pending::<()>().await
    }
}

struct InProcessEngine {
    service: Arc<dyn RpcService>,
    runtime: Arc<tokio::sync::Mutex<Option<EngineRuntime>>>,
    boot_task: tokio::task::JoinHandle<()>,

    ipc_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    client: RpcClient,
}

#[async_trait]
impl EngineBackend for InProcessEngine {
    async fn media_client(&self) -> Result<RpcClient, RpcError> {
        Ok(memory_client(self.service.clone()))
    }
    fn client(&self) -> &RpcClient {
        &self.client
    }
    fn mode(&self) -> EngineMode {
        EngineMode::InProcess
    }
    async fn shutdown(&self) {
        self.boot_task.abort();

        let ipc_task = self.ipc_task.lock().await.take();
        if let Some(ipc) = ipc_task {
            ipc.abort();

            let _ = ipc.await;
        }
        if let Some(runtime) = self.runtime.lock().await.take() {
            runtime.shutdown().await;
        }
    }
}

use space_engine::deferred::{
    DeferredEngine, DeferredState as DeferredEngineState, wait as wait_for_deferred_engine,
};

static LAUNCH_BACKGROUND_ENGINE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn launch_background_engine() {
    LAUNCH_BACKGROUND_ENGINE.store(true, std::sync::atomic::Ordering::SeqCst);
}

const ENGINE_RESPAWN_BACKOFF: [std::time::Duration; 4] = [
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(15),
];
const ENGINE_LOSS_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);

fn record_engine_loss(
    losses: &mut Vec<std::time::Instant>,
    now: std::time::Instant,
) -> Option<std::time::Duration> {
    losses.retain(|at| now.saturating_duration_since(*at) < ENGINE_LOSS_WINDOW);
    losses.push(now);
    ENGINE_RESPAWN_BACKOFF.get(losses.len() - 1).copied()
}

struct RemoteEngine {
    client: Arc<RpcClient>,
    url: String,

    ipc_port: u16,
    data_dir: std::path::PathBuf,
    lifecycle_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[async_trait]
impl EngineBackend for RemoteEngine {
    async fn media_client(&self) -> Result<RpcClient, RpcError> {
        space_rpc::connect_ipc(self.ipc_port, Some(&self.data_dir)).await
    }
    fn client(&self) -> &RpcClient {
        &self.client
    }
    fn mode(&self) -> EngineMode {
        EngineMode::Remote {
            url: self.url.clone(),
        }
    }
    async fn closed(&self) {
        self.client.closed().await;
    }
    async fn shutdown(&self) {
        if let Some(task) = self.lifecycle_task.lock().await.take() {
            task.abort();
        }
    }
}

#[derive(Clone)]
pub struct EngineHandle {
    inner: Arc<dyn EngineBackend>,
    engine_info: EngineInfo,
    deferred_state: Option<tokio::sync::watch::Receiver<DeferredEngineState>>,
}

impl EngineHandle {
    pub(crate) fn same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub async fn bootstrap(config: EngineBootConfig) -> anyhow::Result<EngineHandle> {
        static BOOTSTRAP_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _gate = BOOTSTRAP_GATE.lock().await;

        if let Some(handle) = Self::attach_to_daemon(config.ipc_port, &config.data_dir).await {
            return Ok(handle);
        }

        let engine_config = EngineConfig {
            data_dir: config.data_dir,
            ipc_port: config.ipc_port,
            default_harness: config.default_harness,
        };
        let launching = LAUNCH_BACKGROUND_ENGINE.load(std::sync::atomic::Ordering::SeqCst);
        if Self::should_launch_background(launching, engine_config.ipc_port).await
            && let Some(handle) = Self::launch_background(&engine_config).await
        {
            return Ok(handle);
        }

        tracing::info!(data_dir = %engine_config.data_dir.display(), "no engine on port; embedding one");

        std::fs::create_dir_all(&engine_config.data_dir)?;
        let lock_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let lock = loop {
            match InstanceLock::acquire(&engine_config.data_dir) {
                Ok(lock) => break lock,
                Err(err) => {
                    if std::time::Instant::now() >= lock_deadline {
                        return Err(err.into());
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    if let Some(handle) =
                        Self::attach_to_daemon(engine_config.ipc_port, &engine_config.data_dir)
                            .await
                    {
                        return Ok(handle);
                    }
                }
            }
        };

        let mut deferred = DeferredEngine::prepare(&engine_config).await?;
        let service = deferred.service.clone();
        let client = memory_client(service.clone());

        let served = space_engine::serve_ipc(
            engine_config.ipc_port,
            &engine_config.data_dir,
            service.clone(),
        )
        .await;
        let ipc_task = match served {
            Ok(task) => Some(task),
            Err(err) => {
                tracing::warn!(
                    port = engine_config.ipc_port,
                    error = %err,
                    "IPC port unavailable; other viewports cannot attach to this window"
                );
                None
            }
        };

        let served_ipc_port = ipc_task.as_ref().map(|_| engine_config.ipc_port);
        let boot_task = deferred.spawn_boot(engine_config, lock, served_ipc_port, |_| {});
        let mut state_rx = deferred.state();
        let handle = EngineHandle {
            inner: Arc::new(InProcessEngine {
                service,
                runtime: deferred.runtime.clone(),
                boot_task,
                ipc_task: tokio::sync::Mutex::new(ipc_task),
                client,
            }),
            engine_info: deferred.engine_info,
            deferred_state: Some(state_rx.clone()),
        };

        if let Err(message) = wait_for_deferred_engine(&mut state_rx).await {
            handle.shutdown().await;
            return Err(anyhow::anyhow!(message));
        }
        Ok(handle)
    }

    async fn should_launch_background(launching: bool, ipc_port: u16) -> bool {
        if !launching || ipc_port == 0 {
            return false;
        }
        let taken = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", ipc_port)),
        )
        .await
        .is_ok_and(|connected| connected.is_ok());
        if taken {
            tracing::warn!(
                port = ipc_port,
                "the engine port is held by something else; embedding"
            );
        }
        !taken
    }

    async fn launch_background(config: &EngineConfig) -> Option<EngineHandle> {
        const STARTUP: std::time::Duration = std::time::Duration::from_secs(20);
        let app = std::env::current_exe().ok()?;
        let mut child = match space_engine::managed::launch(config, &app) {
            Ok(child) => child,
            Err(err) => {
                tracing::warn!(error = %err, "couldn't start the background engine; embedding one");
                return None;
            }
        };
        tracing::info!(pid = child.id(), "background engine started");
        let deadline = std::time::Instant::now() + STARTUP;
        loop {
            if let Some(handle) = Self::attach_to_daemon(config.ipc_port, &config.data_dir).await {
                space_engine::managed::reap(child);
                return Some(handle);
            }
            if let Ok(Some(status)) = child.try_wait() {
                tracing::warn!(%status, "background engine exited during startup; embedding one");
                return None;
            }
            if std::time::Instant::now() >= deadline {
                tracing::warn!("background engine didn't come up in time; embedding one");
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
    }

    async fn attach_to_daemon(ipc_port: u16, data_dir: &std::path::Path) -> Option<EngineHandle> {
        let url = format!("ws://127.0.0.1:{ipc_port}");
        let probe = tokio::time::timeout(
            std::time::Duration::from_millis(750),
            tokio::net::TcpStream::connect(("127.0.0.1", ipc_port)),
        )
        .await;
        if !matches!(probe, Ok(Ok(_))) {
            return None;
        }
        tracing::info!(%url, "engine daemon detected; connecting");
        match space_rpc::connect_ipc(ipc_port, Some(data_dir)).await {
            Ok(client) => match query_engine_info(&client).await {
                Ok(engine_info) => {
                    let client = Arc::new(client);
                    let (state_tx, state_rx) =
                        tokio::sync::watch::channel(DeferredEngineState::Waiting);
                    let lifecycle_client = client.clone();
                    let lifecycle_task = tokio::spawn(async move {
                        let state = match lifecycle_client
                            .call(methods::ENGINE_READY, serde_json::json!({}))
                            .await
                        {
                            Ok(_) => DeferredEngineState::Ready,

                            Err(RpcError::UnknownMethod(method))
                                if method == methods::ENGINE_READY =>
                            {
                                DeferredEngineState::Ready
                            }
                            Err(err) => DeferredEngineState::Failed(err.to_string()),
                        };
                        state_tx.send_replace(state);
                    });
                    Some(EngineHandle {
                        inner: Arc::new(RemoteEngine {
                            client,
                            url,
                            ipc_port,
                            data_dir: data_dir.to_path_buf(),
                            lifecycle_task: tokio::sync::Mutex::new(Some(lifecycle_task)),
                        }),
                        engine_info,
                        deferred_state: Some(state_rx),
                    })
                }
                Err(err) => {
                    tracing::warn!(
                        %url,
                        error = %err,
                        "listener did not provide engine identity; embedding instead"
                    );
                    None
                }
            },

            Err(err) => {
                tracing::warn!(%url, error = %err, "not an engine; embedding instead");
                None
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn from_test_client(client: RpcClient) -> Self {
        Self {
            inner: Arc::new(RemoteEngine {
                client: Arc::new(client),
                url: "memory://test".into(),
                ipc_port: 0,
                data_dir: std::path::PathBuf::new(),
                lifecycle_task: tokio::sync::Mutex::new(None),
            }),
            engine_info: EngineInfo {
                device_id: "local".into(),
                workspace_scope: WorkspaceScope::Local,
                cursor_sdk_version: None,

                capabilities: space_proto::capabilities::CURRENT
                    .iter()
                    .map(|c| c.to_string())
                    .collect(),
            },
            deferred_state: None,
        }
    }

    pub fn client(&self) -> &RpcClient {
        self.inner.client()
    }

    pub fn mode(&self) -> EngineMode {
        self.inner.mode()
    }

    pub async fn media_client(&self) -> Result<RpcClient, RpcError> {
        self.inner.media_client().await
    }

    pub fn engine_info(&self) -> &EngineInfo {
        &self.engine_info
    }

    fn deferred_state(&self) -> Option<tokio::sync::watch::Receiver<DeferredEngineState>> {
        self.deferred_state.clone()
    }

    pub async fn shutdown(&self) {
        self.inner.shutdown().await;
    }

    pub async fn closed(&self) {
        self.inner.closed().await;
    }
}

async fn query_engine_info(client: &RpcClient) -> Result<EngineInfo, RpcError> {
    match client
        .call_as(methods::ENGINE_INFO, serde_json::json!({}))
        .await
    {
        Ok(info) => Ok(info),
        Err(RpcError::UnknownMethod(method)) if method == methods::ENGINE_INFO => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct LocalDevice {
                device_id: String,
            }
            let legacy: LocalDevice = client
                .call_as(methods::LOCAL_DEVICE, serde_json::json!({}))
                .await?;
            Ok(EngineInfo {
                device_id: legacy.device_id,
                workspace_scope: WorkspaceScope::Local,
                cursor_sdk_version: None,
                capabilities: Vec::new(),
            })
        }
        Err(err) => Err(err),
    }
}

pub use space_proto::view::{
    ChatGroup, ConnectionStatus, GatePhase, Indicator, SESSION_STALE_MS, attention_rank,
    chat_location, display_status, effective_indicator, format_time_ago, group_chats,
    project_label, running_subagents, sort_active, sort_chats, sort_spaces, sort_tabs,
};

fn session_presence(session: &Session, now: DateTime<Utc>) -> (Indicator, u32) {
    (
        effective_indicator(Some(session), now),
        running_subagents(Some(session), now),
    )
}

#[derive(Debug, Clone)]
struct PendingSend {
    message_id: String,
    started: DateTime<Utc>,

    row_before: Option<Session>,

    new_chat: bool,
}

impl PendingSend {
    fn adopted_by(&self, session: &Session, now: DateTime<Utc>) -> bool {
        use space_proto::SessionStatus::{AwaitingInput, Errored, Idle, Working};
        let before = self.row_before.as_ref();
        let settled_before = before.map_or(self.new_chat, |b| matches!(b.status, Idle | Errored));
        match session.status {
            Working | AwaitingInput => {
                let completed_before = before.and_then(|b| b.last_completed_turn.as_ref());
                !space_proto::view::session_stale(session, now)
                    && session.started_at.is_some()
                    && session.started_at != before.and_then(|b| b.started_at)
                    && (session.last_completed_turn.as_ref() == completed_before
                        || session.last_completed_turn.is_none() && settled_before)
            }
            Idle | Errored => {
                settled_before
                    && session.last_turn_outcome.is_some_and(|o| {
                        o.status != space_proto::DoneStatus::Interrupted
                            && o.finished_at > self.started
                    })
                    && session.last_turn_outcome != before.and_then(|b| b.last_turn_outcome)
            }
        }
    }
}

pub const UNDELIVERED_GRACE_MS: i64 = 120_000;

pub const SYNC_SHOWN_AFTER_MS: i64 = 4_000;

pub const SYNC_STALLED_AFTER_MS: i64 = 35_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatLink {
    pub sync: LinkSync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSync {
    Live,

    Syncing { shown: bool },

    Stalled,

    Reconnecting,
    Offline,
}

impl ChatLink {
    pub const LIVE: Self = Self {
        sync: LinkSync::Live,
    };

    pub fn send_would_queue(self) -> bool {
        matches!(
            self.sync,
            LinkSync::Stalled | LinkSync::Reconnecting | LinkSync::Offline
        )
    }

    pub fn delivery_unconfirmed(self) -> bool {
        self.sync != LinkSync::Live
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptLoading {
    Opening,

    Syncing,
    Reconnecting,
    Offline,
}

fn chat_syncing(chat: &space_proto::ChatConnectivity) -> bool {
    use space_proto::ChatSyncState as S;
    !chat.delivery_live && matches!(chat.sync_state, S::Waiting | S::Connecting | S::Offline)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SyncClock {
    began: DateTime<Utc>,
}

#[derive(Default)]
struct ClockTransitions {
    observation: Option<gpui::Subscription>,

    checked_at: Option<DateTime<Utc>>,
    wake_at: Option<DateTime<Utc>>,
    task: Option<Task<()>>,
}

#[cfg(test)]
thread_local! {
    static TEST_CLOCK: std::cell::Cell<Option<DateTime<Utc>>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn clock_now() -> DateTime<Utc> {
    #[cfg(test)]
    if let Some(now) = TEST_CLOCK.with(std::cell::Cell::get) {
        return now;
    }
    Utc::now()
}

#[cfg(test)]
pub(crate) struct TestClock;

#[cfg(test)]
impl TestClock {
    pub(crate) fn start(now: DateTime<Utc>) -> Self {
        let clock = Self;
        clock.set(now);
        clock
    }

    pub(crate) fn set(&self, now: DateTime<Utc>) {
        TEST_CLOCK.with(|clock| clock.set(Some(now)));
    }
}

#[cfg(test)]
impl Drop for TestClock {
    fn drop(&mut self) {
        TEST_CLOCK.with(|clock| clock.set(None));
    }
}

pub struct UploadProgress {
    done: std::sync::Arc<std::sync::atomic::AtomicU64>,
    total: u64,
}

pub(crate) const CANVAS_PANEL_PREFIX: &str = "space-canvas:";

pub fn canvas_panel_key(space_id: Option<&str>) -> String {
    format!("{CANVAS_PANEL_PREFIX}{}", space_id.unwrap_or(""))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CanvasTarget {
    space: Option<String>,
    no_project: bool,
}

pub struct AppState {
    pub connection: ConnectionStatus,

    pub workspace_scope: Option<WorkspaceScope>,

    pub connectivity: space_proto::Connectivity,

    pub(crate) connectivity_observed: bool,

    pub spaces: Vec<Space>,

    pub chats: Vec<Chat>,

    pending_side_chat: Option<Chat>,

    unsaved_side_chat: bool,
    pub sessions: Vec<Session>,

    pub sidebar_preferences: SidebarPreferencesState,
    session_presentation: Option<Vec<Session>>,

    session_presence_seen: Option<DateTime<Utc>>,

    pub selected_space: Option<String>,

    pub no_project: bool,

    pub(crate) canvas_target: Option<CanvasTarget>,
    pub selected_chat: Option<String>,

    pub auto_selected: bool,
    pending_deep_link: Option<crate::links::ConversationDeepLink>,
    deep_link_notice: Option<String>,

    pub transcript: Vec<SessionMessageEntry>,

    pub queue: Vec<space_doc::QueuedMessage>,
    pub context_usage: Option<space_proto::ContextUsage>,

    pub transcript_replayed: bool,
    transcript_baselines: HashMap<String, Arc<space_doc::TranscriptBaseline>>,
    transcript_cache: std::collections::VecDeque<CachedTranscript>,
    pub(crate) prepared_transcripts: HashMap<String, Arc<crate::transcript::PreparedTranscript>>,

    pub(crate) transcript_revision: u64,

    pub(crate) link_roots_revision: u64,

    echoes: HashMap<String, Vec<SessionMessageEntry>>,

    pending_sends: HashMap<String, PendingSend>,

    upload_progress: Option<UploadProgress>,

    transfers: HashMap<String, (u64, u64)>,

    review_comments: HashMap<String, Vec<ReviewComment>>,

    review_comment_flushes: HashMap<String, HashSet<u64>>,

    pub local_device_id: Option<String>,

    sync_clocks: HashMap<String, SyncClock>,

    pub harness_updates: Vec<space_proto::HarnessUpdateStatus>,

    pub harnesses: Vec<space_engine::registry::HarnessDescriptor>,

    pub connect: Option<space_engine::connect::ConnectStatus>,

    pub data_dir: Option<PathBuf>,

    clock: ClockTransitions,
    engine: Option<EngineHandle>,
    watch_tasks: Vec<Task<()>>,

    boot_config: Option<EngineBootConfig>,

    connection_task: Option<Task<()>>,

    engine_exit_expected: bool,

    engine_losses: Vec<std::time::Instant>,

    reconnect_task: Option<Task<()>>,

    viewport_id: String,
    viewport_focused: bool,
    focus_task: Option<Task<()>>,
    transcript_task: Option<Task<()>>,
    change_requests: ChangeRequestClientState,
    change_request_tasks: HashMap<ChangeRequestWatchKey, Task<()>>,
    queue_task: Option<Task<()>>,
    change_requests_visible: bool,

    sub_transcripts: HashMap<String, Vec<SessionMessageEntry>>,

    sub_watch_tasks: HashMap<String, Task<()>>,
}

pub(crate) struct TranscriptTextChanged {
    pub doc_id: String,
}

impl gpui::EventEmitter<TranscriptTextChanged> for AppState {}

fn is_text_append(frame: &TranscriptFrame) -> bool {
    matches!(frame, TranscriptFrame::Delta { upsert, append, remove, .. }
        if upsert.is_empty() && remove.is_empty() && !append.is_empty())
}

fn session_presence_at(sessions: &[Session], now: DateTime<Utc>) -> Vec<(Indicator, u32)> {
    sessions
        .iter()
        .map(|session| session_presence(session, now))
        .collect()
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            connection: ConnectionStatus::Connecting,
            workspace_scope: None,
            connectivity: space_proto::Connectivity::default(),
            connectivity_observed: false,
            spaces: Vec::new(),
            chats: Vec::new(),
            pending_side_chat: None,
            unsaved_side_chat: false,
            sessions: Vec::new(),
            sidebar_preferences: SidebarPreferencesState::default(),
            session_presentation: None,
            session_presence_seen: None,
            selected_space: None,
            no_project: false,
            canvas_target: None,
            selected_chat: None,
            transcript: Vec::new(),
            queue: Vec::new(),
            context_usage: None,
            transcript_replayed: false,
            transcript_baselines: HashMap::new(),
            transcript_cache: Default::default(),
            prepared_transcripts: HashMap::new(),
            transcript_revision: 0,
            link_roots_revision: 0,
            echoes: HashMap::new(),
            pending_sends: HashMap::new(),
            upload_progress: None,
            transfers: HashMap::new(),
            review_comments: HashMap::new(),
            review_comment_flushes: HashMap::new(),
            local_device_id: None,
            sync_clocks: HashMap::new(),
            harness_updates: Vec::new(),
            harnesses: Vec::new(),
            connect: None,
            data_dir: None,
            clock: ClockTransitions::default(),
            engine: None,
            watch_tasks: Vec::new(),
            boot_config: None,
            connection_task: None,
            engine_exit_expected: false,
            engine_losses: Vec::new(),
            reconnect_task: None,
            viewport_id: uuid::Uuid::new_v4().to_string(),
            viewport_focused: false,
            focus_task: None,
            transcript_task: None,
            change_requests: ChangeRequestClientState::default(),
            change_request_tasks: HashMap::new(),
            queue_task: None,
            change_requests_visible: true,
            sub_transcripts: HashMap::new(),
            sub_watch_tasks: HashMap::new(),
            auto_selected: false,
            pending_deep_link: None,
            deep_link_notice: None,
        }
    }

    pub fn composer_key(&self) -> String {
        self.selected_chat.clone().unwrap_or_default()
    }

    pub fn panel_session_key(&self) -> String {
        match self.selected_chat.as_deref() {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => canvas_panel_key(self.selected_space.as_deref()),
        }
    }

    pub fn terminal_open_cwd(&self) -> Option<String> {
        self.terminal_open_cwd_for(&self.panel_session_key())
    }

    pub fn terminal_open_cwd_for(&self, session_key: &str) -> Option<String> {
        let Some(space_id) = session_key.strip_prefix(CANVAS_PANEL_PREFIX) else {
            return None;
        };
        if space_id.is_empty() || self.no_project {
            return Some("~".to_string());
        }
        self.spaces
            .iter()
            .find(|space| space.id == space_id)
            .map(|space| space.path.clone())
            .filter(|path| !path.trim().is_empty())
    }

    pub fn review_comments(&self, key: &str) -> &[ReviewComment] {
        self.review_comments
            .get(key)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn add_review_comment(&mut self, key: &str, comment: ReviewComment) {
        self.review_comments
            .entry(key.to_string())
            .or_default()
            .push(comment);
    }

    pub fn remove_review_comment(&mut self, key: &str, id: &str) {
        if let Some(list) = self.review_comments.get_mut(key) {
            list.retain(|c| c.id != id);
            if list.is_empty() {
                self.review_comments.remove(key);
                self.review_comment_flushes.remove(key);
            }
        }
    }

    pub fn update_review_comment_body(&mut self, key: &str, id: &str, body: String) {
        if let Some(comment) = self
            .review_comments
            .get_mut(key)
            .and_then(|comments| comments.iter_mut().find(|comment| comment.id == id))
        {
            comment.body = body;
        }
    }

    pub fn update_review_comment_line(&mut self, key: &str, id: &str, line: u32) {
        if let Some(comment) = self
            .review_comments
            .get_mut(key)
            .and_then(|comments| comments.iter_mut().find(|comment| comment.id == id))
        {
            comment.line = line;
        }
    }

    pub fn rename_review_comment_path(&mut self, key: &str, old_path: &str, new_path: &str) {
        if let Some(comments) = self.review_comments.get_mut(key) {
            for comment in comments
                .iter_mut()
                .filter(|comment| comment.is_file() && comment.path == old_path)
            {
                comment.path = new_path.to_string();
            }
        }
    }

    pub fn take_review_comments(&mut self, key: &str) -> Vec<ReviewComment> {
        self.review_comment_flushes.remove(key);
        self.review_comments.remove(key).unwrap_or_default()
    }

    pub fn purge_review_comments(&mut self, key: &str) {
        self.review_comment_flushes.remove(key);
        self.review_comments.remove(key);
    }

    pub fn begin_review_comment_flush(&mut self, key: &str, source: u64) {
        self.review_comment_flushes
            .entry(key.to_string())
            .or_default()
            .insert(source);
    }

    pub fn finish_review_comment_flush(&mut self, key: &str, source: u64) {
        let remove_key = self
            .review_comment_flushes
            .get_mut(key)
            .is_some_and(|sources| {
                sources.remove(&source);
                sources.is_empty()
            });
        if remove_key {
            self.review_comment_flushes.remove(key);
        }
    }

    pub fn review_comment_flush_pending(&self, key: &str) -> bool {
        self.review_comment_flushes.contains_key(key)
    }

    pub(crate) fn apply_sidebar_preferences(&mut self, value: SidebarPreferencesState) -> bool {
        if value.revision < self.sidebar_preferences.revision || value == self.sidebar_preferences {
            return false;
        }
        self.sidebar_preferences = value;
        true
    }

    pub fn apply_chats(&mut self, mut chats: Vec<Chat>) -> bool {
        let mut changed = false;
        if let Some(pending) = &self.pending_side_chat {
            if chats.iter().any(|chat| chat.id == pending.id) {
                self.pending_side_chat = None;
                changed = true;
            } else {
                chats.push(pending.clone());
            }
        }
        sort_chats(&mut chats);
        if self.chats != chats {
            changed = true;
            self.chats = chats;
            self.link_roots_revision = self.link_roots_revision.wrapping_add(1);
            self.transcript_cache
                .retain(|cached| self.chats.iter().any(|c| c.id == cached.chat_id));
        }
        if let Some(selected) = &self.selected_chat
            && !self.chats.iter().any(|c| &c.id == selected)
        {
            changed = true;

            self.transcript_baselines.remove(selected);
            self.prepared_transcripts.remove(selected);
            self.selected_chat = None;
            self.restore_canvas_target();
            self.transcript.clear();
            self.context_usage = None;
            self.transcript_revision = self.transcript_revision.wrapping_add(1);
            self.transcript_replayed = false;
            self.transcript_task = None;
            self.queue.clear();
            self.queue_task = None;
        }
        changed
    }

    pub fn apply_sessions(&mut self, sessions: Vec<Session>) -> bool {
        self.apply_sessions_at(sessions, Utc::now())
    }

    fn apply_sessions_at(&mut self, sessions: Vec<Session>, now: DateTime<Utc>) -> bool {
        let seen = self.session_presence_seen.unwrap_or(now);
        let before = session_presence_at(&self.sessions, seen);
        let presentation: Vec<_> = sessions
            .iter()
            .map(|session| {
                let mut metadata = session.clone();
                metadata.updated_at = DateTime::<Utc>::UNIX_EPOCH;
                metadata
            })
            .collect();
        let changed = self.session_presentation.as_ref() != Some(&presentation);
        self.session_presentation = Some(presentation);
        self.sessions = sessions;
        self.session_presence_seen = Some(now);
        let revived = before != session_presence_at(&self.sessions, now);
        let adopted = self.adopt_pending_sends(now);
        changed || revived || adopted
    }

    fn adopt_pending_sends(&mut self, now: DateTime<Utc>) -> bool {
        let pending = self.pending_sends.len();
        let selected = self.selected_chat.as_deref();
        let sessions = &self.sessions;
        self.pending_sends.retain(|chat_id, send| {
            selected == Some(chat_id.as_str())
                || !sessions
                    .iter()
                    .find(|s| s.chat_id == *chat_id)
                    .is_some_and(|s| send.adopted_by(s, now))
        });
        self.pending_sends.len() != pending
    }

    pub fn apply_spaces(&mut self, mut spaces: Vec<Space>) -> bool {
        sort_spaces(&mut spaces);
        let previous_selection = self.selected_space.clone();
        let mut changed = false;
        if self.spaces != spaces {
            changed = true;
            self.spaces = spaces;
            self.link_roots_revision = self.link_roots_revision.wrapping_add(1);
        }
        self.heal_space_selection();
        changed || self.selected_space != previous_selection
    }

    fn heal_space_selection(&mut self) {
        if self.no_project {
            self.selected_space = None;
            return;
        }

        if let Some(selected) = &self.selected_space
            && !self.spaces.iter().any(|s| &s.id == selected)
        {
            self.selected_space = self.first_space_on_picked_device();
        }

        if self.selected_space.is_none() && !self.no_project {
            self.selected_space = self.first_space_on_picked_device();
        }
    }

    pub(crate) fn file_link_roots(
        &self,
        chat_id: &str,
    ) -> Vec<crate::workspace_links::FileLinkRoot> {
        use crate::workspace_links::FileLinkRoot;

        let on_this_device = |device: &str| {
            self.local_device_id
                .as_deref()
                .is_none_or(|local| device == local)
        };
        let mut roots: Vec<FileLinkRoot> = Vec::new();
        let mut push = |chat: Option<&Chat>, device: &str, root: Option<&str>| {
            let Some(root) = root.filter(|root| !root.is_empty()) else {
                return;
            };
            if roots.iter().any(|existing| existing.root == root) {
                return;
            }
            roots.push(FileLinkRoot {
                chat: chat.map(|chat| chat.id.clone()),
                local: on_this_device(device),
                root: root.to_owned(),
            });
        };
        let chat_row = |id: &str| self.chats.iter().find(|chat| chat.id == id);
        let linking = chat_row(chat_id);

        let on_link_device = |device: &str| match linking {
            Some(chat) => chat.device_id == device,
            None => on_this_device(device),
        };
        if let Some(chat) = linking {
            push(Some(chat), &chat.device_id, chat.cwd.as_deref());
        }
        if let Some(parent) = linking
            .and_then(|chat| chat.parent_chat_id.as_deref())
            .and_then(chat_row)
            .filter(|parent| on_link_device(&parent.device_id))
        {
            push(Some(parent), &parent.device_id, parent.cwd.as_deref());
        }
        for space in self
            .spaces
            .iter()
            .filter(|space| on_link_device(&space.device_id))
        {
            push(None, &space.device_id, Some(space.path.as_str()));
        }
        roots
    }

    pub(crate) fn chat_is_local(&self, chat_id: &str) -> bool {
        self.chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .is_none_or(|chat| {
                self.local_device_id
                    .as_deref()
                    .is_none_or(|local| chat.device_id == local)
            })
    }

    pub fn apply_chat_config(&mut self, chat_id: &str, config: space_proto::ChatConfig) {
        if let Some(chat) = self
            .pending_side_chat
            .as_mut()
            .filter(|chat| chat.id == chat_id)
        {
            chat.config = Some(config.clone());
        }
        if let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id) {
            chat.config = Some(config);
        }
    }

    pub fn apply_connectivity(&mut self, connectivity: space_proto::Connectivity) -> bool {
        self.apply_connectivity_at(connectivity, clock_now())
    }

    fn apply_connectivity_at(
        &mut self,
        connectivity: space_proto::Connectivity,
        now: DateTime<Utc>,
    ) -> bool {
        let changed = !self.connectivity_observed || self.connectivity != connectivity;

        self.sync_clocks = connectivity
            .chats
            .iter()
            .filter(|chat| chat_syncing(chat))
            .map(|chat| {
                let began = self
                    .sync_clocks
                    .get(&chat.chat_id)
                    .map(|clock| clock.began)
                    .unwrap_or(now);
                (chat.chat_id.clone(), SyncClock { began })
            })
            .collect();
        self.connectivity = connectivity;
        self.connectivity_observed = true;
        changed
    }

    fn chat_hosted_here(&self, chat_id: &str) -> bool {
        self.chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .is_some_and(|chat| self.local_device_id.as_deref() == Some(chat.device_id.as_str()))
    }

    pub fn chat_link_at(&self, chat_id: &str, now: DateTime<Utc>) -> ChatLink {
        use space_proto::ConnectivityState as S;
        if self.chat_hosted_here(chat_id) || self.connectivity.state == S::Disabled {
            return ChatLink::LIVE;
        }
        let chat = self
            .connectivity
            .chats
            .iter()
            .find(|chat| chat.chat_id == chat_id);
        let delivery_live = chat.is_some_and(|chat| chat.delivery_live);
        let sync = match self.connectivity.state {
            S::Offline => LinkSync::Offline,
            S::Reconnecting if !delivery_live => LinkSync::Reconnecting,
            _ if delivery_live => LinkSync::Live,
            S::Connected => match chat {
                Some(chat) if chat_syncing(chat) => {
                    let elapsed = self
                        .sync_clocks
                        .get(chat_id)
                        .map(|clock| (now - clock.began).num_milliseconds())
                        .unwrap_or(0);

                    if !chat.connected && elapsed >= SYNC_STALLED_AFTER_MS {
                        LinkSync::Stalled
                    } else if elapsed >= SYNC_SHOWN_AFTER_MS {
                        LinkSync::Syncing { shown: true }
                    } else {
                        LinkSync::Syncing { shown: false }
                    }
                }
                _ => LinkSync::Live,
            },
            _ => LinkSync::Live,
        };
        ChatLink { sync }
    }

    pub fn device_link_at(&self, device_id: &str, _now: DateTime<Utc>) -> ChatLink {
        use space_proto::ConnectivityState as S;
        if self.local_device_id.as_deref() == Some(device_id)
            || self.connectivity.state == S::Disabled
        {
            return ChatLink::LIVE;
        }
        let sync = match self.connectivity.state {
            S::Offline => LinkSync::Offline,
            S::Reconnecting => LinkSync::Reconnecting,
            _ => LinkSync::Live,
        };
        ChatLink { sync }
    }

    pub fn send_queued(&self, chat_id: &str, now: DateTime<Utc>) -> bool {
        self.send_pending(chat_id, now) && self.chat_link_at(chat_id, now).send_would_queue()
    }

    pub fn transcript_loading(&self, now: DateTime<Utc>) -> Option<TranscriptLoading> {
        let chat_id = self.selected_chat.as_deref()?;
        if self.engine.is_none()
            || self.unsaved_side_chat
            || !self.transcript.is_empty()
            || self
                .echoes
                .get(chat_id)
                .is_some_and(|echoes| !echoes.is_empty())
        {
            return None;
        }

        if self.chat_hosted_here(chat_id)
            || (self.connectivity_observed
                && self.connectivity.state == space_proto::ConnectivityState::Disabled)
        {
            return None;
        }
        if !self.transcript_replayed {
            return Some(TranscriptLoading::Opening);
        }
        if !self.connectivity_observed {
            return Some(TranscriptLoading::Syncing);
        }
        match self.chat_link_at(chat_id, now).sync {
            LinkSync::Live => None,
            LinkSync::Syncing { .. } => Some(TranscriptLoading::Syncing),
            LinkSync::Stalled | LinkSync::Reconnecting => Some(TranscriptLoading::Reconnecting),
            LinkSync::Offline => Some(TranscriptLoading::Offline),
        }
    }

    pub fn device_supports(&self, _device_id: &str, capability: &str) -> bool {
        self.engine
            .as_ref()
            .is_some_and(|engine| engine.engine_info().supports(capability))
    }

    pub fn chat_host_supports(&self, chat_id: &str, capability: &str) -> bool {
        self.chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .is_some_and(|chat| self.device_supports(&chat.device_id, capability))
    }

    fn first_space_on_picked_device(&self) -> Option<String> {
        self.spaces_sorted().first().map(|s| s.id.clone())
    }

    pub fn apply_harness_updates(
        &mut self,
        statuses: Vec<space_proto::HarnessUpdateStatus>,
    ) -> bool {
        if self.harness_updates == statuses {
            return false;
        }
        self.harness_updates = statuses;
        true
    }

    pub fn apply_harnesses(&mut self, harnesses: Vec<space_engine::registry::HarnessDescriptor>) {
        self.harnesses = harnesses;
    }

    pub fn apply_connect(&mut self, status: space_engine::connect::ConnectStatus) {
        self.connect = Some(status);
    }

    pub fn apply_transcript(&mut self, entries: Vec<SessionMessageEntry>) {
        if let Some(id) = &self.selected_chat {
            self.prepared_transcripts.remove(id);
        }
        self.transcript_revision = self.transcript_revision.wrapping_add(1);
        self.transcript = entries;
        self.settle_echoes();
        self.transcript_replayed = true;
        self.ack_pending_send_from_transcript();
    }

    fn settle_echoes(&mut self) {
        let Some(chat_id) = self.selected_chat.as_deref() else {
            return;
        };
        let Some(echoes) = self.echoes.get_mut(chat_id) else {
            return;
        };
        let transcript = &self.transcript;
        echoes.retain(|echo| !transcript.iter().any(|e| e.id == echo.id));
    }

    pub fn apply_transcript_frame(
        &mut self,
        frame: TranscriptFrame,
    ) -> Result<(), TranscriptDesync> {
        if let Some(id) = &self.selected_chat {
            self.prepared_transcripts.remove(id);
        }
        self.transcript_revision = self.transcript_revision.wrapping_add(1);
        let is_reset = matches!(&frame, TranscriptFrame::Reset { .. });
        space_doc::apply_transcript_frame(&mut self.transcript, frame)?;
        if is_reset {
            self.transcript_replayed = true;
        }
        self.settle_echoes();
        self.ack_pending_send_from_transcript();
        Ok(())
    }

    pub fn receive_transcript_frame(
        &mut self,
        frame: TranscriptFrame,
        cx: &mut Context<Self>,
    ) -> Result<(), TranscriptDesync> {
        let text_doc = self
            .selected_chat
            .as_ref()
            .filter(|id| {
                is_text_append(&frame)
                    && !self.pending_sends.contains_key(*id)
                    && self.pending_echoes().is_empty()
            })
            .cloned();
        let result = self.apply_transcript_frame(frame);
        if let Some(doc_id) = text_doc.filter(|_| result.is_ok()) {
            cx.emit(TranscriptTextChanged { doc_id });
        } else {
            cx.notify();
        }
        result
    }

    pub(crate) fn transcript_baseline(
        &self,
        doc_id: &str,
    ) -> Option<&Arc<space_doc::TranscriptBaseline>> {
        self.transcript_baselines.get(doc_id)
    }

    pub fn receive_transcript_update(
        &mut self,
        update: space_doc::TranscriptUpdate,
        cx: &mut Context<Self>,
    ) -> Result<(), TranscriptDesync> {
        self.receive_transcript_frame(update.frame, cx)?;
        if let (Some(doc_id), Some(baseline)) = (&self.selected_chat, update.replay_baseline) {
            self.transcript_baselines
                .insert(doc_id.clone(), Arc::new(baseline));
        }
        if self.context_usage != update.context_usage {
            self.context_usage = update.context_usage;
            cx.notify();
        }
        Ok(())
    }

    pub(crate) fn receive_opening_transcript_update(
        &mut self,
        update: space_doc::TranscriptUpdate,
        history_pending: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), TranscriptDesync> {
        if history_pending && self.transcript_replayed {
            return Ok(());
        }
        let old_prepared = self
            .selected_chat
            .as_ref()
            .and_then(|id| self.prepared_transcripts.remove(id));
        let old_entries = if matches!(&update.frame, TranscriptFrame::Reset { .. }) {
            std::mem::take(&mut self.transcript)
        } else {
            Vec::new()
        };
        cx.background_executor()
            .spawn(async move {
                drop((old_prepared, old_entries));
            })
            .detach();
        self.receive_transcript_update(update, cx)?;
        if history_pending {
            self.transcript_replayed = false;
        }
        Ok(())
    }

    pub fn sub_transcript(&self, doc_id: &str) -> &[SessionMessageEntry] {
        self.sub_transcripts
            .get(doc_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn watch_subagent_doc(&mut self, doc_id: String, cx: &mut Context<Self>) {
        if self.sub_watch_tasks.contains_key(&doc_id) {
            return;
        }
        let Some(handle) = self.engine.clone() else {
            return;
        };
        self.sub_transcripts.entry(doc_id.clone()).or_default();
        let task = spawn_subagent_watch(cx, handle, doc_id.clone());
        self.sub_watch_tasks.insert(doc_id, task);
    }

    pub fn unwatch_subagent_doc(&mut self, doc_id: &str) {
        self.transcript_revision = self.transcript_revision.wrapping_add(1);
        self.sub_watch_tasks.remove(doc_id);
        self.sub_transcripts.remove(doc_id);
        self.prepared_transcripts.remove(doc_id);
        self.transcript_baselines.remove(doc_id);
    }

    pub fn set_subagent_snapshot(&mut self, doc_id: String, entries: Vec<SessionMessageEntry>) {
        self.prepared_transcripts.remove(&doc_id);
        self.transcript_revision = self.transcript_revision.wrapping_add(1);
        self.sub_watch_tasks.remove(&doc_id);
        self.transcript_baselines.insert(
            doc_id.clone(),
            Arc::new(space_doc::TranscriptBaseline::capture(&entries)),
        );
        self.sub_transcripts.insert(doc_id, entries);
    }

    pub fn push_echo(&mut self, chat_id: &str, entry: SessionMessageEntry) {
        let echoes = self.echoes.entry(chat_id.to_string()).or_default();
        if !echoes.iter().any(|e| e.id == entry.id) {
            echoes.push(entry);
            self.transcript_revision = self.transcript_revision.wrapping_add(1);
        }
    }

    pub fn remove_echo(&mut self, chat_id: &str, message_id: &str) {
        if let Some(echoes) = self.echoes.get_mut(chat_id) {
            let previous_len = echoes.len();
            echoes.retain(|e| e.id != message_id);
            if echoes.len() != previous_len {
                self.transcript_revision = self.transcript_revision.wrapping_add(1);
            }
        }
    }

    pub fn begin_pending_send(&mut self, chat_id: &str, message_id: &str, now: DateTime<Utc>) {
        self.begin_send(chat_id, message_id, false, now);
    }

    pub fn begin_first_send(&mut self, chat_id: &str, message_id: &str, now: DateTime<Utc>) {
        self.begin_send(chat_id, message_id, true, now);
    }

    fn begin_send(&mut self, chat_id: &str, message_id: &str, new_chat: bool, now: DateTime<Utc>) {
        let row_before = self.session_for(chat_id).cloned();
        self.pending_sends.insert(
            chat_id.to_string(),
            PendingSend {
                message_id: message_id.to_string(),
                started: now,
                row_before,
                new_chat,
            },
        );
    }

    pub fn end_pending_send(&mut self, chat_id: &str, message_id: &str) {
        if self
            .pending_sends
            .get(chat_id)
            .is_some_and(|p| p.message_id == message_id)
        {
            self.pending_sends.remove(chat_id);
        }
    }

    pub fn begin_upload_progress(
        &mut self,
        total: u64,
        done: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) {
        self.upload_progress = Some(UploadProgress { done, total });
    }

    pub fn end_upload_progress(&mut self) {
        self.upload_progress = None;
    }

    pub fn upload_progress_percent(&self) -> Option<u8> {
        let progress = self.upload_progress.as_ref()?;
        if progress.total == 0 {
            return None;
        }
        let done = progress
            .done
            .load(std::sync::atomic::Ordering::Relaxed)
            .min(progress.total);
        Some(((done * 100) / progress.total).min(99) as u8)
    }

    pub fn apply_transfers(&mut self, transfers: Vec<space_proto::TransferProgress>) -> bool {
        let transfers: HashMap<_, _> = transfers
            .into_iter()
            .map(|t| (t.upload_id, (t.done, t.total)))
            .collect();
        if self.transfers == transfers {
            return false;
        }
        self.transfers = transfers;
        true
    }

    pub fn transfer_percent(&self, upload_id: &str) -> Option<u8> {
        let (done, total) = self.transfers.get(upload_id)?;
        if *total == 0 {
            return None;
        }
        Some(((done.min(total) * 100) / total).min(99) as u8)
    }

    pub fn send_pending(&self, chat_id: &str, now: DateTime<Utc>) -> bool {
        self.pending_sends.get(chat_id).is_some_and(|p| {
            now.signed_duration_since(p.started).num_milliseconds() <= UNDELIVERED_GRACE_MS
                || self.chat_link_at(chat_id, now).delivery_unconfirmed()
        })
    }

    pub fn send_undelivered(&self, chat_id: &str, now: DateTime<Utc>) -> bool {
        self.pending_sends.get(chat_id).is_some_and(|p| {
            now.signed_duration_since(p.started).num_milliseconds() > UNDELIVERED_GRACE_MS
        }) && !matches!(
            self.chat_link_at(chat_id, now).sync,
            LinkSync::Syncing { .. }
        )
    }

    pub fn retry_pending_send(&mut self, chat_id: &str, now: DateTime<Utc>) {
        if let Some(p) = self.pending_sends.get_mut(chat_id) {
            p.started = now;
        }
    }

    pub fn pending_send_started(&self, chat_id: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.pending_sends
            .get(chat_id)
            .filter(|p| {
                now.signed_duration_since(p.started).num_milliseconds() <= UNDELIVERED_GRACE_MS
                    || self.chat_link_at(chat_id, now).delivery_unconfirmed()
            })
            .map(|p| p.started)
    }

    fn ack_pending_send_from_transcript(&mut self) {
        if let Some(chat_id) = self.selected_chat.as_deref()
            && let Some(pending) = self.pending_sends.get(chat_id)
            && self.transcript.iter().any(|e| e.id == pending.message_id)
        {
            self.pending_sends.remove(chat_id);
        }
    }

    pub fn apply_queue(&mut self, items: Vec<space_doc::QueuedMessage>) {
        if let Some(chat_id) = self.selected_chat.as_deref() {
            if let Some(echoes) = self.echoes.get_mut(chat_id) {
                let before = echoes.len();
                echoes.retain(|echo| !items.iter().any(|q| q.id == echo.id));
                if echoes.len() != before {
                    self.transcript_revision = self.transcript_revision.wrapping_add(1);
                }
            }
            if self
                .pending_sends
                .get(chat_id)
                .is_some_and(|p| items.iter().any(|q| q.id == p.message_id))
            {
                self.pending_sends.remove(chat_id);
            }
        }
        self.queue = items;
    }

    pub fn pending_echoes(&self) -> &[SessionMessageEntry] {
        self.selected_chat
            .as_deref()
            .and_then(|id| self.echoes.get(id))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn visible_chats(&self) -> impl Iterator<Item = &Chat> {
        self.chats
            .iter()
            .filter(|c| !c.archived && c.is_top_level())
    }

    pub(crate) fn restore_composer_target(
        &mut self,
        defaults: &crate::settings::composer::ComposerDefaults,
    ) {
        if self.selected_chat.is_some() || self.no_project {
            return;
        }
        if self.selected_space.is_none() {
            self.no_project = defaults.no_project;
            self.selected_space = if defaults.no_project {
                None
            } else {
                defaults.project.clone()
            };
        }
    }

    fn current_canvas_target(&self) -> CanvasTarget {
        CanvasTarget {
            space: self.selected_space.clone(),
            no_project: self.no_project,
        }
    }

    fn restore_canvas_target(&mut self) {
        let Some(target) = self.canvas_target.take() else {
            return;
        };
        self.no_project = target.no_project;
        self.selected_space = target.space;
        if !self.no_project
            && self
                .selected_space
                .as_ref()
                .is_none_or(|id| !self.spaces.iter().any(|s| &s.id == id))
        {
            self.selected_space = self.first_space_on_picked_device();
        }
    }

    pub fn selected_space_row(&self) -> Option<&Space> {
        if self.no_project {
            return None;
        }
        let id = self.selected_space.as_deref()?;
        self.spaces.iter().find(|s| s.id == id)
    }

    pub fn effective_device_id(&self) -> Option<String> {
        self.local_device_id.clone()
    }

    pub fn space_row(&self, space_id: &str) -> Option<&Space> {
        self.spaces.iter().find(|s| s.id == space_id)
    }

    pub fn spaces_sorted(&self) -> Vec<&Space> {
        let mut spaces: Vec<&Space> = self.spaces.iter().collect();
        spaces.sort_by_key(|s| (s.display_name().to_lowercase(), s.id.clone()));
        spaces
    }

    pub fn space_for_chat(&self, chat: &Chat) -> Option<&Space> {
        self.space_row(chat.space_id.as_deref()?)
    }

    pub fn representative_space<'a>(&'a self, space: &'a Space) -> &'a Space {
        space_proto::view::representative_space(&self.spaces, space)
    }

    pub fn project_members(&self, space: &Space) -> Vec<&Space> {
        let key = space_proto::view::project_key(space);
        let local = self.local_device_id.as_deref();
        let mut members: Vec<&Space> = self
            .spaces
            .iter()
            .filter(|s| space_proto::view::project_key(s) == key)
            .collect();
        members.sort_by_key(|s| {
            (
                local != Some(s.device_id.as_str()),
                s.path.clone(),
                s.id.clone(),
            )
        });
        members
    }

    pub fn chats_in_space(&self, space_id: &str) -> Vec<&Chat> {
        let mut chats: Vec<&Chat> = self
            .visible_chats()
            .filter(|c| c.space_id.as_deref() == Some(space_id))
            .collect();
        sort_tabs(&mut chats);
        chats
    }

    pub fn selected_space_git(&self) -> bool {
        self.selected_space_row().is_some_and(|s| s.git_detected)
    }

    pub fn display_status_for(&self, chat: &Chat, now: DateTime<Utc>) -> ChatIndicator {
        if self.send_pending(&chat.id, now) {
            return ChatIndicator::Working;
        }
        display_status(chat, self.session_for(&chat.id), now)
    }

    pub fn overview_chats(&self, now: DateTime<Utc>) -> Vec<(ChatIndicator, &Chat)> {
        let mut rows: Vec<(ChatIndicator, &Chat)> = self
            .visible_chats()
            .filter(|c| match c.space_id.as_deref() {
                None => true,
                Some(id) => self.space_row(id).is_some(),
            })
            .map(|c| (self.display_status_for(c, now), c))
            .collect();
        sort_active(&mut rows);
        rows
    }

    pub fn sidebar_chats(
        &self,
        now: DateTime<Utc>,
        space_filter: Option<&str>,
    ) -> Vec<(ChatIndicator, &Chat)> {
        let in_filter = self.project_filter(space_filter);
        self.overview_chats(now)
            .into_iter()
            .filter(|(_, chat)| in_filter(chat))
            .collect()
    }

    pub fn project_filter<'a>(&'a self, filter: Option<&str>) -> impl Fn(&Chat) -> bool + 'a {
        let filter = filter.map(|id| {
            (
                id.to_owned(),
                self.space_row(id).map(space_proto::view::project_key),
            )
        });
        move |chat| {
            let Some((id, key)) = &filter else {
                return true;
            };
            match chat.space_id.as_deref() {
                Some(space_id) if space_id == id => true,
                Some(space_id) => key.as_ref().is_some_and(|key| {
                    self.space_row(space_id)
                        .is_some_and(|space| space_proto::view::project_key(space) == *key)
                }),
                None => false,
            }
        }
    }

    pub fn projects(&self) -> Vec<Vec<&Space>> {
        let mut seen = std::collections::HashSet::new();
        let mut projects: Vec<Vec<&Space>> = self
            .spaces
            .iter()
            .filter(|space| seen.insert(space_proto::view::project_key(space)))
            .map(|space| self.project_members(space))
            .collect();
        projects.sort_by_key(|members| {
            let representative = self.representative_space(members[0]);
            (
                representative.display_name().to_lowercase(),
                representative.id.clone(),
            )
        });
        projects
    }

    pub fn session_for(&self, chat_id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.chat_id == chat_id)
    }

    pub fn running_subagents_for(&self, chat_id: &str, now: DateTime<Utc>) -> u32 {
        running_subagents(self.session_for(chat_id), now)
    }

    pub fn indicator_for(&self, chat_id: &str, now: DateTime<Utc>) -> Indicator {
        if self.send_pending(chat_id, now) {
            return Indicator::Working;
        }
        space_proto::view::native_indicator(self.session_for(chat_id), now)
    }

    pub fn next_clock_transition(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.clock_deadlines()
            .filter(|deadline| *deadline > now)
            .min()
    }

    fn clock_transition_between(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
        self.clock_deadlines()
            .any(|deadline| from < deadline && deadline <= to)
    }

    fn clock_deadlines(&self) -> impl Iterator<Item = DateTime<Utc>> + '_ {
        let stale = self
            .sessions
            .iter()
            .filter(|session| {
                matches!(
                    session.activity_status(),
                    space_proto::SessionStatus::Working | space_proto::SessionStatus::AwaitingInput
                )
            })
            .map(|session| {
                session.updated_at + chrono::TimeDelta::milliseconds(SESSION_STALE_MS + 1)
            });
        let grace = self.pending_sends.values().map(|pending| {
            pending.started + chrono::TimeDelta::milliseconds(UNDELIVERED_GRACE_MS + 1)
        });

        let sync = self
            .sync_clocks
            .iter()
            .filter(|(id, _)| {
                self.selected_chat.as_deref() == Some(id.as_str())
                    || self.pending_sends.contains_key(*id)
            })
            .filter(|(id, _)| !self.chat_hosted_here(id))
            .flat_map(|(id, clock)| {
                let shown = clock.began + chrono::TimeDelta::milliseconds(SYNC_SHOWN_AFTER_MS);
                let room_down = self
                    .connectivity
                    .chats
                    .iter()
                    .find(|chat| &chat.chat_id == id)
                    .is_none_or(|chat| !chat.connected);
                let stalled = room_down
                    .then(|| clock.began + chrono::TimeDelta::milliseconds(SYNC_STALLED_AFTER_MS));
                std::iter::once(shown).chain(stalled)
            });
        stale.chain(grace).chain(sync)
    }

    pub fn watch_clock_transitions(&mut self, cx: &mut Context<Self>) {
        if self.clock.observation.is_none() {
            self.clock.observation =
                Some(cx.observe_self(|state, cx| state.arm_clock_transition(cx)));
        }
        self.arm_clock_transition(cx);
    }

    fn arm_clock_transition(&mut self, cx: &mut Context<Self>) {
        let now = clock_now();
        self.clock.checked_at = Some(now);
        let wake = self.next_clock_transition(now);
        if wake == self.clock.wake_at && self.clock.task.is_some() {
            return;
        }
        self.clock.wake_at = wake;
        self.clock.task = wake.map(|wake| {
            let delay = (wake - now).to_std().unwrap_or_default();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                this.update(cx, |state, cx| {
                    state.clock.wake_at = None;
                    state.clock.task = None;
                    let now = clock_now();
                    let from = state.clock.checked_at.unwrap_or(now);
                    if state.clock_transition_between(from, now) {
                        state.session_presence_seen = Some(now);
                        cx.notify();
                    } else {
                        state.arm_clock_transition(cx);
                    }
                })
                .ok();
            })
        });
    }

    pub fn selected_chat_row(&self) -> Option<&Chat> {
        let id = self.selected_chat.as_deref()?;
        self.chats.iter().find(|c| c.id == id)
    }

    pub fn archivable_selected_chat(&self) -> Option<&str> {
        self.selected_chat_row()
            .filter(|chat| !chat.archived)
            .map(|chat| chat.id.as_str())
    }

    pub fn change_request_for_chat(&self, chat: &Chat) -> Option<&ChangeRequestSummary> {
        self.change_requests
            .change_request_for_chat(chat, &self.spaces)
    }

    pub fn gate(&self) -> GatePhase {
        match &self.connection {
            ConnectionStatus::Connecting => GatePhase::Loading,
            ConnectionStatus::Failed(err) => GatePhase::Failed(err.clone()),
            ConnectionStatus::Ready => GatePhase::Ready,
        }
    }

    pub fn engine(&self) -> Option<&EngineHandle> {
        self.engine.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn set_test_engine(&mut self, handle: EngineHandle) {
        self.engine = Some(handle);
    }

    pub fn prepare_runtime_replacement(&mut self, cx: &mut Context<Self>) {
        self.engine = None;
        self.watch_tasks.clear();
        self.transcript_task = None;
        self.change_request_tasks.clear();
        self.change_requests = ChangeRequestClientState::default();
        self.connection = ConnectionStatus::Connecting;
        self.workspace_scope = None;
        self.spaces.clear();
        self.chats.clear();
        self.pending_side_chat = None;
        self.unsaved_side_chat = false;
        self.sessions.clear();
        self.sidebar_preferences = SidebarPreferencesState::default();
        self.session_presentation = None;
        self.selected_space = None;
        self.no_project = false;
        self.canvas_target = None;
        self.selected_chat = None;
        self.auto_selected = false;
        self.transcript.clear();
        self.transcript_baselines.clear();
        self.transcript_cache.clear();
        self.prepared_transcripts.clear();
        self.context_usage = None;
        self.transcript_revision = self.transcript_revision.wrapping_add(1);
        self.transcript_replayed = false;
        self.echoes.clear();
        self.pending_sends.clear();
        self.upload_progress = None;
        self.transfers.clear();
        self.local_device_id = None;
        self.sync_clocks.clear();
        self.link_roots_revision = self.link_roots_revision.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn side_chat_state(
        parent: &Entity<Self>,
        chat: Chat,
        unsaved: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = parent.read(cx);
        let engine = source.engine.clone();
        let mut state = Self::new();
        state.chats = source.chats.clone();
        if !state.chats.iter().any(|c| c.id == chat.id) {
            state.chats.push(chat.clone());
        }
        state.spaces = source.spaces.clone();
        state.data_dir = source.data_dir.clone();
        state.auto_selected = true;
        state.pending_side_chat = Some(chat.clone());
        state.unsaved_side_chat = unsaved;
        if let Some(engine) = engine {
            state.attach_engine(engine, cx);
        }
        state.select_chat(Some(chat.id), cx);
        state.watch_clock_transitions(cx);
        state
    }

    pub(crate) fn side_chat_unsaved(&self) -> bool {
        self.unsaved_side_chat
    }

    pub(crate) fn side_chat_harness_editable(&self) -> bool {
        self.unsaved_side_chat
            && self
                .selected_chat
                .as_ref()
                .is_some_and(|id| !self.pending_sends.contains_key(id))
    }

    pub(crate) fn chat_turn_running(&self, chat_id: &str) -> bool {
        self.sessions.iter().any(|session| {
            session.chat_id == chat_id
                && matches!(
                    session.status,
                    space_proto::SessionStatus::Working | space_proto::SessionStatus::AwaitingInput
                )
        })
    }

    pub(crate) fn harness_switchable(&self) -> bool {
        if self.side_chat_harness_editable() {
            return true;
        }
        !self.unsaved_side_chat
            && self.selected_chat.as_ref().is_some_and(|id| {
                !self.pending_sends.contains_key(id)
                    && !self.chat_turn_running(id)
                    && self.chat_host_supports(id, space_proto::capabilities::PROVIDER_SWITCH_V1)
            })
    }

    fn is_unsaved_side_chat(&self, chat_id: &str) -> bool {
        self.unsaved_side_chat
            && self
                .pending_side_chat
                .as_ref()
                .is_some_and(|chat| chat.id == chat_id)
    }

    pub(crate) fn unsaved_side_chat_create(&self, chat_id: &str) -> Option<serde_json::Value> {
        if !self.is_unsaved_side_chat(chat_id) {
            return None;
        }
        let chat = self.pending_side_chat.as_ref()?;
        Some(serde_json::json!({
            "op": "createChat",
            "chatId": chat.id,
            "deviceId": chat.device_id,
            "spaceId": chat.space_id,
            "config": chat.config,
            "branch": chat.branch,
            "cwd": chat.cwd,
            "parentChatId": chat.parent_chat_id,
        }))
    }

    pub(crate) fn side_chat_saved(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if !self.is_unsaved_side_chat(chat_id) {
            return;
        }
        self.unsaved_side_chat = false;
        if self.selected_chat.as_deref() == Some(chat_id) {
            self.focus_chat_sync(chat_id, cx);
            self.start_chat_watches(chat_id.to_owned(), cx);
        }
    }

    fn start_chat_watches(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let Some(handle) = self.engine.clone() else {
            return;
        };
        self.transcript_task = Some(spawn_transcript_watch(cx, handle.clone(), chat_id.clone()));
        if handle
            .engine_info()
            .supports(space_proto::capabilities::MESSAGE_QUEUE_V1)
        {
            self.queue_task = Some(spawn_queue_watch(cx, handle, chat_id));
        }
    }

    pub fn bootstrap(state: Entity<AppState>, config: EngineBootConfig, cx: &mut App) {
        let data_dir = config.data_dir.clone();
        state.update(cx, |s, cx| {
            s.connection = ConnectionStatus::Connecting;
            s.workspace_scope = None;
            s.data_dir = Some(data_dir);
            s.boot_config = Some(config.clone());

            s.engine_losses.clear();
            s.reconnect_task = None;
            cx.notify();
        });
        Self::connect(state, config, cx);
    }

    pub fn expect_engine_exit(&mut self) {
        self.engine_exit_expected = true;
    }

    fn engine_connection_lost(&mut self, handle: &EngineHandle, cx: &mut Context<Self>) {
        let current = self
            .engine
            .as_ref()
            .is_some_and(|engine| engine.same_connection(handle));
        if !current || self.engine_exit_expected {
            return;
        }
        let Some(config) = self.boot_config.clone() else {
            return;
        };

        let reason = handle.client().close_reason();
        let respawn = record_engine_loss(&mut self.engine_losses, std::time::Instant::now());
        self.engine = None;
        self.watch_tasks.clear();
        self.transcript_task = None;
        self.queue_task = None;
        self.change_request_tasks.clear();
        self.focus_task = None;
        let Some(delay) = respawn else {
            let log = config.data_dir.join("logs").join("space-engine.log");
            tracing::error!(
                losses = self.engine_losses.len(),
                reason = reason.as_deref().unwrap_or("the engine went away"),
                "the engine connection keeps dropping; giving up until Retry"
            );
            self.connection = ConnectionStatus::Failed(match reason {
                Some(reason) => format!(
                    "Space keeps losing its connection to the engine: {reason}. \
                     Details are in {}.",
                    log.display()
                ),
                None => format!(
                    "Space's engine keeps stopping unexpectedly. Details are in {}.",
                    log.display()
                ),
            });
            cx.notify();
            return;
        };
        tracing::warn!(?delay, ?reason, "lost the engine connection; reconnecting");
        self.reconnect_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = cx.update(|cx| {
                let Some(state) = this.upgrade() else {
                    return;
                };

                let still_down = {
                    let state = state.read(cx);
                    state.engine.is_none() && !state.engine_exit_expected
                };
                if still_down {
                    Self::connect(state, config, cx);
                }
            });
        }));
        cx.notify();
    }

    pub fn set_viewport_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.viewport_focused == focused && self.focus_task.is_some() {
            return;
        }
        self.viewport_focused = focused;
        self.report_focus(cx);
    }

    fn report_focus(&mut self, cx: &mut Context<Self>) {
        const REPEAT: std::time::Duration = std::time::Duration::from_secs(20);
        let Some(engine) = self.engine.clone().filter(|engine| {
            engine
                .engine_info()
                .supports(space_proto::capabilities::DESKTOP_NOTIFICATIONS_V1)
        }) else {
            self.focus_task = None;
            return;
        };
        let viewport_id = self.viewport_id.clone();
        let focused = self.viewport_focused;
        self.focus_task = Some(cx.spawn(async move |_, cx| {
            loop {
                let params = serde_json::json!({ "viewportId": viewport_id, "focused": focused });
                if let Err(error) = engine
                    .client()
                    .call(methods::SET_VIEWPORT_FOCUS, params)
                    .await
                {
                    tracing::debug!(%error, "viewport focus report failed");
                }
                if !focused {
                    return;
                }
                cx.background_executor().timer(REPEAT).await;
            }
        }));
    }

    pub fn viewport_closing(&self) -> Option<impl std::future::Future<Output = ()> + use<>> {
        let engine = self.engine.clone().filter(|engine| {
            engine
                .engine_info()
                .supports(space_proto::capabilities::DESKTOP_NOTIFICATIONS_V1)
        })?;
        let params = serde_json::json!({ "viewportId": self.viewport_id, "focused": false });
        Some(async move {
            let _ = engine
                .client()
                .call(methods::SET_VIEWPORT_FOCUS, params)
                .await;
        })
    }

    pub fn engine_posts_banners(&self) -> bool {
        self.engine.as_ref().is_some_and(|engine| {
            engine
                .engine_info()
                .supports(space_proto::capabilities::DESKTOP_NOTIFICATIONS_V1)
        })
    }

    fn connect(state: Entity<AppState>, config: EngineBootConfig, cx: &mut App) {
        let boot = Tokio::spawn(cx, EngineHandle::bootstrap(config));
        cx.spawn(async move |cx| {
            let outcome = match boot.await {
                Ok(Ok(handle)) => Ok(handle),
                Ok(Err(err)) => Err(format!("{err:#}")),
                Err(join_err) => Err(join_err.to_string()),
            };

            state.update(cx, |s, cx| match outcome {
                Ok(handle) => s.attach_engine(handle, cx),
                Err(message) => {
                    tracing::error!(%message, "engine bootstrap failed");
                    s.connection = ConnectionStatus::Failed(message);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn attach_engine(&mut self, handle: EngineHandle, cx: &mut Context<Self>) {
        self.connectivity_observed = false;
        let engine_info = handle.engine_info();
        let supports_harness_updates =
            engine_info.supports(space_proto::capabilities::HARNESS_UPDATES_V1);
        self.workspace_scope = Some(engine_info.workspace_scope);
        self.local_device_id = Some(engine_info.device_id.clone());
        self.link_roots_revision = self.link_roots_revision.wrapping_add(1);
        if !supports_harness_updates {
            self.harness_updates.clear();
        }
        self.engine = Some(handle.clone());
        self.engine_exit_expected = false;
        let watched = handle.clone();
        self.connection_task = Some(cx.spawn(async move |this, cx| {
            watched.closed().await;
            this.update(cx, |state, cx| state.engine_connection_lost(&watched, cx))
                .ok();
        }));
        self.report_focus(cx);
        let mut watch_tasks = Vec::with_capacity(10);
        if let Some(task) = spawn_deferred_engine_watch(cx, handle.clone()) {
            watch_tasks.push(task);
        }
        watch_tasks.extend([
            spawn_watch(
                cx,
                handle.clone(),
                methods::WATCH_SESSIONS,
                AppState::apply_sessions,
            ),
            spawn_chats_watch(cx, handle.clone()),
            spawn_watch(
                cx,
                handle.clone(),
                methods::WATCH_SIDEBAR_PREFERENCES,
                AppState::apply_sidebar_preferences,
            ),
            spawn_watch(
                cx,
                handle.clone(),
                methods::WATCH_SPACES,
                AppState::apply_spaces,
            ),
        ]);
        if supports_harness_updates {
            watch_tasks.push(spawn_watch(
                cx,
                handle.clone(),
                methods::WATCH_HARNESS_UPDATES,
                AppState::apply_harness_updates,
            ));
        }

        watch_tasks.push(cx.spawn({
            let engine = handle.clone();
            async move |this, cx| {
                let Ok(value) = engine
                    .client()
                    .call(methods::LIST_HARNESSES, serde_json::json!({}))
                    .await
                else {
                    return;
                };
                let Ok(list) =
                    serde_json::from_value::<Vec<space_engine::registry::HarnessDescriptor>>(value)
                else {
                    return;
                };
                this.update(cx, |state, cx| {
                    state.apply_harnesses(list);
                    cx.notify();
                })
                .ok();
            }
        }));

        watch_tasks.push(cx.spawn({
            let engine = handle.clone();
            async move |this, cx| {
                let Ok(status) = engine
                    .client()
                    .call(methods::GET_CONNECT_SETTINGS, serde_json::json!({}))
                    .await
                else {
                    return;
                };
                let Ok(status) =
                    serde_json::from_value::<space_engine::connect::ConnectStatus>(status)
                else {
                    return;
                };
                this.update(cx, |state, _| state.apply_connect(status)).ok();
            }
        }));
        self.watch_tasks = watch_tasks;
        self.apply_connectivity(space_proto::Connectivity {
            state: space_proto::ConnectivityState::Disabled,
            ..Default::default()
        });
        self.apply_transfers(Vec::new());
        self.reconcile_change_request_watches(cx);

        self.connection = ConnectionStatus::Ready;

        if let Some(chat_id) = self.selected_chat.clone() {
            self.transcript_task =
                Some(spawn_transcript_watch(cx, handle.clone(), chat_id.clone()));
            if handle
                .engine_info()
                .supports(space_proto::capabilities::MESSAGE_QUEUE_V1)
            {
                self.queue_task = Some(spawn_queue_watch(cx, handle, chat_id));
            }
        }
        cx.notify();
    }

    fn reconcile_change_request_watches(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.engine.clone() else {
            self.change_request_tasks.clear();
            return;
        };
        let targets = if self.change_requests_visible {
            desired_watch_targets(&self.chats, &self.spaces, |device| {
                !self.change_requests.is_supported(device)
            })
        } else {
            HashSet::new()
        };

        self.change_request_tasks
            .retain(|target, _| targets.contains(target));
        self.change_requests.retain_targets(&targets);

        for target in targets {
            if self.change_request_tasks.contains_key(&target) {
                continue;
            }
            let task = spawn_change_request_watch(cx, handle.clone(), target.clone());
            self.change_request_tasks.insert(target, task);
        }
    }

    pub fn set_change_requests_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.change_requests_visible != visible {
            self.change_requests_visible = visible;
            self.reconcile_change_request_watches(cx);
        }
    }

    pub fn open_deep_link(&mut self, url: &str, cx: &mut Context<Self>) {
        match crate::links::parse_space_conversation_link(url) {
            Ok(link) => {
                self.pending_deep_link = Some(link);
                self.apply_pending_deep_link(cx);
            }
            Err(error) => self.deep_link_notice = Some(error.to_string()),
        }
        cx.notify();
    }

    fn apply_pending_deep_link(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(link) = self.pending_deep_link.clone() else {
            return false;
        };
        let Some(locator) =
            crate::links::workspace_locator(self.workspace_scope, self.local_device_id.as_deref())
        else {
            return false;
        };
        if locator != link.workspace {
            self.pending_deep_link = None;
            self.deep_link_notice =
                Some("This conversation link belongs to another workspace".into());
            return true;
        }
        if self.chats.iter().any(|chat| chat.id == link.chat_id) {
            self.pending_deep_link = None;
            self.select_chat(Some(link.chat_id), cx);
            true
        } else {
            self.pending_deep_link = None;
            self.deep_link_notice = Some("The linked conversation was not found".into());
            true
        }
    }

    pub fn take_deep_link_notice(&mut self) -> Option<String> {
        self.deep_link_notice.take()
    }

    pub fn select_chat(&mut self, chat_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(id) = &chat_id
            && !self.is_unsaved_side_chat(id)
        {
            self.focus_chat_sync(id, cx);
        }
        if self.selected_chat == chat_id {
            if let Some(id) = chat_id {
                self.mark_chat_seen(&id, cx);
            }
            return;
        }

        if let Some(id) = &chat_id
            && self.sync_clocks.contains_key(id)
        {
            self.sync_clocks
                .insert(id.clone(), SyncClock { began: clock_now() });
        }
        match (&self.selected_chat, &chat_id) {
            (None, Some(_)) => self.canvas_target = Some(self.current_canvas_target()),
            (Some(_), None) => self.restore_canvas_target(),
            _ => {}
        }

        let cached = self
            .transcript_cache
            .iter()
            .position(|cached| Some(&cached.chat_id) == chat_id.as_ref())
            .and_then(|index| self.transcript_cache.remove(index));
        if let Some(previous) = &self.selected_chat {
            let old_baseline = self.transcript_baselines.remove(previous);
            cx.background_executor()
                .spawn(async move {
                    drop(old_baseline);
                })
                .detach();
            let prepared = self.prepared_transcripts.remove(previous);
            if self.transcript_replayed {
                let entries = std::mem::take(&mut self.transcript);
                let bytes = prepared.as_ref().map_or_else(
                    || {
                        entries
                            .iter()
                            .map(|entry| {
                                std::mem::size_of::<SessionMessageEntry>()
                                    + entry.id.len()
                                    + entry
                                        .parts
                                        .iter()
                                        .map(|part| {
                                            std::mem::size_of::<space_doc::MessagePart>()
                                                + part.byte_len()
                                        })
                                        .sum::<usize>()
                            })
                            .sum()
                    },
                    |p| p.bytes,
                );
                self.transcript_cache.push_back(CachedTranscript {
                    prepared,
                    chat_id: previous.clone(),
                    entries,
                    context_usage: self.context_usage,
                    bytes,
                });
                while self.transcript_cache.len() > TRANSCRIPT_CACHE_CAP
                    || self
                        .transcript_cache
                        .iter()
                        .map(|cached| cached.bytes)
                        .sum::<usize>()
                        > TRANSCRIPT_CACHE_BYTES
                {
                    let evicted = self.transcript_cache.pop_front();
                    cx.background_executor()
                        .spawn(async move {
                            drop(evicted);
                        })
                        .detach();
                }
            }
        }
        self.selected_chat = chat_id.clone();

        self.adopt_pending_sends(Utc::now());
        self.auto_selected = true;
        self.transcript.clear();
        self.context_usage = None;
        self.transcript_revision = self.transcript_revision.wrapping_add(1);
        self.transcript_replayed = false;
        if let Some(cached) = cached {
            self.transcript_baselines.insert(
                cached.chat_id.clone(),
                cached
                    .prepared
                    .as_ref()
                    .map(|p| p.navigation_baseline.clone())
                    .unwrap_or_else(|| {
                        Arc::new(space_doc::TranscriptBaseline::capture(&cached.entries))
                    }),
            );
            if let Some(prepared) = cached.prepared {
                self.prepared_transcripts.insert(cached.chat_id, prepared);
            }
            self.transcript = cached.entries;
            self.context_usage = cached.context_usage;
            self.transcript_replayed = true;
        }
        self.transcript_task = None;
        self.queue.clear();
        self.queue_task = None;
        if let Some(id) = chat_id.as_deref() {
            if let Some(chat) = self.chats.iter().find(|c| c.id == id) {
                match chat.space_id.clone() {
                    Some(space_id) => {
                        self.selected_space = Some(space_id);
                        self.no_project = false;
                    }
                    None => {
                        self.selected_space = None;
                        self.no_project = true;
                    }
                }
            }
            self.mark_chat_seen(id, cx);
        }
        if let Some(chat_id) = chat_id {
            if self.is_unsaved_side_chat(&chat_id) {
                self.transcript_replayed = true;
            } else {
                self.start_chat_watches(chat_id, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn refresh_selected_queue(&mut self, cx: &mut Context<Self>) {
        self.queue_task = None;
        let (Some(chat_id), Some(handle)) = (self.selected_chat.clone(), self.engine.clone())
        else {
            return;
        };
        if handle
            .engine_info()
            .supports(space_proto::capabilities::MESSAGE_QUEUE_V1)
        {
            self.queue_task = Some(spawn_queue_watch(cx, handle, chat_id));
        }
    }

    pub fn select_space(&mut self, space_id: Option<String>, cx: &mut Context<Self>) {
        match &space_id {
            Some(_) => self.no_project = false,
            None => self.no_project = true,
        }
        if self.selected_space == space_id && space_id.is_some() {
            cx.notify();
            return;
        }
        self.selected_space = space_id;
        cx.notify();
    }

    pub fn mark_chat_seen(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let unseen = self
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .is_some_and(|chat| {
                space_proto::view::has_unseen_activity(chat, self.session_for(chat_id))
            });
        let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id) else {
            return;
        };
        if !unseen {
            return;
        }
        chat.last_seen_at = Some(Utc::now());
        cx.notify();
        let Some(handle) = self.engine.clone() else {
            return;
        };
        let chat_id = chat_id.to_string();
        cx.spawn(async move |_, _| {
            let params = serde_json::json!({ "op": "markChatSeen", "chatId": chat_id });
            if let Err(err) = handle.client().call(methods::MUTATE, params).await {
                tracing::warn!(chat = %chat_id, error = %err, "markChatSeen failed");
            }
        })
        .detach();
    }

    pub(crate) fn focus_chat_sync(&self, chat_id: &str, cx: &mut Context<Self>) {
        let Some(handle) = self.engine.clone() else {
            return;
        };
        let chat_id = chat_id.to_owned();
        cx.spawn(async move |_, _| {
            if let Err(error) = handle
                .client()
                .call(
                    methods::FOCUS_CHAT,
                    serde_json::json!({ "chatId": chat_id }),
                )
                .await
            {
                tracing::debug!(%chat_id, %error, "chat focus sync hint unavailable");
            }
        })
        .detach();
    }

    pub(crate) fn focus_subagent_sync(&self, doc_id: &str, cx: &mut Context<Self>) {
        if self.sub_watch_tasks.contains_key(doc_id) {
            self.focus_chat_sync(doc_id, cx);
        }
    }
}

fn spawn_deferred_engine_watch(
    cx: &mut Context<AppState>,
    handle: EngineHandle,
) -> Option<Task<()>> {
    let mut deferred = handle.deferred_state()?;
    Some(cx.spawn(async move |this, cx| {
        let Err(failure) = wait_for_deferred_engine(&mut deferred).await else {
            return;
        };
        tracing::error!(error = %failure, "engine assembly failed after attachment");

        handle.shutdown().await;
        this.update(cx, |state, cx| {
            state.connection = ConnectionStatus::Failed(failure);
            cx.notify();
        })
        .ok();
    }))
}

fn spawn_chats_watch(cx: &mut Context<AppState>, handle: EngineHandle) -> Task<()> {
    cx.spawn(async move |this, cx| {
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
        loop {
            let mut rx = match handle
                .client()
                .subscribe(methods::WATCH_CHATS, serde_json::json!({}))
                .await
            {
                Ok(rx) => rx,
                Err(err) => {
                    tracing::debug!(error = %err, "chats watch unavailable; retrying");
                    if this.update(cx, |_, _| {}).is_err() {
                        return;
                    }
                    cx.background_executor().timer(RETRY_DELAY).await;
                    continue;
                }
            };
            while let Some(value) = rx.recv().await {
                let parsed: Vec<Chat> = match serde_json::from_value(value) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        tracing::warn!(error = %err, "dropping malformed chats frame");
                        continue;
                    }
                };
                let alive = this.update(cx, |state, cx| {
                    let changed = state.apply_chats(parsed);
                    let linked = state.apply_pending_deep_link(cx);
                    if changed {
                        state.reconcile_change_request_watches(cx);
                    }
                    if changed || linked {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
            tracing::debug!("chats stream ended; resubscribing");
            if this.update(cx, |_, _| {}).is_err() {
                return;
            }
            cx.background_executor().timer(RETRY_DELAY).await;
        }
    })
}

pub use space_proto::version_triple;

fn spawn_change_request_watch(
    cx: &mut Context<AppState>,
    handle: EngineHandle,
    target: ChangeRequestWatchKey,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

        const MAX_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
        let mut retry_delay = RETRY_DELAY;
        loop {
            let params = watch_params(&target);

            let mut subscription = match handle
                .client()
                .subscribe_checked(methods::WATCH_CHECKOUT_CHANGE_REQUEST, params)
                .await
            {
                Ok(subscription) => {
                    retry_delay = RETRY_DELAY;
                    subscription
                }
                Err(RpcError::UnknownMethod(_)) => {
                    tracing::debug!(
                        device = %target.device_id,
                        "checkout change requests unsupported on device"
                    );
                    this.update(cx, |state, cx| {
                        state
                            .change_requests
                            .mark_unsupported(target.device_id.clone(), None);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(err) => {
                    tracing::debug!(
                        device = %target.device_id,
                        cwd = %target.cwd,
                        error = %err,
                        "checkout change request watch unavailable; retrying"
                    );
                    if this.update(cx, |_, _| {}).is_err() {
                        return;
                    }
                    cx.background_executor().timer(retry_delay).await;
                    retry_delay = (retry_delay * 2).min(MAX_RETRY_DELAY);
                    continue;
                }
            };

            while let Some(value) = subscription.recv().await {
                let snapshot: CheckoutChangeRequestStatus = match serde_json::from_value(value) {
                    Ok(snapshot) => snapshot,
                    Err(err) => {
                        tracing::warn!(
                            device = %target.device_id,
                            cwd = %target.cwd,
                            error = %err,
                            "dropping malformed checkout change request frame"
                        );
                        continue;
                    }
                };
                if this
                    .update(cx, |state, cx| {
                        if state.change_requests.store(target.clone(), snapshot) {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }

            tracing::debug!(
                device = %target.device_id,
                cwd = %target.cwd,
                "checkout change request stream ended; resubscribing"
            );
            if this.update(cx, |_, _| {}).is_err() {
                return;
            }
            cx.background_executor().timer(RETRY_DELAY).await;
        }
    })
}

fn spawn_watch<T: DeserializeOwned + 'static>(
    cx: &mut Context<AppState>,
    handle: EngineHandle,
    method: &'static str,
    apply: fn(&mut AppState, T) -> bool,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
        loop {
            let mut rx = match handle
                .client()
                .subscribe(method, serde_json::json!({}))
                .await
            {
                Ok(rx) => rx,
                Err(err) => {
                    tracing::debug!(method, error = %err, "watch unavailable; retrying");
                    if this.update(cx, |_, _| {}).is_err() {
                        return;
                    }
                    cx.background_executor().timer(RETRY_DELAY).await;
                    continue;
                }
            };
            while let Some(value) = rx.recv().await {
                let parsed: T = match serde_json::from_value(value) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        tracing::warn!(method, error = %err, "dropping malformed watch frame");
                        continue;
                    }
                };
                let alive = this.update(cx, |state, cx| {
                    let changed = apply(state, parsed);
                    let linked = state.apply_pending_deep_link(cx);
                    if changed && method == methods::WATCH_SPACES {
                        state.reconcile_change_request_watches(cx);
                    }
                    if changed || linked {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
            tracing::debug!(method, "watch stream ended; resubscribing");
            if this.update(cx, |_, _| {}).is_err() {
                return;
            }
            cx.background_executor().timer(RETRY_DELAY).await;
        }
    })
}

fn spawn_transcript_watch(
    cx: &mut Context<AppState>,
    handle: EngineHandle,
    chat_id: String,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
        'resubscribe: loop {
            let params = serde_json::json!({ "chatId": chat_id, "openingTail": true });
            let mut rx = match handle
                .client()
                .subscribe_checked(methods::WATCH_DOC_MESSAGES, params)
                .await
            {
                Ok(rx) => rx,
                Err(err) => {
                    tracing::warn!(%chat_id, error = %err, "transcript watch failed; retrying");
                    if this.update(cx, |_, _| {}).is_err() {
                        return;
                    }
                    cx.background_executor().timer(RETRY_DELAY).await;
                    continue 'resubscribe;
                }
            };
            let mut preparation = WatchPreparation::new(cx.background_executor().clone());
            while let Some(value) = rx.recv().await {
                let history_pending = value
                    .get("historyPending")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let update: space_doc::TranscriptUpdate =
                            serde_json::from_value(value).map_err(|e| e.to_string())?;
                        let prepared = preparation.prepare(&update).map_err(|e| e.to_string())?;
                        Ok::<_, String>((update, prepared, preparation))
                    })
                    .await;
                let (update, prepared, next_preparation) = match decoded {
                    Ok(frame) => frame,
                    Err(err) => {
                        tracing::warn!(error = %err, "malformed transcript frame; resubscribing");
                        cx.background_executor().timer(RETRY_DELAY).await;
                        continue 'resubscribe;
                    }
                };
                preparation = next_preparation;
                let mut desync = false;
                let alive = this.update(cx, |state, cx| {
                    if state.selected_chat.as_deref() == Some(chat_id.as_str()) {
                        if history_pending && state.transcript_replayed {
                            return;
                        }
                        if let Err(err) =
                            state.receive_opening_transcript_update(update, history_pending, cx)
                        {
                            tracing::warn!(%chat_id, error = %err, "resubscribing transcript");
                            desync = true;
                        } else {
                            state.prepared_transcripts.insert(chat_id.clone(), prepared);
                        }
                    }
                });
                if alive.is_err() {
                    return;
                }
                if desync {
                    continue 'resubscribe;
                }
            }

            tracing::debug!(%chat_id, "transcript stream ended; resubscribing");
            if this.update(cx, |_, _| {}).is_err() {
                return;
            }
            cx.background_executor().timer(RETRY_DELAY).await;
        }
    })
}

fn spawn_queue_watch(
    cx: &mut Context<AppState>,
    handle: EngineHandle,
    chat_id: String,
) -> Task<()> {
    #[derive(serde::Deserialize)]
    struct QueueFrame {
        #[serde(default)]
        items: Vec<space_doc::QueuedMessage>,
    }
    cx.spawn(async move |this, cx| {
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
        'resubscribe: loop {
            let params = serde_json::json!({ "chatId": chat_id });
            let mut rx = match handle
                .client()
                .subscribe_checked(methods::WATCH_QUEUE, params)
                .await
            {
                Ok(rx) => rx,
                Err(err) => {
                    tracing::debug!(%chat_id, error = %err, "queue watch failed; retrying");
                    if this.update(cx, |_, _| {}).is_err() {
                        return;
                    }
                    cx.background_executor().timer(RETRY_DELAY).await;
                    continue 'resubscribe;
                }
            };
            while let Some(value) = rx.recv().await {
                let frame: QueueFrame = match serde_json::from_value(value) {
                    Ok(frame) => frame,
                    Err(err) => {
                        tracing::warn!(error = %err, "dropping malformed queue frame");
                        continue;
                    }
                };
                let alive = this.update(cx, |state, cx| {
                    if state.selected_chat.as_deref() == Some(chat_id.as_str()) {
                        state.apply_queue(frame.items);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
            if this.update(cx, |_, _| {}).is_err() {
                return;
            }
            cx.background_executor().timer(RETRY_DELAY).await;
        }
    })
}

fn spawn_subagent_watch(
    cx: &mut Context<AppState>,
    handle: EngineHandle,
    doc_id: String,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);
        'resubscribe: loop {
            let params = serde_json::json!({ "chatId": doc_id });
            let mut rx = match handle
                .client()
                .subscribe_checked(methods::WATCH_DOC_MESSAGES, params)
                .await
            {
                Ok(rx) => rx,
                Err(err) => {
                    tracing::warn!(%doc_id, error = %err, "subagent watch failed; retrying");
                    if this.update(cx, |_, _| {}).is_err() {
                        return;
                    }
                    cx.background_executor().timer(RETRY_DELAY).await;
                    continue 'resubscribe;
                }
            };
            let mut preparation = WatchPreparation::new(cx.background_executor().clone());
            while let Some(value) = rx.recv().await {
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let update: space_doc::TranscriptUpdate =
                            serde_json::from_value(value).map_err(|e| e.to_string())?;
                        let prepared = preparation.prepare(&update).map_err(|e| e.to_string())?;
                        Ok::<_, String>((update, prepared, preparation))
                    })
                    .await;
                let (update, prepared, next_preparation) = match decoded {
                    Ok(frame) => frame,
                    Err(err) => {
                        tracing::warn!(error = %err, "malformed subagent frame; resubscribing");
                        cx.background_executor().timer(RETRY_DELAY).await;
                        continue 'resubscribe;
                    }
                };
                preparation = next_preparation;
                let mut desync = false;
                let alive = this.update(cx, |state, cx| {
                    if let Some(rows) = state.sub_transcripts.get_mut(&doc_id) {
                        let frame = update.frame;
                        let text_only = is_text_append(&frame);
                        state.transcript_revision = state.transcript_revision.wrapping_add(1);
                        if let Err(err) = space_doc::apply_transcript_frame(rows, frame) {
                            tracing::warn!(%doc_id, error = %err, "resubscribing subagent watch");
                            desync = true;
                        }
                        if !desync {
                            state.prepared_transcripts.insert(doc_id.clone(), prepared);
                        }
                        if !desync && let Some(baseline) = update.replay_baseline {
                            state
                                .transcript_baselines
                                .insert(doc_id.clone(), Arc::new(baseline));
                        }
                        if text_only && !desync {
                            cx.emit(TranscriptTextChanged {
                                doc_id: doc_id.clone(),
                            });
                        } else {
                            cx.notify();
                        }
                    }
                });
                if alive.is_err() {
                    return;
                }
                if desync {
                    continue 'resubscribe;
                }
            }
            tracing::debug!(%doc_id, "subagent stream ended; resubscribing");
            if this.update(cx, |_, _| {}).is_err() {
                return;
            }
            cx.background_executor().timer(RETRY_DELAY).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use gpui::AppContext;
    use space_engine::{EngineCore, default_registry};
    use space_rpc::RpcReply;

    use space_proto::{DoneStatus, SessionStatus};

    async fn free_port() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    }

    struct LegacyIdentityRpc;

    #[async_trait]
    impl RpcService for LegacyIdentityRpc {
        async fn handle(
            &self,
            method: &str,
            _params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            match method {
                methods::LOCAL_DEVICE => {
                    RpcReply::value(&serde_json::json!({ "deviceId": "legacy-device" }))
                }
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    struct DeferredIdentityRpc {
        engine_info: EngineInfo,
        state: tokio::sync::watch::Receiver<DeferredEngineState>,
    }

    #[async_trait]
    impl RpcService for DeferredIdentityRpc {
        async fn handle(
            &self,
            method: &str,
            _params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            match method {
                methods::ENGINE_INFO => RpcReply::value(&self.engine_info),
                methods::ENGINE_READY => {
                    let mut state = self.state.clone();
                    wait_for_deferred_engine(&mut state)
                        .await
                        .map_err(RpcError::Failed)?;
                    RpcReply::value(&serde_json::json!({ "ready": true }))
                }
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    #[tokio::test]
    async fn remote_viewport_treats_legacy_daemon_as_ready() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();

        let token = space_rpc::ipc_auth::issue_token(dir.path()).unwrap();
        let server = tokio::spawn(space_rpc::serve_ws_listener(
            listener,
            Arc::new(LegacyIdentityRpc),
            token,
        ));
        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        })
        .await
        .expect("legacy daemon remains attachable");

        let mut deferred = handle
            .deferred_state()
            .expect("remote viewport tracks readiness");
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            wait_for_deferred_engine(&mut deferred),
        )
        .await
        .expect("legacy readiness fallback completes")
        .expect("unknown EngineReady means the old daemon is assembled");

        handle.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn bootstrap_embeds_engine_when_port_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: free_port().await,
            default_harness: HarnessId::Mock,
        })
        .await
        .unwrap();
        assert_eq!(handle.mode(), EngineMode::InProcess);
        assert!(matches!(
            handle
                .deferred_state()
                .expect("embedded lifecycle")
                .borrow()
                .clone(),
            DeferredEngineState::Ready
        ));

        let harnesses = handle
            .client()
            .call(methods::LIST_HARNESSES, serde_json::json!({}))
            .await
            .unwrap();
        assert!(harnesses.as_array().is_some_and(|h| !h.is_empty()));
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn bootstrap_reports_local_assembly_failure_before_returning_a_handle() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("local-profile.json"), b"corrupt").unwrap();
        let port = free_port().await;

        let error = match EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        })
        .await
        {
            Ok(handle) => {
                handle.shutdown().await;
                panic!("a corrupt local store must fail bootstrap")
            }
            Err(error) => error,
        };

        assert!(!format!("{error:#}").is_empty());
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err(),
            "failed bootstrap must release the IPC listener"
        );
    }

    #[tokio::test]
    async fn deferred_engine_failure_remains_observable_after_early_attach() {
        let (state_tx, mut state_rx) = tokio::sync::watch::channel(DeferredEngineState::Waiting);
        state_tx.send_replace(DeferredEngineState::Failed("store failed".into()));

        assert_eq!(
            wait_for_deferred_engine(&mut state_rx).await,
            Err("store failed".into())
        );
    }

    #[tokio::test]
    async fn remote_viewport_observes_deferred_engine_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (state_tx, state_rx) = tokio::sync::watch::channel(DeferredEngineState::Waiting);
        let dir = tempfile::tempdir().unwrap();
        let token = space_rpc::ipc_auth::issue_token(dir.path()).unwrap();
        let server = tokio::spawn(space_rpc::serve_ws_listener(
            listener,
            Arc::new(DeferredIdentityRpc {
                engine_info: EngineInfo {
                    device_id: "owner-device".into(),
                    workspace_scope: WorkspaceScope::Local,
                    cursor_sdk_version: None,
                    capabilities: space_proto::capabilities::current(),
                },
                state: state_rx,
            }),
            token,
        ));

        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        })
        .await
        .expect("second viewport attaches over IPC");
        assert!(matches!(handle.mode(), EngineMode::Remote { .. }));

        let mut deferred = handle
            .deferred_state()
            .expect("remote viewport tracks engine readiness");
        state_tx.send_replace(DeferredEngineState::Failed("store failed".into()));
        assert_eq!(
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                wait_for_deferred_engine(&mut deferred),
            )
            .await
            .expect("remote readiness probe completes"),
            Err("store failed".into())
        );

        handle.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn an_embedded_engine_serves_the_ipc_port_for_other_viewports() {
        let dir = tempfile::tempdir().unwrap();
        let port = free_port().await;
        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        })
        .await
        .unwrap();
        assert_eq!(handle.mode(), EngineMode::InProcess);

        assert!(
            space_rpc::connect_ws(&format!("ws://127.0.0.1:{port}"), None)
                .await
                .is_err(),
            "the IPC port must not serve a dial without the engine's token"
        );
        let attached = space_rpc::connect_ipc(port, Some(dir.path()))
            .await
            .expect("a second viewport must be able to attach");
        let harnesses = attached
            .call(methods::LIST_HARNESSES, serde_json::json!({}))
            .await
            .unwrap();
        assert!(harnesses.as_array().is_some_and(|h| !h.is_empty()));

        handle.shutdown().await;
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err(),
            "the port must be released on shutdown"
        );
    }

    #[tokio::test]
    async fn concurrent_bootstraps_elect_one_embedded_engine() {
        let dir = tempfile::tempdir().unwrap();
        let port = free_port().await;
        let config = EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        };
        let (a, b) = tokio::join!(
            EngineHandle::bootstrap(config.clone()),
            EngineHandle::bootstrap(config.clone()),
        );
        let a = a.expect("first viewport boots");
        let b = b.expect("second viewport boots");

        let modes = [a.mode(), b.mode()];
        assert_eq!(
            modes
                .iter()
                .filter(|mode| **mode == EngineMode::InProcess)
                .count(),
            1,
            "exactly one viewport embeds: {modes:?}"
        );
        assert_eq!(
            modes
                .iter()
                .filter(|mode| matches!(mode, EngineMode::Remote { .. }))
                .count(),
            1,
            "the other attaches over IPC: {modes:?}"
        );

        for handle in [&a, &b] {
            let mut deferred = handle.deferred_state().expect("lifecycle tracked");
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                wait_for_deferred_engine(&mut deferred),
            )
            .await
            .expect("readiness resolves")
            .expect("both viewports reach Ready");
        }

        b.shutdown().await;
        a.shutdown().await;
    }

    #[tokio::test]
    async fn the_background_engine_starts_only_on_a_free_real_port() {
        let free = free_port().await;
        assert!(EngineHandle::should_launch_background(true, free).await);
        assert!(!EngineHandle::should_launch_background(false, free).await);

        assert!(!EngineHandle::should_launch_background(true, 0).await);

        let squatter = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let taken = squatter.local_addr().unwrap().port();
        assert!(!EngineHandle::should_launch_background(true, taken).await);
    }

    #[test]
    fn a_lost_engine_respawns_with_backoff_then_stops_to_show_the_failure() {
        use std::time::Duration;
        let start = std::time::Instant::now();
        let mut losses = Vec::new();
        assert_eq!(
            record_engine_loss(&mut losses, start),
            Some(Duration::from_secs(1))
        );

        assert_eq!(
            record_engine_loss(
                &mut losses,
                start + ENGINE_LOSS_WINDOW + Duration::from_secs(1)
            ),
            Some(Duration::from_secs(1))
        );
        let burst = start + Duration::from_secs(3600);
        let delays: Vec<_> = (0..5)
            .map(|n| record_engine_loss(&mut losses, burst + Duration::from_secs(n)))
            .collect();
        assert_eq!(
            delays,
            vec![
                Some(Duration::from_secs(1)),
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(5)),
                Some(Duration::from_secs(15)),
                None,
            ]
        );
    }

    #[tokio::test]
    async fn a_stranger_on_the_ipc_port_does_not_wedge_the_window() {
        let squatter = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = squatter.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        })
        .await
        .expect("a taken port must not fail the boot");
        assert_eq!(handle.mode(), EngineMode::InProcess);
        assert!(
            handle
                .client()
                .call(methods::LIST_HARNESSES, serde_json::json!({}))
                .await
                .is_ok(),
            "the window still works over its own transport"
        );
        handle.shutdown().await;
        drop(squatter);
    }

    #[tokio::test]
    async fn production_bootstrap_opens_local_data_without_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: dir.path().to_path_buf(),
            ipc_port: free_port().await,
            default_harness: HarnessId::Mock,
        })
        .await
        .unwrap();

        assert_eq!(handle.engine_info().workspace_scope, WorkspaceScope::Local);
        let info: EngineInfo = handle
            .client()
            .call_as(methods::ENGINE_INFO, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(info, *handle.engine_info());

        let harnesses = handle
            .client()
            .call(methods::LIST_HARNESSES, serde_json::json!({}))
            .await
            .expect("local data RPC is immediately available");
        assert!(harnesses.as_array().is_some_and(|items| !items.is_empty()));
        assert!(
            !dir.path().join("orgs/dev-org/dev-user").exists(),
            "production boot must not create dev-user data"
        );
        assert!(dir.path().join("profiles/local").is_dir());
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn bootstrap_connects_when_daemon_is_listening() {
        let daemon_dir = tempfile::tempdir().unwrap();
        let core = EngineCore::assemble(
            daemon_dir.path(),
            Arc::new(default_registry()),
            HarnessId::Mock,
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ui_dir = tempfile::tempdir().unwrap();

        let token = space_rpc::ipc_auth::issue_token(ui_dir.path()).unwrap();
        tokio::spawn(space_rpc::serve_ws_listener(
            listener,
            core.rpc_service(),
            token,
        ));

        let handle = EngineHandle::bootstrap(EngineBootConfig {
            data_dir: ui_dir.path().to_path_buf(),
            ipc_port: port,
            default_harness: HarnessId::Mock,
        })
        .await
        .unwrap();
        assert_eq!(
            handle.mode(),
            EngineMode::Remote {
                url: format!("ws://127.0.0.1:{port}")
            }
        );
        let harnesses = handle
            .client()
            .call(methods::LIST_HARNESSES, serde_json::json!({}))
            .await
            .unwrap();
        assert!(harnesses.as_array().is_some_and(|h| !h.is_empty()));
        assert!(matches!(
            handle
                .client()
                .call(methods::STOP_ENGINE, serde_json::json!({}))
                .await,
            Err(RpcError::UnknownMethod(method)) if method == methods::STOP_ENGINE
        ));
    }

    fn chat(id: &str, created_min: i64, last_msg_min: Option<i64>) -> Chat {
        let base = DateTime::parse_from_rfc3339("2026-07-19T12:00:00Z")
            .unwrap()
            .to_utc();
        Chat {
            id: id.into(),
            device_id: "dev".into(),
            title: None,
            archived: false,
            cwd: None,
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: last_msg_min.map(|m| base + TimeDelta::minutes(m)),
            created_at: base + TimeDelta::minutes(created_min),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            parent_chat_id: None,
            space_id: None,
            last_seen_at: None,
            room_gen: None,
        }
    }

    fn space(id: &str, device_id: &str, path: &str, created_min: i64) -> Space {
        let base = DateTime::parse_from_rfc3339("2026-07-19T12:00:00Z")
            .unwrap()
            .to_utc();
        Space {
            id: id.into(),
            device_id: device_id.into(),
            path: path.into(),
            name: None,
            git_detected: false,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            created_at: base + TimeDelta::minutes(created_min),
        }
    }

    fn session(
        chat_id: &str,
        status: SessionStatus,
        updated_secs_ago: i64,
        now: DateTime<Utc>,
    ) -> Session {
        Session {
            last_completed_turn: None,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
            chat_id: chat_id.into(),
            device_id: "dev".into(),
            status,
            started_at: None,
            updated_at: now - TimeDelta::seconds(updated_secs_ago),
        }
    }

    fn user_entry(id: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.into(),
            role: space_doc::MessageRole::User,
            parts: Vec::new(),
            created_at: 0,
            device_id: "dev".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[gpui::test]
    fn opening_tail_is_visible_but_never_replaces_or_caches_complete_history(
        cx: &mut gpui::TestAppContext,
    ) {
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, cx| {
            let update = |id: &str| space_doc::TranscriptUpdate {
                frame: TranscriptFrame::reset(&[user_entry(id)]),
                context_usage: None,
                replay_baseline: None,
            };
            state.select_chat(Some("whale".into()), cx);
            state
                .receive_opening_transcript_update(update("tail"), true, cx)
                .unwrap();
            assert_eq!(state.transcript[0].id, "tail");
            assert!(
                !state.transcript_replayed,
                "scroll-anchor fallback must await full history"
            );
            state.select_chat(None, cx);
            assert!(
                state.transcript_cache.is_empty(),
                "a preview is not a complete cached copy"
            );
            state.select_chat(Some("whale".into()), cx);
            state
                .receive_opening_transcript_update(update("full"), false, cx)
                .unwrap();
            state
                .receive_opening_transcript_update(update("tail"), true, cx)
                .unwrap();
            assert_eq!(
                state.transcript[0].id, "full",
                "reconnect must preserve the full view"
            );
            state.select_chat(None, cx);
            state.select_chat(Some("whale".into()), cx);
            state
                .receive_opening_transcript_update(update("tail"), true, cx)
                .unwrap();
            assert_eq!(
                state.transcript[0].id, "full",
                "revisit must preserve the cache"
            );
        });
    }

    #[gpui::test]
    fn whale_transcript_revisit_is_synchronous_and_fresh_reset_wins(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, cx| {
            state.select_chat(Some("whale".into()), cx);
            let entries: Vec<_> = (0..2000)
                .map(|i| {
                    let mut entry = user_entry(&format!("message-{i}"));
                    entry.parts.push(space_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    });
                    entry
                })
                .collect();
            state.apply_transcript(entries);
            let allocation = state.transcript.as_ptr();
            for _ in 0..10 {
                state.select_chat(Some("other".into()), cx);
                assert!(
                    state.transcript.is_empty(),
                    "never show another chat's rows"
                );
                state.select_chat(Some("whale".into()), cx);
                assert_eq!(
                    state.transcript.len(),
                    2000,
                    "revisit must render before any RPC frame"
                );
                assert_eq!(
                    state.transcript.as_ptr(),
                    allocation,
                    "move whale payloads, don't copy them"
                );
                assert!(state.transcript_replayed);
                assert!(
                    state
                        .transcript_baseline("whale")
                        .unwrap()
                        .covers(&state.transcript[0])
                );
            }
            state
                .apply_transcript_frame(TranscriptFrame::reset(&[user_entry(
                    "new-authoritative-row",
                )]))
                .unwrap();
            assert_eq!(state.transcript.len(), 1);
            assert_eq!(state.transcript[0].id, "new-authoritative-row");
            state.select_chat(None, cx);
            state.select_chat(Some("whale".into()), cx);
            assert_eq!(state.transcript[0].id, "new-authoritative-row");

            state
                .apply_transcript_frame(TranscriptFrame::reset(&[]))
                .unwrap();
            assert!(state.transcript.is_empty());
        });
    }

    #[gpui::test]
    fn transcript_revisit_cache_is_bounded_and_account_scoped(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, cx| {
            for i in 0..20 {
                state.select_chat(Some(format!("chat-{i}")), cx);
                state.apply_transcript(vec![user_entry("row")]);
            }
            state.select_chat(None, cx);
            assert_eq!(state.transcript_cache.len(), TRANSCRIPT_CACHE_CAP);
            state.select_chat(Some("chat-0".into()), cx);
            assert!(state.transcript.is_empty(), "oldest entry was evicted");
            state.apply_chats(vec![chat("chat-19", 0, None)]);
            assert_eq!(
                state.transcript_cache.len(),
                1,
                "deleted chats leave no cached rows"
            );
            state.prepare_runtime_replacement(cx);
            state.select_chat(Some("chat-19".into()), cx);
            assert!(
                state.transcript.is_empty(),
                "account replacement must clear cached content"
            );
            assert!(state.transcript_cache.is_empty());
        });
    }

    #[gpui::test]
    fn transcript_cache_rejects_oversize_and_unloaded_entries(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, cx| {
            state.select_chat(Some("loading".into()), cx);
            state.select_chat(Some("oversize".into()), cx);
            assert!(state.transcript_cache.is_empty());
            let mut entry = user_entry("large");
            entry.parts.push(space_doc::MessagePart::Text {
                id: "text".into(),
                text: "x".repeat(TRANSCRIPT_CACHE_BYTES + 1),
            });
            state.apply_transcript(vec![entry]);
            state.select_chat(None, cx);
            assert!(
                state.transcript_cache.is_empty(),
                "byte budget applies even to one whale"
            );
        });
    }

    #[test]
    fn transcript_revision_tracks_replay_echoes_and_subagent_content() {
        let mut state = AppState::new();
        state.selected_chat = Some("c".into());
        let initial = state.transcript_revision;
        state.apply_transfers(Vec::new());
        assert_eq!(
            state.transcript_revision, initial,
            "unrelated notifications are inert"
        );

        state.push_echo("c", user_entry("m1"));
        let echo = state.transcript_revision;
        assert_ne!(echo, initial);
        state.push_echo("c", user_entry("m1"));
        state.remove_echo("c", "absent");
        assert_eq!(
            state.transcript_revision, echo,
            "unchanged echoes do not invalidate"
        );
        state.apply_transcript(vec![user_entry("m1")]);
        assert!(state.pending_echoes().is_empty());
        assert_ne!(
            state.transcript_revision, echo,
            "echo-to-replay handoff invalidates"
        );

        let before_reset = state.transcript_revision;
        state
            .apply_transcript_frame(TranscriptFrame::Reset { reset: Vec::new() })
            .unwrap();
        assert!(state.transcript_replayed);
        assert_ne!(
            state.transcript_revision, before_reset,
            "empty replay is authoritative"
        );

        let before_subagent = state.transcript_revision;
        state.set_subagent_snapshot("sub".into(), vec![user_entry("nested")]);
        assert_ne!(state.transcript_revision, before_subagent);
        let before_close = state.transcript_revision;
        state.unwatch_subagent_doc("sub");
        assert!(state.sub_transcript("sub").is_empty());
        assert_ne!(state.transcript_revision, before_close);
    }

    #[test]
    fn session_heartbeats_preserve_freshness_without_redrawing_unchanged_status() {
        let mut state = AppState::new();
        let now = Utc::now();
        let mut row = Session {
            last_completed_turn: None,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
            chat_id: "chat".into(),
            device_id: "host".into(),
            status: SessionStatus::Working,
            started_at: Some(now),
            updated_at: now,
        };
        assert!(state.apply_sessions_at(vec![row.clone()], now));
        row.updated_at = now + TimeDelta::seconds(30);
        assert!(!state.apply_sessions_at(vec![row.clone()], now + TimeDelta::seconds(30)));
        assert_eq!(state.sessions[0].updated_at, row.updated_at);
        assert_eq!(
            state.indicator_for("chat", now + TimeDelta::seconds(60)),
            Indicator::Working
        );
        assert!(state.apply_sessions_at(vec![row.clone()], now + TimeDelta::seconds(76)));
        row.updated_at = now + TimeDelta::seconds(80);
        assert!(state.apply_sessions_at(vec![row.clone()], now + TimeDelta::seconds(80)));
        row.status = SessionStatus::AwaitingInput;
        assert!(state.apply_sessions_at(vec![row.clone()], now + TimeDelta::seconds(80)));
        row.status = SessionStatus::Idle;
        row.started_at = None;
        assert!(state.apply_sessions_at(vec![row], now + TimeDelta::seconds(80)));
        assert!(state.apply_sessions_at(vec![], now + TimeDelta::seconds(80)));
    }

    #[test]
    fn transfer_percent_tracks_snapshots_by_upload_id() {
        let mut s = AppState::new();
        assert_eq!(s.transfer_percent("u1"), None);

        let frame = |id: &str, done, total| space_proto::TransferProgress {
            upload_id: id.into(),
            file_name: "a.png".into(),
            done,
            total,
        };
        s.apply_transfers(vec![frame("u1", 430, 1_000), frame("u2", 0, 400)]);
        assert_eq!(s.transfer_percent("u1"), Some(43));
        assert_eq!(s.transfer_percent("u2"), Some(0));
        assert_eq!(s.transfer_percent("other"), None);

        s.apply_transfers(vec![frame("u1", 1_000, 1_000), frame("u3", 12, 0)]);
        assert_eq!(s.transfer_percent("u1"), Some(99));

        assert_eq!(s.transfer_percent("u3"), None);

        assert_eq!(s.transfer_percent("u2"), None);

        s.apply_transfers(Vec::new());
        assert_eq!(s.transfer_percent("u1"), None);
    }

    #[test]
    fn upload_progress_percent_clamps_and_clears() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};
        let mut s = AppState::new();
        assert_eq!(s.upload_progress_percent(), None);

        let done = Arc::new(AtomicU64::new(0));
        s.begin_upload_progress(1_000, done.clone());
        assert_eq!(s.upload_progress_percent(), Some(0));
        done.store(430, Ordering::Relaxed);
        assert_eq!(s.upload_progress_percent(), Some(43));

        done.store(1_000, Ordering::Relaxed);
        assert_eq!(s.upload_progress_percent(), Some(99));

        done.store(1_002, Ordering::Relaxed);
        assert_eq!(s.upload_progress_percent(), Some(99));

        s.end_upload_progress();
        assert_eq!(s.upload_progress_percent(), None);

        s.begin_upload_progress(0, Arc::new(AtomicU64::new(0)));
        assert_eq!(s.upload_progress_percent(), None);
    }

    #[test]
    fn send_pending_overlays_working_until_the_grace_window() {
        let now = Utc::now();
        let s_chat = chat("c", 0, Some(10));
        let mut s = AppState::new();
        assert_eq!(s.display_status_for(&s_chat, now), ChatIndicator::Completed);
        assert_eq!(s.indicator_for("c", now), Indicator::None);
        s.begin_pending_send("c", "m1", now);
        assert_eq!(s.display_status_for(&s_chat, now), ChatIndicator::Working);
        assert_eq!(s.indicator_for("c", now), Indicator::Working);

        let later = now + TimeDelta::milliseconds(UNDELIVERED_GRACE_MS + 1);
        assert_eq!(
            s.display_status_for(&s_chat, later),
            ChatIndicator::Completed
        );
        assert_eq!(s.indicator_for("c", later), Indicator::None);
        assert!(s.send_undelivered("c", later));
    }

    fn turn(
        chat_id: &str,
        status: SessionStatus,
        started_at: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Session {
        Session {
            started_at,
            ..session(chat_id, status, 0, at)
        }
    }

    fn outcome(status: DoneStatus, finished_at: DateTime<Utc>) -> space_proto::NativeTurnOutcome {
        space_proto::NativeTurnOutcome {
            status,
            finished_at,
        }
    }

    fn ended(
        chat_id: &str,
        status: DoneStatus,
        completed: Option<&str>,
        at: DateTime<Utc>,
    ) -> Session {
        let settled = match status {
            DoneStatus::Errored => SessionStatus::Errored,
            _ => SessionStatus::Idle,
        };
        Session {
            last_completed_turn: completed.map(Into::into),
            last_turn_outcome: Some(outcome(status, at)),
            ..turn(chat_id, settled, None, at)
        }
    }

    fn chime(
        s: &AppState,
        prev: &Session,
        row: &Session,
        now: DateTime<Utc>,
    ) -> Option<crate::sound::Ping> {
        crate::sound::SessionNotificationState::new(row, now).ping_since(
            &crate::sound::SessionNotificationState::new(prev, prev.updated_at),
            s.send_pending(&row.chat_id, now),
        )
    }

    #[test]
    fn a_send_left_before_it_landed_is_adopted_by_the_turn_its_host_starts() {
        let sent = Utc::now();
        let t = |secs: i64| sent + TimeDelta::seconds(secs);
        let mut s = AppState::new();
        s.selected_chat = Some("new".into());
        s.begin_first_send("new", "m1", sent);
        s.selected_chat = None;
        let new = chat("new", 0, Some(1));

        let running = turn("new", SessionStatus::Working, Some(t(2)), t(2));
        assert!(s.apply_sessions_at(vec![running.clone()], t(2)));
        assert!(!s.send_pending("new", t(2)));
        assert_eq!(s.display_status_for(&new, t(2)), ChatIndicator::Working);

        let done = ended("new", DoneStatus::Completed, Some("t1"), t(40));
        s.apply_sessions_at(vec![done.clone()], t(40));
        assert_eq!(s.display_status_for(&new, t(40)), ChatIndicator::Completed);
        assert_eq!(
            chime(&s, &running, &done, t(40)),
            Some(crate::sound::Ping::Done)
        );
        assert!(!s.send_undelivered("new", t(121)));
    }

    #[test]
    fn a_send_whose_turn_asks_a_question_reads_as_input() {
        let sent = Utc::now();
        let at = sent + TimeDelta::seconds(3);
        let mut s = AppState::new();
        s.begin_first_send("q", "m1", sent);

        let asking = turn("q", SessionStatus::AwaitingInput, Some(at), at);
        s.apply_sessions_at(vec![asking], at);
        let q = chat("q", 0, None);
        assert_eq!(s.display_status_for(&q, at), ChatIndicator::AwaitingInput);
        let later = sent + TimeDelta::milliseconds(UNDELIVERED_GRACE_MS + 1);
        assert!(!s.send_undelivered("q", later));
    }

    #[test]
    fn only_a_fresh_turn_started_after_the_send_adopts_it() {
        let sent = Utc::now();
        let t = |secs: i64| sent + TimeDelta::seconds(secs);

        let previous = Session {
            last_completed_turn: Some("t0".into()),
            ..turn("a", SessionStatus::Working, Some(t(-600)), t(-60))
        };
        let mut s = AppState::new();
        s.apply_sessions_at(vec![previous.clone()], sent);
        s.begin_pending_send("a", "m1", sent);
        let pending_after = |s: &mut AppState, row: Session, now| {
            s.apply_sessions_at(vec![row], now);
            s.send_pending("a", now)
        };

        let heartbeat = Session {
            updated_at: t(5),
            ..previous.clone()
        };
        assert!(pending_after(&mut s, heartbeat, t(5)));

        let stale = Session {
            started_at: Some(t(6)),
            updated_at: t(6),
            ..previous.clone()
        };
        assert!(pending_after(&mut s, stale, t(60)));

        let unstamped = Session {
            started_at: None,
            updated_at: t(60),
            ..previous.clone()
        };
        assert!(pending_after(&mut s, unstamped, t(60)));

        let stopped = ended("a", DoneStatus::Interrupted, Some("t0"), t(61));
        assert!(pending_after(&mut s, stopped, t(61)));

        let other = turn("b", SessionStatus::Working, Some(t(62)), t(62));
        assert!(pending_after(&mut s, other, t(62)));

        let adopted = Session {
            started_at: Some(t(63)),
            updated_at: t(63),
            ..previous
        };
        assert!(!pending_after(&mut s, adopted, t(63)));
    }

    #[test]
    fn a_late_result_of_an_earlier_turn_never_adopts_a_send() {
        let sent = Utc::now();
        let t = |secs: i64| sent + TimeDelta::seconds(secs);

        let previous = Session {
            last_completed_turn: Some("t0".into()),
            ..turn("a", SessionStatus::Working, Some(t(-600)), t(-60))
        };
        let next = Session {
            last_completed_turn: Some("t1".into()),
            ..turn("a", SessionStatus::Working, Some(t(3)), t(3))
        };

        let idle = ended("a", DoneStatus::Completed, Some("t0"), t(-3600));
        let caught_up = ended("a", DoneStatus::Completed, Some("t1"), t(-5));
        for (before, row) in [
            (
                &previous,
                ended("a", DoneStatus::Completed, Some("t1"), t(2)),
            ),
            (&previous, next),
            (&idle, caught_up),
        ] {
            let mut s = AppState::new();
            s.apply_sessions_at(vec![before.clone()], sent);
            s.begin_pending_send("a", "m1", sent);
            s.apply_sessions_at(vec![row.clone()], t(3));
            assert!(s.send_pending("a", t(3)), "{row:?}");
            assert_eq!(chime(&s, before, &row, t(3)), None, "{row:?}");
        }
    }

    #[test]
    fn a_turn_that_ends_between_two_frames_adopts_a_send_it_could_only_be() {
        let sent = Utc::now();
        let at = sent + TimeDelta::seconds(2);
        let later = sent + TimeDelta::milliseconds(UNDELIVERED_GRACE_MS + 1);

        let new = chat("new", 0, Some(1));
        for (status, completed, shown) in [
            (DoneStatus::Completed, Some("t1"), ChatIndicator::Completed),
            (DoneStatus::Errored, None, ChatIndicator::Errored),
        ] {
            let mut s = AppState::new();
            s.begin_first_send("new", "m1", sent);
            s.apply_sessions_at(vec![ended("new", status, completed, at)], at);
            assert!(!s.send_pending("new", at), "{status:?}");
            assert_eq!(s.display_status_for(&new, at), shown);
            assert!(!s.send_undelivered("new", later), "{status:?}");
        }

        let hour_ago = sent - TimeDelta::hours(1);
        let finished = ended("a", DoneStatus::Completed, Some("t0"), hour_ago);
        let failed = ended("a", DoneStatus::Errored, Some("t0"), hour_ago);
        let second_on = sent + TimeDelta::seconds(1);
        let ahead = ended("a", DoneStatus::Completed, Some("t0"), second_on);
        for before in [finished, failed, ahead] {
            let mut s = AppState::new();
            s.apply_sessions_at(vec![before.clone()], sent);
            s.begin_pending_send("a", "m1", sent);

            let empty = Session {
                last_completed_turn: None,
                last_turn_outcome: None,
                ..before.clone()
            };
            let stopped = ended("a", DoneStatus::Interrupted, Some("t0"), at);
            for row in [before.clone(), empty, stopped] {
                s.apply_sessions_at(vec![row.clone()], at);
                assert!(s.send_pending("a", at), "{row:?}");
            }
            s.apply_sessions_at(vec![ended("a", DoneStatus::Completed, Some("t1"), at)], at);
            assert!(!s.send_pending("a", at), "{before:?}");
        }
    }

    #[test]
    fn a_restarted_host_adopts_with_no_completion_but_not_on_its_recovery() {
        let sent = Utc::now();
        let t = |secs: i64| sent + TimeDelta::seconds(secs);
        let first = turn("a", SessionStatus::Working, Some(t(5)), t(5));
        for before in [
            ended("a", DoneStatus::Completed, Some("t0"), t(-3600)),
            ended("a", DoneStatus::Interrupted, Some("t0"), t(-3600)),
        ] {
            let mut s = AppState::new();
            s.apply_sessions_at(vec![before.clone()], sent);
            s.begin_pending_send("a", "m1", sent);

            s.apply_sessions_at(vec![ended("a", DoneStatus::Interrupted, None, t(4))], t(4));
            assert!(s.send_pending("a", t(4)), "{before:?}");
            s.apply_sessions_at(vec![first.clone()], t(5));
            assert!(!s.send_pending("a", t(5)), "{before:?}");
        }

        let previous = Session {
            last_completed_turn: Some("t0".into()),
            ..turn("a", SessionStatus::Working, Some(t(-600)), t(-60))
        };
        let mut s = AppState::new();
        s.apply_sessions_at(vec![previous], sent);
        s.begin_pending_send("a", "m1", sent);
        s.apply_sessions_at(vec![first], t(5));
        assert!(s.send_pending("a", t(5)));
    }

    #[test]
    fn the_open_chat_keeps_its_exact_ack_and_leaving_hands_it_to_the_row() {
        let sent = Utc::now();
        let t = |secs: i64| sent + TimeDelta::seconds(secs);
        let mut s = AppState::new();
        s.selected_chat = Some("a".into());
        s.begin_first_send("a", "m1", sent);

        let asking = turn("a", SessionStatus::AwaitingInput, Some(t(2)), t(2));
        s.apply_sessions_at(vec![asking.clone()], t(2));
        assert!(s.send_pending("a", t(2)));

        s.selected_chat = Some("b".into());
        let heartbeat = Session {
            updated_at: t(12),
            ..asking
        };
        assert!(s.apply_sessions_at(vec![heartbeat], t(12)));
        assert!(!s.send_pending("a", t(12)));
    }

    #[gpui::test]
    fn leaving_a_chat_hands_its_send_to_the_row_it_already_has(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        state.update(cx, |s, cx| {
            let sent = Utc::now() - TimeDelta::seconds(10);
            let at = sent + TimeDelta::seconds(5);
            s.select_chat(Some("a".into()), cx);
            s.begin_first_send("a", "m1", sent);
            s.apply_sessions_at(vec![ended("a", DoneStatus::Completed, Some("t1"), at)], at);
            assert!(s.send_pending("a", at));
            s.select_chat(Some("b".into()), cx);
            assert!(!s.send_pending("a", Utc::now()));
        });
    }

    #[test]
    fn a_known_chat_whose_row_arrives_after_the_send_proves_nothing() {
        let sent = Utc::now();
        let at = sent + TimeDelta::seconds(2);
        let mut s = AppState::new();
        s.begin_pending_send("a", "m1", sent);
        let old = ended("a", DoneStatus::Completed, Some("t0"), at);
        s.apply_sessions_at(vec![old], at);
        assert!(s.send_pending("a", at));
    }

    #[test]
    fn a_send_no_host_takes_still_fails_past_the_grace() {
        let sent = Utc::now();
        let later = sent + TimeDelta::milliseconds(UNDELIVERED_GRACE_MS + 1);
        let mut s = AppState::new();
        s.begin_first_send("a", "m1", sent);
        let other = turn("b", SessionStatus::Working, Some(later), later);
        s.apply_sessions_at(vec![other], later);
        assert!(s.send_undelivered("a", later));
    }

    #[test]
    fn send_pending_acked_when_the_host_writes_the_message_back() {
        let now = Utc::now();
        let mut s = AppState::new();
        s.selected_chat = Some("c".into());
        s.begin_pending_send("c", "m1", now);

        s.apply_transcript(vec![user_entry("other")]);
        assert!(s.send_pending("c", now));

        s.apply_transcript(vec![user_entry("other"), user_entry("m1")]);
        assert!(!s.send_pending("c", now));
    }

    #[test]
    fn send_failure_cleanup_only_ends_its_own_overlay() {
        let now = Utc::now();
        let mut s = AppState::new();
        s.begin_pending_send("c", "m1", now);
        s.begin_pending_send("c", "m2", now);
        s.end_pending_send("c", "m1");
        assert!(s.send_pending("c", now), "m2's overlay must survive");
        s.end_pending_send("c", "m2");
        assert!(!s.send_pending("c", now));
    }

    #[test]
    fn chats_sort_by_last_message_desc_with_created_fallback() {
        let mut chats = vec![
            chat("a", 0, Some(10)),
            chat("b", 5, None),
            chat("c", 1, Some(30)),
            chat("d", 40, None),
        ];
        sort_chats(&mut chats);
        let order: Vec<&str> = chats.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, ["d", "c", "a", "b"]);
    }

    #[test]
    fn chat_sort_ties_are_deterministic() {
        let mut chats = vec![chat("z", 0, Some(10)), chat("a", 0, Some(10))];
        sort_chats(&mut chats);
        assert_eq!(chats[0].id, "a");
    }

    #[test]
    fn working_indicator_staleness() {
        let now = Utc::now();

        let fresh = session("c", SessionStatus::Working, 10, now);
        assert_eq!(effective_indicator(Some(&fresh), now), Indicator::Working);

        let stale = session("c", SessionStatus::Working, 46, now);
        assert_eq!(effective_indicator(Some(&stale), now), Indicator::None);

        let edge = session("c", SessionStatus::Working, 45, now);
        assert_eq!(effective_indicator(Some(&edge), now), Indicator::Working);

        let skewed = session("c", SessionStatus::Working, -30, now);
        assert_eq!(effective_indicator(Some(&skewed), now), Indicator::Working);
    }

    #[test]
    fn indicator_kinds() {
        let now = Utc::now();
        assert_eq!(effective_indicator(None, now), Indicator::None);
        let idle = session("c", SessionStatus::Idle, 0, now);
        assert_eq!(effective_indicator(Some(&idle), now), Indicator::None);

        let errored = session("c", SessionStatus::Errored, 600, now);
        assert_eq!(effective_indicator(Some(&errored), now), Indicator::Errored);
        let awaiting = session("c", SessionStatus::AwaitingInput, 5, now);
        assert_eq!(
            effective_indicator(Some(&awaiting), now),
            Indicator::AwaitingInput
        );
        let awaiting_stale = session("c", SessionStatus::AwaitingInput, 300, now);
        assert_eq!(
            effective_indicator(Some(&awaiting_stale), now),
            Indicator::None
        );
    }

    #[test]
    fn display_status_derivation() {
        let now = Utc::now();
        let mut c = chat("c", 0, Some(10));

        let working = session("c", SessionStatus::Working, 5, now);
        assert_eq!(
            display_status(&c, Some(&working), now),
            ChatIndicator::Working
        );
        let awaiting = session("c", SessionStatus::AwaitingInput, 5, now);
        assert_eq!(
            display_status(&c, Some(&awaiting), now),
            ChatIndicator::AwaitingInput
        );

        assert_eq!(display_status(&c, None, now), ChatIndicator::Completed);

        let idle = session("c", SessionStatus::Idle, 5, now);
        assert_eq!(
            display_status(&c, Some(&idle), now),
            ChatIndicator::Completed
        );

        let stale = session("c", SessionStatus::Working, 300, now);
        assert_eq!(display_status(&c, Some(&stale), now), ChatIndicator::Idle);

        c.last_seen_at = c.last_message_at.map(|t| t + TimeDelta::minutes(1));
        assert_eq!(display_status(&c, Some(&idle), now), ChatIndicator::Idle);

        let errored = session("c", SessionStatus::Errored, 600, now);
        assert_eq!(display_status(&c, Some(&errored), now), ChatIndicator::Idle);
        c.last_seen_at = None;
        assert_eq!(
            display_status(&c, Some(&errored), now),
            ChatIndicator::Errored
        );

        let fresh = chat("f", 0, None);
        assert_eq!(display_status(&fresh, None, now), ChatIndicator::Idle);
    }

    #[gpui::test]
    fn terminal_result_is_seen_without_an_assistant_message(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, cx| {
            let now = Utc::now() - TimeDelta::seconds(1);
            state.chats = vec![chat("c", 0, None)];
            let mut row = session("c", SessionStatus::Idle, 0, now);
            row.terminal_activity = Some(space_proto::TerminalActivity {
                terminal_id: "pty".into(),
                updated_at: now,
                report: space_proto::ProgramStatus {
                    id: String::new(),
                    state: space_proto::ProgramState::Done,
                    app: None,
                    kind: None,
                    progress: None,
                    title: None,
                    message: None,
                },
            });
            state.apply_sessions(vec![row]);
            assert!(
                !state.chats[0].unseen(),
                "there is no new assistant message"
            );
            assert_eq!(
                state.display_status_for(&state.chats[0], now),
                ChatIndicator::Completed
            );
            state.mark_chat_seen("c", cx);
            assert_eq!(
                state.display_status_for(&state.chats[0], Utc::now()),
                ChatIndicator::Idle
            );
        });
    }

    #[test]
    fn active_list_sorts_by_recency_only_status_never_moves_rows() {
        let a = chat("a", 0, Some(10));
        let b = chat("b", 0, Some(20));
        let c = chat("c", 0, Some(5));
        let d = chat("d", 0, Some(1));
        let mut rows = vec![
            (ChatIndicator::Completed, &a),
            (ChatIndicator::Completed, &b),
            (ChatIndicator::AwaitingInput, &c),
            (ChatIndicator::Working, &d),
        ];
        sort_active(&mut rows);
        let order: Vec<&str> = rows.iter().map(|(_, c)| c.id.as_str()).collect();
        assert_eq!(order, ["b", "a", "c", "d"], "recency desc, status ignored");

        let mut seen = vec![
            (ChatIndicator::Idle, &a),
            (ChatIndicator::Completed, &b),
            (ChatIndicator::AwaitingInput, &c),
            (ChatIndicator::Working, &d),
        ];
        sort_active(&mut seen);
        let order_after: Vec<&str> = seen.iter().map(|(_, c)| c.id.as_str()).collect();
        assert_eq!(order, order_after);
    }

    #[test]
    fn tabs_order_by_creation_not_activity() {
        let a = chat("a", 5, Some(100));
        let b = chat("b", 1, Some(2));
        let mut tabs = vec![&a, &b];
        sort_tabs(&mut tabs);
        let order: Vec<&str> = tabs.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, ["b", "a"]);
    }

    #[test]
    fn apply_spaces_sorts_and_heals_selection() {
        let mut state = AppState::new();
        state.apply_spaces(vec![
            space("s2", "dev", "/b", 2),
            space("s1", "dev", "/a", 1),
        ]);
        let ids: Vec<&str> = state.spaces.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["s1", "s2"]);

        assert_eq!(state.selected_space.as_deref(), Some("s1"));
        state.selected_space = Some("s2".into());

        state.apply_spaces(vec![space("s1", "dev", "/a", 1)]);
        assert_eq!(state.selected_space.as_deref(), Some("s1"));

        state.apply_spaces(vec![]);
        assert_eq!(state.selected_space, None);
    }

    #[test]
    fn file_link_roots_order_chat_parent_then_projects() {
        use crate::workspace_links::FileLinkRoot;
        let mut state = AppState::new();
        state.local_device_id = Some("dev".into());
        let mut parent = chat("parent", 0, None);
        parent.cwd = Some("/repo".into());
        let mut fork = chat("fork", 1, None);
        fork.cwd = Some("/fork/fork".into());
        fork.parent_chat_id = Some("parent".into());

        let mut remote = chat("remote", 2, None);
        remote.device_id = "other".into();
        remote.cwd = Some("/far/worktree".into());
        remote.parent_chat_id = Some("fork".into());
        state.apply_chats(vec![parent, fork, remote]);
        state.apply_spaces(vec![
            space("local", "dev", "/projects/space", 0),
            space("remote", "other", "/remote/only", 1),
        ]);
        let root = |chat: Option<&str>, root: &str, local: bool| FileLinkRoot {
            chat: chat.map(str::to_owned),
            root: root.into(),
            local,
        };

        let roots = state.file_link_roots("fork");
        assert_eq!(
            roots,
            vec![
                root(Some("fork"), "/fork/fork", true),
                root(Some("parent"), "/repo", true),
                root(None, "/projects/space", true),
            ],
            "own checkout, parent, then this device's projects"
        );
        assert!(state.chat_is_local("fork"));
        assert!(!state.chat_is_local("remote"));

        assert_eq!(
            state.file_link_roots("remote"),
            vec![
                root(Some("remote"), "/far/worktree", false),
                root(None, "/remote/only", false),
            ]
        );

        let root_refs: Vec<&str> = roots.iter().map(|root| root.root.as_str()).collect();
        assert!(matches!(
            crate::workspace_links::first_root_owning("/elsewhere/x.md", root_refs.clone()),
            Some(crate::workspace_links::FileLinkResolution::Outside(link))
                if link.path == "/elsewhere/x.md" && link.outside
        ));

        assert_eq!(
            match crate::workspace_links::first_root_owning("/repo/src/lib.rs", root_refs) {
                Some(crate::workspace_links::FileLinkResolution::Owned { root, link }) =>
                    Some((roots[root].chat.clone(), link.path)),
                _ => None,
            },
            Some((Some("parent".into()), "src/lib.rs".into()))
        );
    }

    #[test]
    fn projectless_preference_survives_restart_and_space_refreshes() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = crate::settings::composer::ComposerDefaults {
            project: Some("old-project".into()),
            no_project: true,
            ..Default::default()
        };
        defaults.save(dir.path()).unwrap();
        let mut state = AppState::new();
        state.restore_composer_target(&crate::settings::composer::ComposerDefaults::load(
            dir.path(),
        ));
        for spaces in [
            vec![],
            vec![space("s1", "remote", "/a", 1)],
            vec![],
            vec![space("s2", "other", "/b", 2)],
        ] {
            state.apply_spaces(spaces);
            assert!(state.no_project);
            assert!(state.selected_space.is_none());
            assert!(state.selected_space_row().is_none());
        }
    }

    #[test]
    fn chats_in_space_filters_and_orders() {
        let mut state = AppState::new();
        state.apply_spaces(vec![space("s1", "dev", "/a", 1)]);
        let mut in_space_new = chat("new", 5, None);
        in_space_new.space_id = Some("s1".into());
        let mut in_space_old = chat("old", 1, Some(50));
        in_space_old.space_id = Some("s1".into());
        let mut other = chat("other", 2, None);
        other.space_id = Some("s2".into());
        let mut archived = chat("gone", 0, None);
        archived.space_id = Some("s1".into());
        archived.archived = true;
        let dangling = chat("dangling", 3, None);
        state.apply_chats(vec![in_space_new, in_space_old, other, archived, dangling]);
        let ids: Vec<&str> = state
            .chats_in_space("s1")
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ids, ["old", "new"]);

        let now = Utc::now();
        let overview: Vec<&str> = state
            .overview_chats(now)
            .iter()
            .map(|(_, c)| c.id.as_str())
            .collect();
        assert_eq!(overview, ["old", "new", "dangling"]);
    }

    #[test]
    fn project_filter_and_projects_span_a_repository() {
        let mut state = AppState::new();
        state.local_device_id = Some("laptop".into());
        let mut remote = space("remote", "metal", "/w/anara", 1);
        remote.repository_id = Some("commit:abc".into());
        let mut local = space("local", "laptop", "/h/anara", 2);
        local.repository_id = Some("commit:abc".into());
        let other = space("other", "laptop", "/h/notes", 3);
        state.apply_spaces(vec![remote, local, other]);
        let in_space = |id: &str, space: &str| {
            let mut chat = chat(id, 0, None);
            chat.space_id = Some(space.into());
            chat
        };
        state.apply_chats(vec![
            in_space("on-remote", "remote"),
            in_space("on-local", "local"),
            in_space("on-other", "other"),
        ]);

        let projects: Vec<Vec<&str>> = state
            .projects()
            .iter()
            .map(|members| members.iter().map(|s| s.id.as_str()).collect())
            .collect();
        assert_eq!(projects, vec![vec!["local", "remote"], vec!["other"]]);

        for filter in ["remote", "local"] {
            let mut ids: Vec<&str> = state
                .sidebar_chats(Utc::now(), Some(filter))
                .iter()
                .map(|(_, c)| c.id.as_str())
                .collect();
            ids.sort();
            assert_eq!(ids, ["on-local", "on-remote"], "filter {filter}");
        }
        let other_only: Vec<&str> = state
            .sidebar_chats(Utc::now(), Some("other"))
            .iter()
            .map(|(_, c)| c.id.as_str())
            .collect();
        assert_eq!(other_only, ["on-other"]);
    }

    #[test]
    fn apply_chats_drops_vanished_selection() {
        let mut state = AppState::new();
        state.apply_chats(vec![chat("a", 0, None), chat("b", 1, None)]);
        state.selected_chat = Some("a".into());
        state.transcript = vec![];
        state.apply_chats(vec![chat("b", 1, None)]);
        assert_eq!(state.selected_chat, None);

        state.selected_chat = Some("b".into());
        state.apply_chats(vec![chat("b", 1, None), chat("c", 2, None)]);
        assert_eq!(state.selected_chat.as_deref(), Some("b"));
    }

    fn clock_epoch() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-07-19T12:00:00Z")
            .unwrap()
            .to_utc()
    }

    fn clock_state(
        cx: &mut gpui::TestAppContext,
        setup: impl FnOnce(&mut AppState),
    ) -> (
        Entity<AppState>,
        std::rc::Rc<std::cell::Cell<usize>>,
        gpui::Subscription,
    ) {
        let state = cx.new(|cx| {
            let mut state = AppState::new();
            setup(&mut state);
            state.watch_clock_transitions(cx);
            state
        });
        let notifies = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = notifies.clone();
        let subscription =
            cx.update(|cx| cx.observe(&state, move |_, _| counter.set(counter.get() + 1)));
        (state, notifies, subscription)
    }

    fn advance_to(
        cx: &mut gpui::TestAppContext,
        clock: &TestClock,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) {
        clock.set(to);
        cx.executor().advance_clock((to - from).to_std().unwrap());
    }

    fn assert_state_notifies_at(
        cx: &mut gpui::TestAppContext,
        now: DateTime<Utc>,
        deadline: DateTime<Utc>,
        setup: impl FnOnce(&mut AppState),
    ) {
        let clock = TestClock::start(now);
        let (_state, notifies, _subscription) = clock_state(cx, setup);
        let before = deadline - TimeDelta::milliseconds(1);
        advance_to(cx, &clock, now, before);
        assert_eq!(notifies.get(), 0, "no notify before the deadline");
        advance_to(cx, &clock, before, deadline);
        assert_eq!(notifies.get(), 1, "one notify at the deadline");

        advance_to(cx, &clock, deadline, deadline + TimeDelta::minutes(1));
        assert_eq!(notifies.get(), 1);
    }

    #[gpui::test]
    fn stale_session_notifies_state_at_its_cutoff(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let row = session("row", SessionStatus::Working, 10, now);
        let cutoff = row.updated_at + TimeDelta::milliseconds(SESSION_STALE_MS + 1);
        let mut probe = AppState::new();
        probe.sessions = vec![row.clone()];
        assert_eq!(
            probe.indicator_for("row", cutoff - TimeDelta::milliseconds(1)),
            Indicator::Working
        );
        assert_eq!(probe.indicator_for("row", cutoff), Indicator::None);
        assert_state_notifies_at(cx, now, cutoff, |state| state.sessions = vec![row]);
    }

    #[gpui::test]
    fn pending_send_notifies_state_when_its_grace_expires(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let started = now - TimeDelta::seconds(100);
        let expiry = started + TimeDelta::milliseconds(UNDELIVERED_GRACE_MS + 1);
        let mut probe = AppState::new();
        probe.begin_pending_send("chat", "message", started);
        assert!(!probe.send_undelivered("chat", expiry - TimeDelta::milliseconds(1)));
        assert!(probe.send_undelivered("chat", expiry));
        assert_state_notifies_at(cx, now, expiry, |state| {
            state.begin_pending_send("chat", "message", started)
        });
    }

    #[gpui::test]
    fn settled_state_arms_no_clock(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let clock = TestClock::start(now);
        let (state, notifies, _subscription) = clock_state(cx, |state| {
            state.sessions = vec![
                session("failed", SessionStatus::Errored, 0, now),
                session("idle", SessionStatus::Idle, 0, now),
            ];
        });
        assert!(state.read_with(cx, |state, _| state.clock.task.is_none()));
        advance_to(cx, &clock, now, now + TimeDelta::hours(1));
        assert_eq!(notifies.get(), 0);
    }

    #[gpui::test]
    fn silent_heartbeat_defers_the_stale_notify(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let clock = TestClock::start(now);
        let row = session("row", SessionStatus::Working, 10, now);
        let first_cutoff = row.updated_at + TimeDelta::milliseconds(SESSION_STALE_MS + 1);
        let (state, notifies, _subscription) = clock_state(cx, |state| {
            state.apply_sessions_at(vec![row], now);
        });

        let heartbeat = now + TimeDelta::seconds(20);
        advance_to(cx, &clock, now, heartbeat);
        state.update(cx, |state, _| {
            let changed = state.apply_sessions_at(
                vec![session("row", SessionStatus::Working, 0, heartbeat)],
                heartbeat,
            );
            assert!(!changed);
        });
        advance_to(cx, &clock, heartbeat, first_cutoff);
        assert_eq!(notifies.get(), 0, "an obsolete deadline re-arms silently");
        let cutoff = heartbeat + TimeDelta::milliseconds(SESSION_STALE_MS + 1);
        advance_to(
            cx,
            &clock,
            first_cutoff,
            cutoff - TimeDelta::milliseconds(1),
        );
        assert_eq!(notifies.get(), 0);
        advance_to(cx, &clock, cutoff - TimeDelta::milliseconds(1), cutoff);
        assert_eq!(notifies.get(), 1);
    }

    #[gpui::test]
    fn revival_after_a_clock_transition_notifies_and_rearms(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let clock = TestClock::start(now);
        let row = session("row", SessionStatus::Working, 0, now);
        let stale_at = now + TimeDelta::milliseconds(SESSION_STALE_MS + 1);
        let (state, notifies, _subscription) = clock_state(cx, |state| {
            state.apply_sessions_at(vec![row], now);
        });
        advance_to(cx, &clock, now, stale_at);
        assert_eq!(notifies.get(), 1, "went stale by clock alone");

        let revived = stale_at + TimeDelta::seconds(1);
        advance_to(cx, &clock, stale_at, revived);
        state.update(cx, |state, cx| {
            let changed = state.apply_sessions_at(
                vec![session("row", SessionStatus::Working, 0, revived)],
                revived,
            );
            assert!(changed, "revival is a change");
            cx.notify();
        });
        assert_eq!(notifies.get(), 2);
        let next_cutoff = revived + TimeDelta::milliseconds(SESSION_STALE_MS + 1);
        advance_to(cx, &clock, revived, next_cutoff);
        assert_eq!(notifies.get(), 3, "the revived lease's cutoff fires");
    }

    #[test]
    fn identical_chats_frames_report_no_change() {
        let mut state = AppState::new();

        assert!(!state.apply_chats(vec![]));
        assert!(state.apply_chats(vec![chat("b", 1, None), chat("a", 0, None)]));
        let revision = state.link_roots_revision;

        assert!(!state.apply_chats(vec![chat("a", 0, None), chat("b", 1, None)]));
        assert_eq!(state.link_roots_revision, revision);
        let mut renamed = chat("a", 0, None);
        renamed.title = Some("Renamed".into());
        assert!(state.apply_chats(vec![renamed.clone(), chat("b", 1, None)]));
        assert_ne!(state.link_roots_revision, revision);

        state.selected_chat = Some("gone".into());
        assert!(state.apply_chats(vec![renamed, chat("b", 1, None)]));
        assert_eq!(state.selected_chat, None);
    }

    #[test]
    fn identical_spaces_frames_report_no_change() {
        let mut state = AppState::new();
        assert!(!state.apply_spaces(vec![]));
        let frame = vec![space("s2", "dev", "/b", 2), space("s1", "dev", "/a", 1)];
        assert!(state.apply_spaces(frame.clone()));
        assert_eq!(state.selected_space.as_deref(), Some("s1"));
        assert!(!state.apply_spaces(frame.clone()));

        state.selected_space = Some("gone".into());
        assert!(state.apply_spaces(frame));
        assert_eq!(state.selected_space.as_deref(), Some("s1"));
    }

    #[test]
    fn identical_connectivity_frames_report_no_change() {
        use space_proto::{Connectivity, ConnectivityState};
        let mut state = AppState::new();

        assert!(state.apply_connectivity(Connectivity::default()));
        assert!(state.connectivity_observed);
        assert!(!state.apply_connectivity(Connectivity::default()));
        let reconnecting = Connectivity {
            state: ConnectivityState::Reconnecting,
            retry_at_ms: 5_000,
            ..Default::default()
        };
        assert!(state.apply_connectivity(reconnecting.clone()));
        assert!(!state.apply_connectivity(reconnecting.clone()));
        assert!(state.apply_connectivity(Connectivity {
            retry_at_ms: 9_000,
            ..reconnecting
        }));

        state.connectivity_observed = false;
        assert!(state.apply_connectivity(state.connectivity.clone()));
    }

    #[test]
    fn identical_transfer_auth_and_harness_frames_report_no_change() {
        use space_proto::{HarnessUpdatePhase, HarnessUpdateStatus, TransferProgress};
        let mut state = AppState::new();
        assert!(!state.apply_transfers(vec![]));
        let progress = |done| TransferProgress {
            upload_id: "u1".into(),
            file_name: "a.png".into(),
            done,
            total: 100,
        };
        assert!(state.apply_transfers(vec![progress(10)]));
        assert!(!state.apply_transfers(vec![progress(10)]));
        assert!(state.apply_transfers(vec![progress(20)]));
        assert_eq!(state.transfer_percent("u1"), Some(20));
        assert!(state.apply_transfers(vec![]));

        let status = |phase| HarnessUpdateStatus {
            harness: HarnessId::Codex,
            installed_version: Some("1.0".into()),
            latest_version: Some("2.0".into()),
            channel: None,
            source: Default::default(),
            policy: Default::default(),
            phase,
            progress: None,
            checked_at: None,
            error: None,
            can_apply: true,
            manual_command: None,
            compatibility: None,
            held_back: None,
        };
        assert!(!state.apply_harness_updates(vec![]));
        assert!(state.apply_harness_updates(vec![status(HarnessUpdatePhase::Available)]));
        assert!(!state.apply_harness_updates(vec![status(HarnessUpdatePhase::Available)]));
        assert!(state.apply_harness_updates(vec![status(HarnessUpdatePhase::Current)]));
    }

    #[test]
    fn apply_chat_config_stamps_the_row() {
        let mut state = AppState::new();
        state.apply_chats(vec![chat("a", 0, None), chat("b", 1, None)]);
        let config = space_proto::ChatConfig {
            harness: HarnessId::ClaudeCode,
            model: Some("claude-fable-5".into()),
            reasoning: Some(space_proto::ReasoningLevel::XHigh),
            model_options: serde_json::Map::new(),
            sandbox: space_proto::SandboxLevel::WorkspaceWrite,
            access: Default::default(),
            plan: false,
        };
        state.apply_chat_config("a", config.clone());
        assert_eq!(
            state.chats.iter().find(|c| c.id == "a").unwrap().config,
            Some(config)
        );
        assert!(
            state
                .chats
                .iter()
                .find(|c| c.id == "b")
                .unwrap()
                .config
                .is_none()
        );

        state.apply_chat_config(
            "missing",
            space_proto::ChatConfig {
                harness: HarnessId::ClaudeCode,
                model: None,
                reasoning: None,
                model_options: serde_json::Map::new(),
                sandbox: space_proto::SandboxLevel::WorkspaceWrite,
                access: Default::default(),
                plan: false,
            },
        );
    }

    #[test]
    fn visible_chats_filters_archived() {
        let mut state = AppState::new();
        let mut archived = chat("a", 0, Some(99));
        archived.archived = true;
        state.apply_chats(vec![archived, chat("b", 1, None)]);
        let visible: Vec<&str> = state.visible_chats().map(|c| c.id.as_str()).collect();
        assert_eq!(visible, ["b"]);
    }

    #[test]
    fn visible_chats_hide_spawned_children() {
        let now = Utc::now();
        let mut state = AppState::new();
        let mut child = chat("child", 0, Some(1));
        child.parent_chat_id = Some("parent".into());
        state.apply_chats(vec![child, chat("parent", 1, Some(2))]);
        let visible: Vec<&str> = state.visible_chats().map(|c| c.id.as_str()).collect();
        assert_eq!(visible, ["parent"]);

        let rows: Vec<&str> = state
            .sidebar_chats(now, None)
            .into_iter()
            .map(|(_, c)| c.id.as_str())
            .collect();
        assert_eq!(rows, ["parent"]);

        assert!(state.chats.iter().any(|c| c.id == "child"));
    }

    #[test]
    fn side_chats_remain_addressable_but_do_not_appear_in_sidebar() {
        let mut state = AppState::new();
        let main = chat("main", 0, None);
        let mut side = chat("side", 1, Some(2));
        side.parent_chat_id = Some(main.id.clone());
        state.apply_chats(vec![main, side]);
        assert_eq!(
            state
                .visible_chats()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["main"]
        );
        state.selected_chat = Some("side".into());
        assert_eq!(
            state.selected_chat_row().unwrap().parent_chat_id.as_deref(),
            Some("main")
        );
    }

    #[test]
    fn remote_fork_waits_for_registry_then_observes_deletion() {
        let mut state = AppState::new();
        let mut side = chat("side", 1, None);
        side.parent_chat_id = Some("main".into());
        state.selected_chat = Some(side.id.clone());
        state.pending_side_chat = Some(side.clone());
        state.apply_chats(vec![]);
        assert_eq!(state.selected_chat.as_deref(), Some("side"));
        state.apply_chats(vec![side]);
        assert!(state.pending_side_chat.is_none());
        state.apply_chats(vec![]);
        assert_eq!(state.selected_chat, None);
    }

    #[test]
    fn jump_slots_count_the_rows_the_sidebar_draws() {
        let now = Utc::now();
        let mut state = AppState::new();
        let mut in_space = chat("a", 0, Some(3));
        in_space.space_id = Some("s1".into());
        let mut other_space = chat("b", 1, Some(2));
        other_space.space_id = Some("s2".into());
        let mut archived = chat("gone", 2, Some(1));
        archived.space_id = Some("s1".into());
        archived.archived = true;
        state.apply_spaces(vec![
            space("s1", "d1", "/tmp/s1", 0),
            space("s2", "d1", "/tmp/s2", 1),
        ]);
        state.apply_chats(vec![in_space, other_space, archived]);

        let order: Vec<&str> = state
            .sidebar_chats(now, None)
            .iter()
            .map(|(_, c)| c.id.as_str())
            .collect();
        assert_eq!(order.len(), 2);
        assert!(!order.contains(&"gone"));

        let filtered: Vec<&str> = state
            .sidebar_chats(now, Some("s2"))
            .iter()
            .map(|(_, c)| c.id.as_str())
            .collect();
        assert_eq!(filtered, ["b"]);
    }

    #[test]
    fn archive_shortcut_only_targets_an_open_active_chat() {
        let mut state = AppState::new();
        let mut archived = chat("a", 0, None);
        archived.archived = true;
        state.apply_chats(vec![archived, chat("b", 1, None)]);

        assert_eq!(state.archivable_selected_chat(), None);

        state.selected_chat = Some("b".into());
        assert_eq!(state.archivable_selected_chat(), Some("b"));

        state.selected_chat = Some("a".into());
        assert_eq!(state.archivable_selected_chat(), None);
    }

    #[test]
    fn a_send_held_in_the_queue_drops_its_echo_and_pending_overlay() {
        let mut state = AppState::new();
        state.selected_chat = Some("c1".into());
        let echo = |id: &str| SessionMessageEntry {
            id: id.into(),
            role: space_doc::MessageRole::User,
            parts: vec![],
            created_at: 0,
            device_id: "local".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        };
        let row = |id: &str| space_doc::QueuedMessage {
            id: id.into(),
            text: "held".into(),
            attachments: vec![],
            hold_for_turn_end: false,
            issued_by: "local".into(),
            issued_at: 0,
            edited_at: None,
            delivery_gate: None,
        };
        state.push_echo("c1", echo("held"));
        state.push_echo("c1", echo("sent"));
        state.begin_pending_send("c1", "held", Utc::now());
        state.apply_queue(vec![row("held")]);
        let ids: Vec<_> = state
            .pending_echoes()
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(ids, vec!["sent"]);
        assert!(!state.pending_sends.contains_key("c1"));
        assert_eq!(state.queue.len(), 1);
    }

    #[test]
    fn echoes_show_until_doc_frame_confirms() {
        let mut state = AppState::new();
        state.selected_chat = Some("c1".into());
        let echo = SessionMessageEntry {
            id: "m1".into(),
            role: space_doc::MessageRole::User,
            parts: vec![],
            created_at: 0,
            device_id: "local".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        };
        state.push_echo("c1", echo.clone());

        state.push_echo("c1", echo.clone());
        assert_eq!(state.pending_echoes().len(), 1);

        state.apply_transcript(vec![]);
        assert_eq!(state.pending_echoes().len(), 1);

        state.apply_transcript(vec![SessionMessageEntry {
            id: "m1".into(),
            ..echo.clone()
        }]);
        assert!(state.pending_echoes().is_empty());

        state.push_echo(
            "c1",
            SessionMessageEntry {
                id: "m2".into(),
                ..echo.clone()
            },
        );
        state.remove_echo("c1", "m2");
        assert!(state.pending_echoes().is_empty());

        state.push_echo(
            "other",
            SessionMessageEntry {
                id: "m3".into(),
                ..echo
            },
        );
        assert!(state.pending_echoes().is_empty());
    }

    #[test]
    #[test]
    fn transcript_replay_barrier_requires_the_opening_reset() {
        let mut state = AppState::new();
        assert!(!state.transcript_replayed);

        state
            .apply_transcript_frame(TranscriptFrame::Delta {
                upsert: Vec::new(),
                append: Vec::new(),
                remove: Vec::new(),
                count: 0,
            })
            .expect("empty delta");
        assert!(!state.transcript_replayed);

        state
            .apply_transcript_frame(TranscriptFrame::Reset { reset: Vec::new() })
            .expect("empty reset");
        assert!(state.transcript_replayed);
    }

    fn chat_with_cwd(id: &str, created_min: i64, cwd: Option<&str>) -> Chat {
        let mut c = chat(id, created_min, None);
        c.cwd = cwd.map(str::to_string);
        c
    }

    #[test]
    fn project_labels_from_cwd() {
        assert_eq!(project_label(Some("/home/w/dev/space")), "space");
        assert_eq!(project_label(Some("/home/w/dev/space/")), "space");
        assert_eq!(project_label(None), "No project");
        assert_eq!(project_label(Some("~")), "No project");
        assert_eq!(project_label(Some("~/")), "No project");
        assert_eq!(
            project_label(Some("~/.space/scratch/2026-10-11-3e4f5a6b")),
            "No project"
        );
        assert_eq!(project_label(Some("   ")), "No project");
        assert_eq!(project_label(Some("/")), "/");
    }

    #[test]
    fn grouped_sidebar_preserves_recency_order() {
        let chats = [
            chat_with_cwd("a", 9, Some("/dev/space")),
            chat_with_cwd("b", 8, Some("/dev/zed")),
            chat_with_cwd("c", 7, Some("/dev/space")),
            chat_with_cwd("d", 6, None),
        ];
        let groups = group_chats(chats.iter());
        let labels: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();

        assert_eq!(labels, ["space", "zed", "No project"]);
        let space_ids: Vec<&str> = groups[0].chats.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(space_ids, ["a", "c"]);
        assert!(group_chats(std::iter::empty()).is_empty());
    }

    #[test]
    fn relative_times_match_space_format() {
        let now = Utc::now();
        let ago = |secs: i64| now - chrono::Duration::seconds(secs);
        assert_eq!(format_time_ago(ago(0), now), "now");
        assert_eq!(format_time_ago(ago(59), now), "now");
        assert_eq!(format_time_ago(ago(60), now), "1m");
        assert_eq!(format_time_ago(ago(59 * 60), now), "59m");
        assert_eq!(format_time_ago(ago(60 * 60), now), "1h");
        assert_eq!(format_time_ago(ago(23 * 3600 + 3599), now), "23h");
        assert_eq!(format_time_ago(ago(24 * 3600), now), "1d");
        assert_eq!(format_time_ago(ago(6 * 86400), now), "6d");
        assert_eq!(format_time_ago(ago(7 * 86400), now), "1w");
        assert_eq!(format_time_ago(ago(30 * 86400), now), "4w");
        assert_eq!(format_time_ago(ago(35 * 86400), now), "1mo");
        assert_eq!(format_time_ago(ago(400 * 86400), now), "1y");

        assert_eq!(
            format_time_ago(now + chrono::Duration::hours(2), now),
            "now"
        );
    }

    #[test]
    fn chat_location_joins_project_and_branch() {
        let mut c = chat_with_cwd("x", 1, Some("/home/w/dev/soccertcg"));
        c.branch = Some("space/rebalance".into());
        assert_eq!(
            chat_location(&c).as_deref(),
            Some("soccertcg · space/rebalance")
        );
        c.branch = None;
        assert_eq!(chat_location(&c).as_deref(), Some("soccertcg"));
        c.cwd = None;
        c.branch = Some("main".into());
        assert_eq!(chat_location(&c).as_deref(), Some("main"));
        c.branch = Some("   ".into());
        assert_eq!(chat_location(&c), None);
        c.branch = None;
        assert_eq!(chat_location(&c), None);

        for cwd in ["~", "~/.space/scratch/2026-10-11-3e4f5a6b"] {
            c.cwd = Some(cwd.into());
            assert_eq!(chat_location(&c), None);
        }
    }

    #[test]
    fn review_comment_body_updates_are_scoped_and_keep_current_metadata() {
        let mut state = AppState::new();
        let original = ReviewComment::file("a.rs", 2, "Original");
        state.add_review_comment("chat-1", original.clone());
        state.add_review_comment("chat-2", original.clone());
        state.begin_review_comment_flush("chat-1", 1);
        state.update_review_comment_line("chat-1", &original.id, 9);
        state.rename_review_comment_path("chat-1", "a.rs", "renamed.rs");
        state.update_review_comment_body("chat-1", &original.id, "Revised".into());
        let mut expected = original.clone();
        expected.path = "renamed.rs".into();
        expected.line = 9;
        expected.body = "Revised".into();
        assert_eq!(state.review_comments("chat-1"), &[expected]);
        assert_eq!(state.review_comments("chat-2"), &[original.clone()]);
        assert!(state.review_comment_flush_pending("chat-1"));
        state.remove_review_comment("chat-1", &original.id);
        state.update_review_comment_body("chat-1", &original.id, "Stale".into());
        state.update_review_comment_body("missing-chat", &original.id, "Stale".into());
        assert!(state.review_comments("chat-1").is_empty());
        assert!(state.review_comments("missing-chat").is_empty());
    }

    #[test]
    fn review_comment_flush_waits_for_every_file_surface() {
        let mut state = AppState::new();

        state.begin_review_comment_flush("chat-1", 1);
        state.begin_review_comment_flush("chat-1", 2);
        assert!(state.review_comment_flush_pending("chat-1"));

        state.finish_review_comment_flush("chat-1", 1);
        assert!(state.review_comment_flush_pending("chat-1"));

        state.finish_review_comment_flush("chat-1", 2);
        assert!(!state.review_comment_flush_pending("chat-1"));
    }

    #[test]
    fn version_triple_parses() {
        assert_eq!(version_triple("0.2.12"), Some((0, 2, 12)));
        assert_eq!(version_triple("0.2.12-beta.1"), Some((0, 2, 12)));
        assert_eq!(version_triple("1.0.0+build7"), Some((1, 0, 0)));
        assert_eq!(version_triple("0.2"), None);
        assert_eq!(version_triple("garbage"), None);
    }

    #[test]
    fn delivery_degradation_and_queued_sends_tell_the_truth() {
        use space_proto::{ChatConnectivity, ConnectivityState};
        let now = Utc::now();
        let mut s = AppState::default();
        s.local_device_id = Some("local".into());
        let mut remote = chat("c-remote", 0, None);
        remote.device_id = "remote".into();
        let mut local = chat("c-local", 0, None);
        local.device_id = "local".into();
        s.chats = vec![remote, local];
        s.connectivity.state = ConnectivityState::Connected;
        s.connectivity.chats = vec![ChatConnectivity {
            sync_state: space_proto::ChatSyncState::Unknown,
            chat_id: "c-remote".into(),
            connected: true,
            delivery_live: false,
            pending_pushes: 0,
        }];

        let queues = |s: &AppState, id: &str| s.chat_link_at(id, now).send_would_queue();

        assert_eq!(s.chat_link_at("c-remote", now), ChatLink::LIVE);
        assert_eq!(s.chat_link_at("c-local", now), ChatLink::LIVE);

        s.connectivity.chats[0].sync_state = space_proto::ChatSyncState::Local;
        s.connectivity.chats[0].connected = false;
        assert!(!queues(&s, "c-remote"));

        for sync_state in [
            space_proto::ChatSyncState::Waiting,
            space_proto::ChatSyncState::Connecting,
        ] {
            for connected in [true, false] {
                s.connectivity.chats[0].sync_state = sync_state;
                s.connectivity.chats[0].connected = connected;
                assert_eq!(
                    s.chat_link_at("c-remote", now).sync,
                    LinkSync::Syncing { shown: false }
                );
                assert!(!queues(&s, "c-remote"));
            }
        }
        s.connectivity.chats[0].connected = true;

        s.connectivity.chats[0].sync_state = space_proto::ChatSyncState::Local;
        s.connectivity.state = ConnectivityState::Reconnecting;
        assert_eq!(s.chat_link_at("c-remote", now).sync, LinkSync::Reconnecting);
        assert!(queues(&s, "c-remote"));
        s.connectivity.chats[0].sync_state = space_proto::ChatSyncState::Waiting;
        assert!(queues(&s, "c-remote"));

        s.connectivity.chats[0].sync_state = space_proto::ChatSyncState::Synced;
        assert!(queues(&s, "c-remote"));
        s.connectivity.chats[0].delivery_live = true;
        assert!(!queues(&s, "c-remote"));
        s.begin_pending_send("c-remote", "m-live", now);
        assert!(!s.send_queued("c-remote", now));
        s.connectivity.chats[0].sync_state = space_proto::ChatSyncState::Connecting;
        s.connectivity.chats[0].connected = false;
        assert!(!queues(&s, "c-remote"));
        s.connectivity.chats[0].delivery_live = false;
        assert!(queues(&s, "c-remote"));
        assert!(s.send_queued("c-remote", now));
        s.connectivity.chats[0].connected = true;
        s.connectivity.state = ConnectivityState::Connected;

        s.connectivity.state = ConnectivityState::Offline;
        assert_eq!(s.chat_link_at("c-remote", now).sync, LinkSync::Offline);
        assert_eq!(s.chat_link_at("c-local", now), ChatLink::LIVE);
        s.connectivity.chats[0].delivery_live = false;

        s.connectivity.state = ConnectivityState::Disabled;
        assert_eq!(s.chat_link_at("c-remote", now), ChatLink::LIVE);

        s.connectivity.state = ConnectivityState::Offline;
        s.begin_pending_send("c-remote", "m1", now - TimeDelta::seconds(200));
        assert!(s.send_pending("c-remote", now));
        assert!(s.send_queued("c-remote", now));

        assert!(s.send_undelivered("c-remote", now));

        s.retry_pending_send("c-remote", now);
        assert!(!s.send_undelivered("c-remote", now));
        assert!(s.send_queued("c-remote", now));

        s.retry_pending_send("c-remote", now - TimeDelta::seconds(200));
        s.connectivity.state = ConnectivityState::Connected;
        assert!(s.send_pending("c-remote", now));
        assert!(!s.send_queued("c-remote", now));

        s.connectivity.chats[0].delivery_live = true;
        assert!(!s.send_pending("c-remote", now));
        assert!(!s.send_queued("c-remote", now));

        assert!(s.send_undelivered("c-remote", now));
    }

    fn remote_chat_state(_now: DateTime<Utc>) -> AppState {
        let mut s = AppState::default();
        s.local_device_id = Some("local".into());
        let mut remote = chat("c-remote", 0, None);
        remote.device_id = "remote".into();
        let mut local = chat("c-local", 0, None);
        local.device_id = "local".into();
        s.chats = vec![remote, local];
        s
    }

    fn connectivity(
        sync_state: space_proto::ChatSyncState,
        connected: bool,
        delivery_live: bool,
    ) -> space_proto::Connectivity {
        space_proto::Connectivity {
            state: space_proto::ConnectivityState::Connected,
            chats: vec![space_proto::ChatConnectivity {
                chat_id: "c-remote".into(),
                sync_state,
                connected,
                delivery_live,
                pending_pushes: 0,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn opening_a_remote_chat_syncs_before_it_queues() {
        use space_proto::ChatSyncState as C;
        let t0 = clock_epoch();
        let at = |ms: i64| t0 + TimeDelta::milliseconds(ms);
        let mut s = remote_chat_state(t0);

        s.apply_connectivity_at(connectivity(C::Connecting, true, false), t0);
        let link = |s: &AppState, ms| s.chat_link_at("c-remote", at(ms)).sync;
        assert_eq!(link(&s, 0), LinkSync::Syncing { shown: false });

        s.apply_connectivity_at(connectivity(C::Connecting, false, false), at(4_000));
        assert_eq!(
            link(&s, SYNC_SHOWN_AFTER_MS - 1),
            LinkSync::Syncing { shown: false }
        );
        assert_eq!(
            link(&s, SYNC_SHOWN_AFTER_MS),
            LinkSync::Syncing { shown: true }
        );
        assert!(!s.chat_link_at("c-remote", at(34_999)).send_would_queue());
        assert_eq!(
            link(&s, SYNC_STALLED_AFTER_MS - 1),
            LinkSync::Syncing { shown: true }
        );
        assert_eq!(link(&s, SYNC_STALLED_AFTER_MS), LinkSync::Stalled);
        assert!(
            s.chat_link_at("c-remote", at(SYNC_STALLED_AFTER_MS))
                .send_would_queue()
        );

        s.apply_connectivity_at(connectivity(C::Connecting, true, false), at(40_000));
        assert_eq!(link(&s, 600_000), LinkSync::Syncing { shown: true });

        s.apply_connectivity_at(connectivity(C::Synced, true, true), at(600_000));
        assert_eq!(link(&s, 600_000), LinkSync::Live);
        s.apply_connectivity_at(connectivity(C::Connecting, false, false), at(700_000));
        assert_eq!(link(&s, 700_000), LinkSync::Syncing { shown: false });
        assert_eq!(link(&s, 700_000 + SYNC_STALLED_AFTER_MS), LinkSync::Stalled);

        s.apply_connectivity_at(connectivity(C::Connecting, false, false), at(720_000));
        assert_eq!(link(&s, 700_000 + SYNC_STALLED_AFTER_MS), LinkSync::Stalled);
        s.apply_connectivity_at(space_proto::Connectivity::default(), at(730_000));
    }

    #[gpui::test]
    fn a_sync_that_never_delivers_stalls_even_back_in_the_queue(cx: &mut gpui::TestAppContext) {
        use space_proto::ChatSyncState as C;
        let t0 = clock_epoch();
        let clock = TestClock::start(t0);
        let at = |ms: i64| t0 + TimeDelta::milliseconds(ms);
        let state = cx.new(|_| {
            let mut s = remote_chat_state(t0);
            s.apply_connectivity_at(connectivity(C::Waiting, false, false), t0);
            s
        });
        let link = |cx: &mut gpui::TestAppContext, ms| {
            state.read_with(cx, |s, _| s.chat_link_at("c-remote", at(ms)).sync)
        };
        assert_eq!(link(cx, 60_000), LinkSync::Stalled);

        clock.set(at(60_000));
        state.update(cx, |s, cx| s.select_chat(Some("c-remote".into()), cx));
        assert_eq!(link(cx, 60_000), LinkSync::Syncing { shown: false });
        assert_eq!(
            link(cx, 60_000 + SYNC_SHOWN_AFTER_MS),
            LinkSync::Syncing { shown: true }
        );

        state.update(cx, |s, _| {
            s.apply_connectivity_at(connectivity(C::Connecting, false, false), at(61_000))
        });
        state.update(cx, |s, _| {
            s.apply_connectivity_at(connectivity(C::Waiting, false, false), at(80_000))
        });
        assert_eq!(
            link(cx, 60_000 + SYNC_STALLED_AFTER_MS - 1),
            LinkSync::Syncing { shown: true }
        );
        assert_eq!(link(cx, 60_000 + SYNC_STALLED_AFTER_MS), LinkSync::Stalled);
        state.update(cx, |s, _| {
            s.apply_connectivity_at(connectivity(C::Connecting, false, false), at(100_000))
        });
        assert_eq!(link(cx, 200_000), LinkSync::Stalled);

        state.update(cx, |s, _| {
            s.apply_connectivity_at(connectivity(C::Synced, true, true), at(200_000))
        });
        assert_eq!(link(cx, 200_000), LinkSync::Live);
    }

    #[test]
    fn a_send_on_a_syncing_chat_is_not_undelivered() {
        use space_proto::ChatSyncState as C;
        let t0 = clock_epoch();
        let at = |ms: i64| t0 + TimeDelta::milliseconds(ms);
        let mut s = remote_chat_state(t0);
        s.begin_pending_send("c-remote", "m", t0);

        s.apply_connectivity_at(connectivity(C::Connecting, true, false), t0);
        let late = at(UNDELIVERED_GRACE_MS + 60_000);
        assert!(s.send_pending("c-remote", late));
        assert!(!s.send_queued("c-remote", late));
        assert!(!s.send_undelivered("c-remote", late));

        s.apply_connectivity_at(connectivity(C::Connecting, false, false), late);
        assert!(s.send_queued("c-remote", late));
        assert!(s.send_undelivered("c-remote", late));

        let mut fresh = remote_chat_state(t0);
        fresh.begin_pending_send("c-remote", "m", t0 - TimeDelta::minutes(5));
        fresh.apply_connectivity_at(connectivity(C::Connecting, false, false), t0);
        assert!(!fresh.send_undelivered("c-remote", at(SYNC_STALLED_AFTER_MS - 1)));
        assert!(fresh.send_undelivered("c-remote", at(SYNC_STALLED_AFTER_MS)));
    }

    #[test]
    fn canvas_link_reads_the_global_state() {
        use space_proto::ConnectivityState as S;
        let t0 = clock_epoch();
        let mut s = remote_chat_state(t0);
        s.connectivity.state = S::Connected;
        assert_eq!(s.device_link_at("remote", t0), ChatLink::LIVE);
        s.connectivity.state = S::Reconnecting;
        assert_eq!(s.device_link_at("remote", t0).sync, LinkSync::Reconnecting);
        s.connectivity.state = S::Offline;
        assert_eq!(s.device_link_at("remote", t0).sync, LinkSync::Offline);

        assert_eq!(s.device_link_at("local", t0), ChatLink::LIVE);
        s.connectivity.state = S::Disabled;
        assert_eq!(s.device_link_at("remote", t0), ChatLink::LIVE);
    }

    #[test]
    fn http_fallback_is_live_while_the_registry_is_connected() {
        use space_proto::ChatSyncState as C;
        let t0 = clock_epoch();
        let mut s = remote_chat_state(t0);
        s.apply_connectivity_at(connectivity(C::Connecting, false, true), t0);
        let later = t0 + TimeDelta::minutes(5);
        assert_eq!(s.chat_link_at("c-remote", later), ChatLink::LIVE);
    }

    #[gpui::test]
    fn chat_sync_caption_and_stall_are_clock_transitions(cx: &mut gpui::TestAppContext) {
        use space_proto::ChatSyncState as C;
        let now = clock_epoch();
        let clock = TestClock::start(now);
        let (state, notifies, _subscription) = clock_state(cx, |state| {
            *state = remote_chat_state(now);

            state.selected_chat = Some("c-remote".into());
            state.apply_connectivity_at(connectivity(C::Connecting, false, false), now);
        });
        let shown = now + TimeDelta::milliseconds(SYNC_SHOWN_AFTER_MS);
        let stalled = now + TimeDelta::milliseconds(SYNC_STALLED_AFTER_MS);
        let before = |at: DateTime<Utc>| at - TimeDelta::milliseconds(1);
        advance_to(cx, &clock, now, before(shown));
        assert_eq!(notifies.get(), 0);
        advance_to(cx, &clock, before(shown), shown);
        assert_eq!(notifies.get(), 1, "the caption shows on time");
        advance_to(cx, &clock, shown, before(stalled));
        assert_eq!(notifies.get(), 1);
        advance_to(cx, &clock, before(stalled), stalled);
        assert_eq!(notifies.get(), 2, "the stall reads on time");
        advance_to(cx, &clock, stalled, stalled + TimeDelta::minutes(1));
        assert_eq!(notifies.get(), 2);
        assert_eq!(
            state.read_with(cx, |state, _| state
                .chat_link_at("c-remote", clock_now())
                .sync),
            LinkSync::Stalled
        );

        let joined = stalled + TimeDelta::minutes(2);
        advance_to(cx, &clock, stalled + TimeDelta::minutes(1), joined);
        state.update(cx, |state, _| {
            state.apply_connectivity_at(space_proto::Connectivity::default(), joined);
            state.apply_connectivity_at(connectivity(C::Connecting, true, false), joined);
        });
        let deadlines: Vec<_> = state.read_with(cx, |state, _| state.clock_deadlines().collect());
        assert_eq!(
            deadlines,
            [joined + TimeDelta::milliseconds(SYNC_SHOWN_AFTER_MS)]
        );

        state.update(cx, |state, _| {
            state.selected_chat = None;
            state.apply_connectivity_at(connectivity(C::Connecting, false, false), joined);
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.clock_deadlines().count()),
            0
        );
        state.update(cx, |state, _| {
            state.begin_pending_send("c-remote", "m", joined)
        });
        let deadlines: Vec<_> = state.read_with(cx, |state, _| state.clock_deadlines().collect());
        assert!(deadlines.contains(&(joined + TimeDelta::milliseconds(SYNC_STALLED_AFTER_MS))));
        state.update(cx, |state, _| {
            state.pending_sends.clear();
            state.selected_chat = Some("c-remote".into());
        });

        state.update(cx, |state, _| {
            state.chats.retain(|chat| chat.id != "c-remote");
            let mut here = chat("c-remote", 0, None);
            here.device_id = "local".into();
            state.chats.push(here);
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.clock_deadlines().count()),
            0
        );
    }

    #[test]
    fn cold_remote_chat_reads_as_loading_not_empty() {
        use space_proto::{ChatSyncState as C, ConnectivityState};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let (out, _requests) = tokio::sync::mpsc::channel::<String>(8);
        let (_replies, inbound) = tokio::sync::mpsc::channel::<String>(8);
        let t0 = clock_epoch();
        let mut s = remote_chat_state(t0);
        s.selected_chat = Some("c-remote".into());

        assert_eq!(s.transcript_loading(t0), None);
        s.set_test_engine(EngineHandle::from_test_client(space_rpc::RpcClient::new(
            out, inbound,
        )));

        assert_eq!(s.transcript_loading(t0), Some(TranscriptLoading::Opening));

        s.transcript_replayed = true;
        assert_eq!(s.transcript_loading(t0), Some(TranscriptLoading::Syncing));
        s.apply_connectivity_at(connectivity(C::Waiting, true, false), t0);
        assert_eq!(s.transcript_loading(t0), Some(TranscriptLoading::Syncing));
        let stalled = t0 + TimeDelta::milliseconds(SYNC_STALLED_AFTER_MS);
        s.apply_connectivity_at(connectivity(C::Connecting, false, false), t0);
        assert_eq!(
            s.transcript_loading(stalled),
            Some(TranscriptLoading::Reconnecting)
        );
        let mut offline = connectivity(C::Offline, false, false);
        offline.state = ConnectivityState::Offline;
        s.apply_connectivity_at(offline, t0);
        assert_eq!(s.transcript_loading(t0), Some(TranscriptLoading::Offline));

        s.apply_connectivity_at(connectivity(C::Synced, true, true), t0);
        assert_eq!(s.transcript_loading(t0), None);

        for sync_state in [C::StorageError, C::Local] {
            s.apply_connectivity_at(connectivity(sync_state, false, false), t0);
            assert_eq!(s.transcript_loading(t0), None, "{sync_state:?}");
        }
        s.apply_connectivity_at(connectivity(C::Connecting, true, false), t0);
        assert_eq!(s.transcript_loading(t0), Some(TranscriptLoading::Syncing));

        s.echoes
            .entry("c-remote".into())
            .or_default()
            .push(user_entry("m"));
        assert_eq!(s.transcript_loading(t0), None);
        s.echoes.clear();
        s.transcript = vec![user_entry("m")];
        assert_eq!(s.transcript_loading(t0), None);
        s.transcript.clear();

        s.selected_chat = Some("c-local".into());
        s.transcript_replayed = false;
        assert_eq!(s.transcript_loading(t0), None);

        s.selected_chat = Some("c-remote".into());
        s.apply_connectivity_at(space_proto::Connectivity::default(), t0);
        assert_eq!(s.transcript_loading(t0), None);

        s.connectivity_observed = false;
        assert_eq!(s.transcript_loading(t0), Some(TranscriptLoading::Opening));
        s.unsaved_side_chat = true;
        assert_eq!(s.transcript_loading(t0), None);
    }
}

#[cfg(any(
    feature = "appshots-fixture",
    feature = "pull-request-fixture",
    feature = "project-path-fixture"
))]
impl AppState {
    pub fn fixture_attachment_engine(&mut self, engine: EngineHandle) {
        self.engine = Some(engine);
    }
}

#[cfg(any(test, feature = "project-palette-fixture"))]
impl AppState {
    pub fn fixture_sidebar_change_request(
        &mut self,
        snapshot: space_proto::CheckoutChangeRequestStatus,
    ) {
        let key = crate::change_requests::ChangeRequestWatchKey {
            device_id: snapshot.device_id.clone(),
            cwd: snapshot.cwd.clone(),
            branch: snapshot.branch.clone(),
            checkout_id: Some(snapshot.checkout_id.clone()),
        };
        self.change_requests.store(key, snapshot);
    }
}
