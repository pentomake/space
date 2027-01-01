use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use chrono::Utc;
use futures::StreamExt;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use space_doc::{
    DocError, MessagePart, MessageRole, MessageStatus, STREAM_COMMIT_MS, SegmentWriter, SessionDoc,
    SessionMessageEntry, fold_event_into_parts, sanitize_tool_call,
};
use space_harness::{CancellationToken, Harness, RunControls, SteerMessage, TurnControl};
use space_proto::{
    AgentEvent, DoneStatus, HarnessId, RunRequest, Session, SessionStatus, UserInputAnswer,
    UserInputQuestion,
};

use crate::doc_host::{ChatDocHandle, DocHost};

#[path = "session_activity.rs"]
mod activity;
use crate::registry::{HarnessDescriptor, HarnessRegistry};
use crate::run_journal::RunJournal;
use crate::{EngineError, new_id, now_ms};

#[derive(Debug, Clone)]
pub struct JournaledEvent {
    pub seq: u64,
    pub event: AgentEvent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerOutcome {
    Accepted,

    DeferredByUpdate,

    NotSteerable,
}

type PendingInputs = Arc<Mutex<HashMap<String, oneshot::Sender<Vec<UserInputAnswer>>>>>;

#[derive(Debug, Clone)]
struct HarnessSessionRef {
    session_id: String,
    cwd: String,

    harness: Option<HarnessId>,
}

#[derive(Clone)]
struct RuntimeConfig {
    harness_id: HarnessId,
    request: RunRequest,
    harness: Arc<dyn Harness>,
}

impl RuntimeConfig {
    fn new(harness_id: HarnessId, request: &RunRequest, harness: Arc<dyn Harness>) -> Self {
        Self {
            harness_id,
            request: request.clone(),
            harness,
        }
    }

    fn can_route(&self, harness_id: HarnessId, request: &RunRequest) -> bool {
        self.harness_id == harness_id && self.harness.same_runtime(&self.request, request)
    }

    fn route(&self, harness_id: HarnessId, request: &RunRequest) -> Option<bool> {
        if self.can_route(harness_id, request) {
            Some(false)
        } else if self.harness_id == harness_id
            && self.harness.reconfigures_in_place(&self.request, request)
        {
            Some(true)
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(crate) struct VoiceActivity {
    calls: std::sync::atomic::AtomicUsize,
    ended: tokio::sync::Notify,
}
impl VoiceActivity {
    pub(crate) fn live(&self) -> bool {
        self.calls.load(std::sync::atomic::Ordering::Acquire) > 0
    }

    pub(crate) fn call(self: &Arc<Self>) -> VoiceCall {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        VoiceCall(self.clone())
    }
}
pub(crate) struct VoiceCall(Arc<VoiceActivity>);
impl Drop for VoiceCall {
    fn drop(&mut self) {
        self.0
            .calls
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);

        self.0.ended.notify_one();
    }
}

struct RunHandle {
    voice: Option<space_harness::codex::realtime::RealtimeHandle>,
    voice_active: Arc<VoiceActivity>,
    run_id: String,
    steerable: bool,
    runtime_config: RuntimeConfig,
    steer_tx: mpsc::Sender<SteerMessage>,

    interrupt_token: CancellationToken,

    turn: TurnControl,
    stops_turn_in_place: bool,

    started: Arc<std::sync::atomic::AtomicBool>,

    cancel: watch::Sender<bool>,
    engine_tx: mpsc::UnboundedSender<AgentEvent>,
    pending_inputs: PendingInputs,

    routed_steers: Arc<Mutex<std::collections::VecDeque<RoutedSteer>>>,

    fork_history_sent: Arc<std::sync::atomic::AtomicBool>,

    retiring: Arc<std::sync::atomic::AtomicBool>,

    shutdown_cut: std::sync::atomic::AtomicBool,

    credential: Option<String>,

    binary: Option<String>,

    side_chats_only: bool,
}

fn binary_identity(harness: &dyn Harness) -> Option<String> {
    let path = std::fs::canonicalize(harness.executable_path()?).ok()?;
    let metadata = path.metadata().ok()?;
    Some(format!(
        "{}:{:?}:{}",
        path.display(),
        metadata.modified().ok(),
        metadata.len()
    ))
}

#[derive(Debug, Clone)]
struct RoutedSteer {
    prompt: String,
    message_id: String,

    fork_history: bool,

    after_stop: bool,

    request: Option<Box<RunRequest>>,
}

#[derive(Debug, Clone)]
struct Revival {
    message_id: String,

    continuation: Option<String>,
}

struct Inner {
    voice: crate::voice::VoiceManager,
    device_id: String,

    shutting_down: std::sync::atomic::AtomicBool,

    revive_after_shutdown: std::sync::atomic::AtomicBool,

    revivals: Mutex<HashMap<String, Revival>>,

    cancelled_sends: Mutex<HashMap<String, std::collections::HashSet<String>>>,

    user_stops: Mutex<HashMap<String, u64>>,

    ipc_port: std::sync::atomic::AtomicU16,

    ipc_token_file: Mutex<Option<std::path::PathBuf>>,
    journal: Arc<RunJournal>,
    registry: Arc<HarnessRegistry>,

    doc_host: Mutex<Option<DocHost>>,

    runs: Mutex<HashMap<String, RunHandle>>,

    hubs: Mutex<HashMap<String, broadcast::Sender<JournaledEvent>>>,
    statuses: Mutex<HashMap<String, Session>>,
    sessions_tx: watch::Sender<Vec<Session>>,

    activity_tx: OnceLock<watch::Sender<Vec<Session>>>,
    activity_task: Mutex<Option<tokio::task::JoinHandle<()>>>,

    last_requests: Mutex<HashMap<String, RunRequest>>,

    harness_sessions: Mutex<HashMap<String, HarnessSessionRef>>,

    rejected_resumes: Mutex<HashMap<String, std::collections::HashSet<String>>>,

    fresh_start_notices: Mutex<std::collections::HashSet<String>>,

    titles: OnceLock<crate::titles::TitleGenerator>,
    generated_images: OnceLock<(crate::uploads::Uploads, std::path::PathBuf)>,

    scratch_root: OnceLock<std::path::PathBuf>,

    turn_listener: OnceLock<TurnListener>,

    usage: OnceLock<crate::usage::UsageStore>,
}

pub type TurnListener = Arc<dyn Fn(&str, &str) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct SessionsEngine {
    inner: Arc<Inner>,
}

impl SessionsEngine {
    pub fn new(
        device_id: String,
        journal: Arc<RunJournal>,
        registry: Arc<HarnessRegistry>,
    ) -> Self {
        let (sessions_tx, _) = watch::channel(Vec::new());
        Self {
            inner: Arc::new(Inner {
                voice: crate::voice::VoiceManager::default(),
                device_id,
                shutting_down: std::sync::atomic::AtomicBool::new(false),
                revive_after_shutdown: std::sync::atomic::AtomicBool::new(true),
                revivals: Mutex::new(HashMap::new()),
                cancelled_sends: Mutex::new(HashMap::new()),
                user_stops: Mutex::new(HashMap::new()),
                ipc_port: std::sync::atomic::AtomicU16::new(0),
                ipc_token_file: Mutex::new(None),
                journal,
                registry,
                doc_host: Mutex::new(None),
                runs: Mutex::new(HashMap::new()),
                hubs: Mutex::new(HashMap::new()),
                statuses: Mutex::new(HashMap::new()),
                sessions_tx,
                activity_tx: OnceLock::new(),
                activity_task: Mutex::new(None),
                last_requests: Mutex::new(HashMap::new()),
                harness_sessions: Mutex::new(HashMap::new()),
                rejected_resumes: Mutex::new(HashMap::new()),
                fresh_start_notices: Mutex::new(std::collections::HashSet::new()),
                titles: OnceLock::new(),
                generated_images: OnceLock::new(),
                scratch_root: OnceLock::new(),
                turn_listener: OnceLock::new(),
                usage: OnceLock::new(),
            }),
        }
    }

    pub(crate) fn voice_manager(&self) -> crate::voice::VoiceManager {
        self.inner.voice.clone()
    }

    pub fn set_ipc_port(&self, port: u16) {
        self.inner
            .ipc_port
            .store(port, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn set_ipc_token_file(&self, path: std::path::PathBuf) {
        *lock(&self.inner.ipc_token_file) = Some(path);
    }

    pub fn set_doc_host(&self, host: DocHost) {
        let mut slot = lock(&self.inner.doc_host);
        if slot.is_none() {
            *slot = Some(host);
        }
    }

    pub fn clear_doc_host(&self) {
        lock(&self.inner.doc_host).take();
    }

    pub(crate) fn set_scratch_root(&self, root: std::path::PathBuf) {
        let _ = self.inner.scratch_root.set(root);
    }

    pub fn set_generated_images(
        &self,
        uploads: crate::uploads::Uploads,
        allowed_root: std::path::PathBuf,
    ) {
        let _ = self.inner.generated_images.set((uploads, allowed_root));
    }

    pub fn set_titles(&self, titles: crate::titles::TitleGenerator) {
        let _ = self.inner.titles.set(titles);
    }

    pub fn set_usage(&self, usage: crate::usage::UsageStore) {
        let _ = self.inner.usage.set(usage);
    }

    pub fn set_turn_listener(&self, listener: TurnListener) {
        let _ = self.inner.turn_listener.set(listener);
    }

    fn note_turn_start(&self, chat_id: &str, cwd: &str) {
        if let Some(listener) = self.inner.turn_listener.get() {
            listener(chat_id, cwd);
        }
    }

    fn doc_handle(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        let host = self
            .inner
            .doc_host()
            .ok_or_else(|| EngineError::Other("doc host not wired into sessions engine".into()))?;
        host.open(chat_id)
    }

    pub fn watch_sessions(&self) -> watch::Receiver<Vec<Session>> {
        self.inner
            .activity_tx
            .get()
            .unwrap_or(&self.inner.sessions_tx)
            .subscribe()
    }

    pub fn session_status(&self, chat_id: &str) -> Option<Session> {
        lock(&self.inner.statuses).get(chat_id).cloned()
    }

    pub fn steers_mid_turn(&self, harness: HarnessId) -> bool {
        self.inner
            .registry
            .descriptors()
            .iter()
            .find(|d| d.id == harness)
            .is_some_and(HarnessDescriptor::steers_mid_turn)
    }

    pub fn turn_in_flight(&self, chat_id: &str) -> bool {
        lock(&self.inner.statuses)
            .get(chat_id)
            .is_some_and(is_active)
    }

    pub fn holds_background_work(&self, chat_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.turn.background_live())
    }

    pub fn stop_background_task(&self, chat_id: &str, task_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.turn.stop_background_process(task_id))
    }

    pub async fn background_task_output(
        &self,
        chat_id: &str,
        task_id: &str,
    ) -> Option<space_proto::BackgroundTaskOutput> {
        let turn = lock(&self.inner.runs).get(chat_id)?.turn.clone();
        let task_id = task_id.to_owned();
        tokio::task::spawn_blocking(move || turn.background_output(&task_id))
            .await
            .ok()
            .flatten()
    }

    pub fn active_count(&self) -> usize {
        lock(&self.inner.statuses)
            .values()
            .filter(|session| is_active(session))
            .count()
    }

    pub fn any_active(&self) -> bool {
        lock(&self.inner.statuses).values().any(is_active)
            || lock(&self.inner.runs)
                .values()
                .any(|r| r.voice_active.live())
    }

    pub fn defers_to_turn_end(
        &self,
        chat_id: &str,
        request: Option<(HarnessId, &RunRequest)>,
    ) -> bool {
        if !self.turn_in_flight(chat_id) {
            return false;
        }
        let live = lock(&self.inner.runs).get(chat_id).map(|h| {
            (
                h.runtime_config.harness_id,
                h.steerable
                    && request.is_none_or(|(id, r)| h.runtime_config.route(id, r).is_some()),
            )
        });
        live.is_some_and(|(harness, routable)| routable && !self.steers_mid_turn(harness))
    }

    pub fn live_harness(&self, chat_id: &str) -> Option<HarnessId> {
        if !self.turn_in_flight(chat_id) {
            return None;
        }
        lock(&self.inner.runs)
            .get(chat_id)
            .map(|h| h.runtime_config.harness_id)
    }

    pub fn note_provider_switch(&self, chat_id: &str, harness_id: HarnessId, doc: &ChatDocHandle) {
        self.inner.note_provider_switch(chat_id, harness_id, doc);
    }

    pub fn live_run_update_pending(&self, chat_id: &str) -> bool {
        let harness = lock(&self.inner.runs)
            .get(chat_id)
            .map(|h| h.runtime_config.harness_id);
        harness.is_some_and(|harness| self.inner.registry.update_pending(harness))
    }

    pub fn live_run_steerable(&self, chat_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.steerable && !h.retiring.load(std::sync::atomic::Ordering::Acquire))
    }

    pub fn last_request(&self, chat_id: &str) -> Option<RunRequest> {
        lock(&self.inner.last_requests).get(chat_id).cloned()
    }

    pub fn subscribe(
        &self,
        chat_id: &str,
        after_seq: u64,
    ) -> Result<(Vec<JournaledEvent>, broadcast::Receiver<JournaledEvent>), EngineError> {
        let rx = {
            let mut hubs = lock(&self.inner.hubs);
            hubs.entry(chat_id.to_string())
                .or_insert_with(|| broadcast::channel(1024).0)
                .subscribe()
        };
        let replay = self
            .inner
            .journal
            .replay(chat_id, after_seq)?
            .into_iter()
            .map(|(seq, event)| JournaledEvent { seq, event })
            .collect();
        Ok((replay, rx))
    }

    pub async fn start_idle(
        &self,
        chat_id: &str,
        request: RunRequest,
    ) -> Result<String, EngineError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let stale = lock(&self.inner.runs).get(chat_id).map(|run| {
                (
                    run.voice.as_ref().is_some_and(|v| v.invalidated()),
                    run.voice_active.live(),
                )
            });
            match stale {
                Some((true, false)) => {
                    if self.turn_in_flight(chat_id) {
                        return Err(EngineError::Other(
                            "identity changed during delegated work".into(),
                        ));
                    }
                    self.interrupt(chat_id).await?;
                    break;
                }
                Some((true, _)) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(EngineError::Other("voice cleanup in progress".into()));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                _ => break,
            }
        }
        self.dispatch_inner(
            chat_id,
            HarnessId::Codex,
            request,
            None,
            false,
            0,
            None,
            true,
        )
        .await
    }

    pub(crate) fn take_voice_bridge(
        &self,
        chat_id: &str,
    ) -> Option<(
        space_harness::codex::realtime::RealtimeHandle,
        tokio::sync::broadcast::Receiver<space_proto::voice::VoiceEvent>,
        Arc<VoiceActivity>,
    )> {
        let mut runs = lock(&self.inner.runs);
        let run = runs.get_mut(chat_id)?;
        Some((
            run.voice.clone()?,
            run.voice.as_ref()?.events.subscribe(),
            run.voice_active.clone(),
        ))
    }

    pub async fn dispatch(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        request: RunRequest,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        self.dispatch_with(chat_id, harness_id, request, message_id, false, 0, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_with<'a>(
        &'a self,
        chat_id: &'a str,
        harness_id: HarnessId,
        request: RunRequest,
        message_id: Option<String>,
        startup_retry: bool,
        spawn_attempt: u8,
        stops_seen: Option<u64>,
    ) -> futures::future::BoxFuture<'a, Result<String, EngineError>> {
        Box::pin(self.dispatch_inner(
            chat_id,
            harness_id,
            request,
            message_id,
            startup_retry,
            spawn_attempt,
            stops_seen,
            false,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_inner(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        mut request: RunRequest,
        mut message_id: Option<String>,
        startup_retry: bool,
        spawn_attempt: u8,
        stops_seen: Option<u64>,
        idle: bool,
    ) -> Result<String, EngineError> {
        let scratch_root = self
            .inner
            .scratch_root
            .get()
            .cloned()
            .unwrap_or_else(|| crate::repos::home_dir().join(".space").join("scratch"));
        request.cwd = crate::repos::resolve_chat_cwd(&request.cwd, &scratch_root)
            .map_err(EngineError::Other)?;

        space_proto::invocation::validate_harness_invocations(&request.prompt, harness_id)
            .map_err(EngineError::Other)?;

        if let Some(id) = &message_id
            && self.inner.reviving(chat_id, id)
            && lock(&self.inner.runs).contains_key(chat_id)
        {
            self.inner.drop_revival(chat_id, id);
            tracing::info!(chat = %chat_id, "auto-resume skipped: the chat moved on");
            return Ok(String::new());
        }
        let routed = lock(&self.inner.runs).get(chat_id).map(|h| {
            (
                h.run_id.clone(),
                h.steerable && !h.retiring.load(std::sync::atomic::Ordering::Acquire),
                h.runtime_config.route(harness_id, &request),
                h.steer_tx.clone(),
                h.routed_steers.clone(),
                h.fork_history_sent.clone(),
                h.retiring.clone(),
                h.credential.clone(),
                h.binary.clone(),
                h.runtime_config.harness.clone(),
                h.side_chats_only,
            )
        });
        if let Some((
            run_id,
            steerable,
            route,
            steer_tx,
            ledger,
            history_sent,
            retiring,
            credential,
            binary,
            live_harness,
            side_chats_only,
        )) = routed
        {
            if idle {
                return if route == Some(false) && harness_id == HarnessId::Codex {
                    Ok(run_id)
                } else {
                    Err(EngineError::Other("incompatible live runtime".into()))
                };
            }

            let route = if self
                .credential_changed(chat_id, harness_id, credential.as_deref())
                .await
                || self
                    .binary_changed(chat_id, harness_id, live_harness, binary.as_deref())
                    .await
                || self.native_subagents_changed(chat_id, harness_id, side_chats_only)
            {
                None
            } else {
                route
            };
            let user_id = message_id.clone().unwrap_or_else(new_id);
            let mut bootstrap = None;
            let same_runtime = route.is_some();
            let reconfigure = route == Some(true);
            let accepted = if steerable && same_runtime {
                bootstrap =
                    self.warm_fork_history(chat_id, harness_id, &request.prompt, &history_sent);
                let delivered = bootstrap.as_deref().unwrap_or(&request.prompt);

                let message = SteerMessage {
                    prompt: if harness_id == HarnessId::Opencode {
                        delivered.to_owned()
                    } else {
                        space_proto::invocation::harness_prompt(delivered, harness_id)
                    },
                    message_id: Some(user_id.clone()),

                    attachments: request.attachments.clone(),

                    config: reconfigure.then(|| Box::new(request.clone())),
                };
                if let Ok(permit) = steer_tx.reserve().await {
                    self.inner
                        .registry
                        .while_update_clear(harness_id, || {
                            let mut pending = lock(&ledger);
                            pending.push_back(RoutedSteer {
                                prompt: request.prompt.clone(),
                                message_id: user_id.clone(),
                                fork_history: bootstrap.is_some(),
                                after_stop: retiring.load(std::sync::atomic::Ordering::Acquire),
                                request: Some(Box::new(request.clone())),
                            });
                            permit.send(message);
                        })
                        .is_some()
                } else {
                    false
                }
            } else {
                false
            };
            if accepted {
                if reconfigure {
                    if let Some(h) = lock(&self.inner.runs)
                        .get_mut(chat_id)
                        .filter(|h| h.run_id == run_id)
                    {
                        h.runtime_config.request = request.clone();
                    }
                    lock(&self.inner.last_requests).insert(chat_id.to_string(), request.clone());
                }
                let handle = self.doc_handle(chat_id)?;
                handle.write_user_message(&user_id, &request.prompt, now_ms())?;
                self.note_turn_start(chat_id, &request.cwd);
                if self.is_live(chat_id, &run_id) {
                    if bootstrap.is_some() {
                        history_sent.store(true, std::sync::atomic::Ordering::Release);
                    }

                    self.set_status(chat_id, SessionStatus::Working, false);
                    self.inner.note_message(chat_id, &request.prompt);
                    return Ok(run_id);
                }

                let reclaimed = {
                    let mut ledger = lock(&ledger);
                    let before = ledger.len();
                    ledger.retain(|s| s.message_id != user_id);
                    ledger.len() != before
                };
                if !reclaimed {
                    self.inner.note_message(chat_id, &request.prompt);
                    return Ok(run_id);
                }

                message_id = Some(user_id);
            }
            if !same_runtime {
                tracing::info!(
                    chat = %chat_id,
                    "restarting live harness to apply changed run configuration"
                );
            }

            self.terminate(chat_id).await?;
        }

        if let Some(id) = &message_id
            && lock(&self.inner.cancelled_sends)
                .get_mut(chat_id)
                .is_some_and(|ids| ids.remove(id))
        {
            tracing::info!(chat = %chat_id, "message cancelled by a later Stop: not dispatched");
            return Ok(String::new());
        }
        let harness = self.inner.registry.resolve(harness_id)?;
        let handle = self.doc_handle(chat_id)?;
        let user_id = message_id.unwrap_or_else(new_id);
        let revival = {
            let mut revivals = lock(&self.inner.revivals);
            match revivals.get(chat_id) {
                Some(revival) if revival.message_id == user_id => revivals.remove(chat_id),
                _ => None,
            }
        };

        if !idle && revival.is_none() && !startup_retry && spawn_attempt == 0 {
            self.inner.journal.clear_resume_attempts(chat_id);
        }
        if !idle {
            self.inner
                .note_provider_switch(chat_id, harness_id, &handle);
            handle.write_user_message(&user_id, &request.prompt, now_ms())?;
        }
        let credential = self.inner.registry.run_credential(harness_id).await;
        let binary = {
            let harness = harness.clone();
            tokio::task::spawn_blocking(move || binary_identity(harness.as_ref()))
                .await
                .ok()
                .flatten()
        };
        let side_chats_only = self.inner.side_chats_only(chat_id, harness_id);

        let mut resume_injected = false;
        if request.resume.is_none() {
            let live = |id: &String| !self.inner.resume_was_rejected(chat_id, id);
            request.resume = self
                .inner
                .resume_for(chat_id, &request.cwd, harness_id)
                .filter(live)
                .or_else(|| {
                    Inner::own_provider_session(handle.doc(), harness_id, &request.cwd).filter(live)
                });
            resume_injected = request.resume.is_some();
        }

        let revival = revival.map(|mut revival| {
            if request.resume.is_none() {
                revival.continuation = None;
            }
            revival
        });
        lock(&self.inner.last_requests).insert(chat_id.to_string(), request.clone());

        let run_id = new_id();
        let (steer_tx, steer_rx) = mpsc::channel::<SteerMessage>(32);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (engine_tx, engine_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let pending_inputs: PendingInputs = Arc::new(Mutex::new(HashMap::new()));

        let request_input = {
            let pending = pending_inputs.clone();
            let engine_tx = engine_tx.clone();
            Box::new(move |questions: Vec<UserInputQuestion>| {
                let (mut tx, rx) = oneshot::channel();
                let (answer_tx, answer_rx) = oneshot::channel();
                let request_id = new_id();
                lock(&pending).insert(request_id.clone(), answer_tx);
                let _ = engine_tx.send(AgentEvent::InputRequested {
                    request_id: request_id.clone(),
                    questions,
                });
                let pending = pending.clone();
                let engine_tx = engine_tx.clone();
                tokio::spawn(async move {
                    tokio::select! {

                        answer = answer_rx => if let Ok(answer) = answer { let _ = tx.send(answer); },
                        _ = tx.closed() => {
                            lock(&pending).remove(&request_id);

                            let _ = engine_tx.send(AgentEvent::InputResolved {
                                request_id,
                                answers: Some(Vec::new()),
                            });
                        }
                    }
                });
                rx
            })
        };
        let interrupt_token = CancellationToken::new();
        let turn = TurnControl::default();
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fork_history_sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (voice_handle, realtime, _voice_events) = space_harness::codex::realtime::channel();
        let voice_active = Arc::new(VoiceActivity::default());
        let controls = RunControls {
            realtime: (harness_id == HarnessId::Codex).then_some(realtime),
            execution_lease: None,
            request_input,
            steering: steer_rx,
            interrupt: interrupt_token.clone(),
            turn: turn.clone(),
        };

        let superseded = revival.is_some()
            && handle
                .doc()
                .read_entries()
                .unwrap_or_default()
                .iter()
                .rev()
                .find(|entry| entry.role == MessageRole::User)
                .is_some_and(|entry| entry.id != user_id);

        let mut runs = lock(&self.inner.runs);
        let stops = self.inner.user_stop_count(chat_id);
        let moved_on = superseded || (revival.is_some() && runs.contains_key(chat_id));
        let stopped = stops_seen.is_some_and(|seen| seen != stops);
        let shutting_down = stops_seen.is_some()
            && self
                .inner
                .shutting_down
                .load(std::sync::atomic::Ordering::Acquire);
        if moved_on || stopped || shutting_down {
            drop(runs);
            if moved_on {
                tracing::info!(chat = %chat_id, "auto-resume skipped: the chat moved on");
            } else {
                tracing::info!(chat = %chat_id, stopped, "start retry abandoned");
                self.inner.abandon_retry(chat_id, shutting_down && !stopped);
            }
            return Ok(String::new());
        }

        if !idle {
            self.inner.journal.clear_user_stop(chat_id);
        }
        runs.insert(
            chat_id.to_string(),
            RunHandle {
                voice: (harness_id == HarnessId::Codex).then_some(voice_handle),
                voice_active: voice_active.clone(),
                run_id: run_id.clone(),
                steerable: harness.supports_steering(),
                runtime_config: RuntimeConfig::new(harness_id, &request, harness.clone()),
                steer_tx,
                interrupt_token,
                stops_turn_in_place: harness.supports_steering() && harness.stops_turn_in_place(),
                turn: turn.clone(),
                started: started.clone(),
                cancel: cancel_tx,
                engine_tx,
                pending_inputs,
                routed_steers: Arc::new(Mutex::new(std::collections::VecDeque::new())),
                fork_history_sent: fork_history_sent.clone(),
                retiring: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                shutdown_cut: std::sync::atomic::AtomicBool::new(false),
                credential,
                binary,
                side_chats_only,
            },
        );
        drop(runs);
        self.set_status(
            chat_id,
            if idle {
                SessionStatus::Idle
            } else {
                SessionStatus::Working
            },
            true,
        );

        if !idle {
            self.inner.note_message(chat_id, &request.prompt);
        }

        if !idle && let Some(titles) = self.inner.titles.get() {
            titles.maybe_generate(chat_id, harness_id, &request.prompt, &request.cwd);
        }

        tokio::spawn(drive_run(
            self.inner.clone(),
            chat_id.to_string(),
            run_id.clone(),
            harness,
            request,
            handle.writer(),
            controls,
            engine_rx,
            cancel_rx,
            RunResumeState {
                idle,
                voice_active,
                user_message_id: user_id,
                resume_injected,
                startup_retry,
                spawn_attempt,
                revival,
                stops_seen: stops,
                fork_history_sent,
                started,
            },
            turn,
            side_chats_only,
        ));
        Ok(run_id)
    }

    async fn credential_changed(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        started_with: Option<&str>,
    ) -> bool {
        if self.turn_in_flight(chat_id) || self.holds_background_work(chat_id) {
            return false;
        }
        match self.inner.registry.run_credential(harness_id).await {
            Some(now) if Some(now.as_str()) != started_with => {
                tracing::info!(chat = %chat_id, harness = ?harness_id,
                    "credential changed; replacing the parked session");
                true
            }
            _ => false,
        }
    }

    async fn binary_changed(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        harness: Arc<dyn Harness>,
        started_with: Option<&str>,
    ) -> bool {
        let Some(started_with) = started_with else {
            return false;
        };
        if self.turn_in_flight(chat_id) || self.holds_background_work(chat_id) {
            return false;
        }

        let now = tokio::task::spawn_blocking(move || binary_identity(harness.as_ref()))
            .await
            .ok()
            .flatten();
        match now {
            Some(now) if now != started_with => {
                tracing::info!(chat = %chat_id, harness = ?harness_id,
                    "agent CLI changed on disk; replacing the parked session");
                true
            }
            _ => false,
        }
    }

    fn native_subagents_changed(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        started_side_chats_only: bool,
    ) -> bool {
        let side_chats_only = self.inner.side_chats_only(chat_id, harness_id);
        if started_side_chats_only == side_chats_only
            || self.turn_in_flight(chat_id)
            || self.holds_background_work(chat_id)
        {
            return false;
        }
        tracing::info!(chat = %chat_id, harness = ?harness_id,
            "native subagents switched; replacing the parked session");
        true
    }

    fn warm_fork_history(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        prompt: &str,
        sent: &std::sync::atomic::AtomicBool,
    ) -> Option<String> {
        if sent.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let session = lock(&self.inner.harness_sessions)
            .get(chat_id)
            .map(|known| known.session_id.clone())
            .filter(|id| !id.is_empty());
        let handle = self.doc_handle(chat_id).ok()?;
        self.inner.fork_history_prompt(
            chat_id,
            handle.doc(),
            harness_id,
            prompt,
            None,
            ProviderSession::Continued(session.as_deref()),
        )
    }

    pub async fn steer(
        &self,
        chat_id: &str,
        prompt: &str,
        message_id: Option<String>,
    ) -> Result<SteerOutcome, EngineError> {
        self.steer_at(chat_id, prompt, message_id, now_ms()).await
    }

    pub(crate) async fn steer_at(
        &self,
        chat_id: &str,
        prompt: &str,
        message_id: Option<String>,
        issued_at: i64,
    ) -> Result<SteerOutcome, EngineError> {
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .filter(|h| h.steerable && !h.retiring.load(std::sync::atomic::Ordering::Acquire))
            .map(|h| {
                (
                    h.run_id.clone(),
                    h.runtime_config.harness_id,
                    h.steer_tx.clone(),
                    h.routed_steers.clone(),
                    h.fork_history_sent.clone(),
                    h.retiring.clone(),
                )
            });
        let Some((run_id, harness_id, steer_tx, ledger, history_sent, retiring)) = target else {
            return Ok(SteerOutcome::NotSteerable);
        };
        space_proto::invocation::validate_harness_invocations(prompt, harness_id)
            .map_err(EngineError::Other)?;
        let user_id = message_id.unwrap_or_else(new_id);
        let bootstrap = self.warm_fork_history(chat_id, harness_id, prompt, &history_sent);
        let delivered = bootstrap.as_deref().unwrap_or(prompt);

        let sent_with = self.last_request(chat_id).map(|mut request| {
            request.prompt = prompt.to_string();
            request.attachments = Vec::new();
            Box::new(request)
        });
        let message = SteerMessage {
            prompt: if harness_id == HarnessId::Opencode {
                delivered.to_owned()
            } else {
                space_proto::invocation::harness_prompt(delivered, harness_id)
            },
            message_id: Some(user_id.clone()),
            attachments: Vec::new(),
            config: None,
        };

        let Ok(permit) = steer_tx.reserve().await else {
            return Ok(SteerOutcome::NotSteerable);
        };
        let accepted = self.inner.registry.while_update_clear(harness_id, || {
            let mut pending = lock(&ledger);
            pending.push_back(RoutedSteer {
                prompt: prompt.to_string(),
                message_id: user_id.clone(),
                fork_history: bootstrap.is_some(),
                after_stop: retiring.load(std::sync::atomic::Ordering::Acquire),
                request: sent_with,
            });
            permit.send(message);
        });
        if accepted.is_none() {
            return Ok(SteerOutcome::DeferredByUpdate);
        }
        let handle = self.doc_handle(chat_id)?;
        handle.write_user_message(&user_id, prompt, issued_at.min(now_ms()))?;

        if let Some(request) = self.last_request(chat_id) {
            self.note_turn_start(chat_id, &request.cwd);
        }
        if self.is_live(chat_id, &run_id) {
            if bootstrap.is_some() {
                history_sent.store(true, std::sync::atomic::Ordering::Release);
            }
            self.set_status(chat_id, SessionStatus::Working, false);
            self.inner.note_message(chat_id, prompt);
            return Ok(SteerOutcome::Accepted);
        }

        let reclaimed = {
            let mut ledger = lock(&ledger);
            let before = ledger.len();
            ledger.retain(|s| s.message_id != user_id);
            ledger.len() != before
        };
        if reclaimed {
            return Ok(SteerOutcome::NotSteerable);
        }
        self.inner.note_message(chat_id, prompt);
        Ok(SteerOutcome::Accepted)
    }

    pub fn cancel_sent_messages(&self, chat_id: &str, message_ids: Vec<String>) {
        if message_ids.is_empty() {
            return;
        }
        lock(&self.inner.cancelled_sends)
            .entry(chat_id.to_string())
            .or_default()
            .extend(message_ids);
    }

    pub async fn interrupt(&self, chat_id: &str) -> Result<bool, EngineError> {
        self.note_user_stop(chat_id);
        self.terminate(chat_id).await
    }

    fn note_user_stop(&self, chat_id: &str) {
        *lock(&self.inner.user_stops)
            .entry(chat_id.to_string())
            .or_default() += 1;
        let live = if let Some(run) = lock(&self.inner.runs).get(chat_id) {
            run.shutdown_cut
                .store(false, std::sync::atomic::Ordering::Release);
            true
        } else {
            false
        };
        if live && self.turn_in_flight(chat_id) {
            self.inner.journal.note_user_stop(chat_id);
        }
    }

    pub async fn stop_turn(&self, chat_id: &str) -> Result<bool, EngineError> {
        const STOP_SETTLE: std::time::Duration = std::time::Duration::from_secs(15);
        self.note_user_stop(chat_id);
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .filter(|h| {
                h.stops_turn_in_place && h.started.load(std::sync::atomic::Ordering::Acquire)
            })
            .map(|h| (h.run_id.clone(), h.turn.clone(), h.pending_inputs.clone()));
        let Some((run_id, turn, pending)) = target else {
            return self.terminate(chat_id).await;
        };
        if !self.turn_in_flight(chat_id) {
            return Ok(false);
        }

        let parked: Vec<_> = lock(&pending).drain().map(|(_, tx)| tx).collect();
        for tx in parked {
            let _ = tx.send(Vec::new());
        }
        turn.stop_turn();
        let deadline = tokio::time::Instant::now() + STOP_SETTLE;
        while tokio::time::Instant::now() < deadline {
            if !self.is_live(chat_id, &run_id) || !self.turn_in_flight(chat_id) {
                return Ok(true);
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tracing::warn!(chat = %chat_id, "turn stop did not settle; tearing the runtime down");
        self.terminate(chat_id).await
    }

    pub async fn terminate(&self, chat_id: &str) -> Result<bool, EngineError> {
        let target = lock(&self.inner.runs).get(chat_id).map(|h| {
            (
                h.run_id.clone(),
                h.interrupt_token.clone(),
                h.cancel.clone(),
                h.pending_inputs.clone(),
                h.routed_steers.clone(),
                h.retiring.clone(),
            )
        });
        let Some((run_id, token, cancel, pending, ledger, retiring)) = target else {
            return Ok(false);
        };

        {
            let _order = lock(&ledger);
            retiring.store(true, std::sync::atomic::Ordering::Release);
        }

        let _ = cancel.send(true);

        let parked: Vec<_> = lock(&pending).drain().map(|(_, tx)| tx).collect();
        for tx in parked {
            let _ = tx.send(Vec::new());
        }

        token.cancel();

        for _ in 0..500 {
            if !self.is_live(chat_id, &run_id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok(true)
    }

    pub fn has_run(&self, chat_id: &str) -> bool {
        lock(&self.inner.runs).contains_key(chat_id)
    }

    pub fn inject_event(&self, chat_id: &str, event: AgentEvent) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.engine_tx.send(event).is_ok())
    }

    pub fn respond_input(
        &self,
        chat_id: &str,
        request_id: &str,
        answers: Vec<UserInputAnswer>,
    ) -> Result<bool, EngineError> {
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .map(|h| (h.pending_inputs.clone(), h.engine_tx.clone()));
        let Some((pending, engine_tx)) = target else {
            return Ok(false);
        };
        let Some(resolver) = lock(&pending).remove(request_id) else {
            return Ok(false);
        };
        let _ = resolver.send(answers.clone());
        let _ = engine_tx.send(AgentEvent::InputResolved {
            request_id: request_id.to_string(),
            answers: Some(answers),
        });
        Ok(true)
    }

    pub fn recover_stale(&self) -> Result<usize, EngineError> {
        const MAX_AUTO_RESUME: u32 = 3;
        const RESUME_FRESH_MS: i64 = 12 * 60 * 60 * 1000;

        let mut cut_off: std::collections::BTreeMap<String, Option<i64>> = self
            .inner
            .journal
            .stale_sessions()?
            .into_iter()
            .map(|chat_id| (chat_id, None))
            .collect();
        for (chat_id, at) in self.inner.journal.shutdown_interrupts()? {
            if cut_off.contains_key(&chat_id) || self.inner.ended_by_shutdown(&chat_id) {
                cut_off.entry(chat_id).or_insert(Some(at));
            } else {
                tracing::info!(chat = %chat_id, "shutdown mark over a turn that ended otherwise: ignored");
                self.inner.journal.clear_shutdown_interrupt(&chat_id);
            }
        }
        let mut recovered = 0usize;
        for (chat_id, shutdown_at) in cut_off {
            self.inner.journal.clear_shutdown_interrupt(&chat_id);
            if lock(&self.inner.runs).contains_key(&chat_id) {
                continue;
            }
            let crashed = shutdown_at.is_none();

            let stopped = self.inner.journal.user_stopped(&chat_id);
            self.inner.journal.clear_user_stop(&chat_id);
            let handle = self.doc_handle(&chat_id)?;

            if let Some((session_id, cwd, Some(owner))) =
                self.inner.journal_harness_session(&chat_id)
            {
                self.inner
                    .remember_harness_session(&chat_id, &session_id, &cwd, owner);
            }
            let entries = handle.doc().read_entries().unwrap_or_default();

            let prompt = entries
                .iter()
                .rev()
                .find(|e| e.role == MessageRole::User)
                .and_then(|e| {
                    e.parts.iter().find_map(|p| match p {
                        MessagePart::Text { text, .. } => Some((e.id.clone(), text.clone())),
                        _ => None,
                    })
                });
            let now = now_ms();

            let fresh = match shutdown_at {
                Some(at) => now - at < RESUME_FRESH_MS,
                None => entries
                    .iter()
                    .rev()
                    .find(|e| e.status == Some(MessageStatus::Streaming))
                    .or_else(|| entries.last().filter(|e| e.role == MessageRole::User))
                    .is_some_and(|e| now - e.created_at < RESUME_FRESH_MS),
            };
            let tail = self
                .inner
                .journal
                .events_rev(&chat_id)
                .map(|events| turn_tail(events.map_while(Result::ok).map(|(_, e)| e), !crashed))
                .unwrap_or_default();
            let attempts = self
                .inner
                .journal
                .resume_attempts(&chat_id, now - RESUME_FRESH_MS);
            let request = prompt
                .as_ref()
                .and_then(|(_, text)| self.revival_request(&chat_id, text));
            if fresh && prompt.is_some() && request.is_none() {
                tracing::warn!(chat = %chat_id, "auto-resume skipped: no run config");
            }

            let pickup = match &request {
                Some((_, harness_id))
                    if fresh
                        && !stopped
                        && !(crashed && tail.finished)
                        && prompt
                            .as_ref()
                            .is_some_and(|(_, text)| !native_command(text, *harness_id)) =>
                {
                    if tail.awaiting_input {
                        Pickup::AwaitingAnswer
                    } else if attempts >= MAX_AUTO_RESUME {
                        Pickup::Exhausted
                    } else {
                        Pickup::Resume
                    }
                }
                _ => Pickup::Skip,
            };

            let note = match pickup {
                Pickup::Resume => "Run interrupted by engine restart — resuming".to_owned(),
                Pickup::AwaitingAnswer => "Run interrupted by engine restart while it waited \
                                           for your answer — send a message to continue"
                    .to_owned(),
                Pickup::Exhausted => format!(
                    "Run interrupted by engine restart — not resumed automatically after \
                     {MAX_AUTO_RESUME} tries in a row; send a message to continue"
                ),
                Pickup::Skip => "Run interrupted by engine restart".to_owned(),
            };
            if crashed {
                let done = AgentEvent::Done {
                    status: DoneStatus::Interrupted,
                    result: None,
                    error: Some(note.clone()),
                    session_id: None,
                };
                self.inner.publish(&chat_id, &done);
            }

            let stamped = handle.mark_abandoned_streams(&note)?.len();
            self.inner.set_status_with_completion(
                &chat_id,
                SessionStatus::Idle,
                false,
                None,
                Some(DoneStatus::Interrupted),
            );
            tracing::info!(
                chat = %chat_id,
                stamped,
                crashed,
                ?pickup,
                attempts,
                reached_provider = tail.reached_provider,
                "recovered interrupted session"
            );
            recovered += 1;

            let (Pickup::Resume, Some((user_id, prompt_text)), Some((mut request, harness_id))) =
                (pickup, prompt, request)
            else {
                continue;
            };
            let attempt =
                self.inner
                    .journal
                    .note_resume_attempt(&chat_id, now, now - RESUME_FRESH_MS);

            let continuation = (tail.reached_provider && answered_in(&entries, &user_id))
                .then(|| revival_prompt(&prompt_text));
            lock(&self.inner.revivals).insert(
                chat_id.clone(),
                Revival {
                    message_id: user_id.clone(),
                    continuation,
                },
            );
            request.resume = None;
            request.attachments = Vec::new();
            let sessions = self.clone();
            tokio::spawn(async move {
                let Some(host) = sessions.inner.doc_host() else {
                    return;
                };

                if sessions.has_run(&chat_id) {
                    sessions.inner.drop_revival(&chat_id, &user_id);
                    tracing::info!(chat = %chat_id, "auto-resume skipped: the chat moved on");
                    return;
                }
                match host
                    .dispatch_with_source_context(
                        &sessions,
                        &chat_id,
                        harness_id,
                        request,
                        Some(user_id.clone()),
                    )
                    .await
                {
                    Ok(run_id) if run_id.is_empty() => {}
                    Ok(_) => {
                        tracing::info!(chat = %chat_id, attempt, "auto-resumed interrupted run")
                    }
                    Err(err) => {
                        sessions.inner.drop_revival(&chat_id, &user_id);
                        tracing::warn!(chat = %chat_id, error = %err, "auto-resume dispatch failed")
                    }
                }
            });
        }
        Ok(recovered)
    }

    fn revival_request(&self, chat_id: &str, prompt: &str) -> Option<(RunRequest, HarnessId)> {
        let host = self.inner.doc_host()?;
        let journal = self.inner.journal_harness_session(chat_id);
        let mut request = self
            .last_request(chat_id)
            .or_else(|| host.request_from_chat_row(chat_id, prompt))
            .or_else(|| {
                let (_, cwd, _) = journal.clone()?;
                Some(RunRequest {
                    mcp: None,
                    prompt: String::new(),
                    harness: None,
                    model: None,
                    reasoning: None,
                    model_options: Default::default(),
                    cwd,
                    sandbox: space_proto::SandboxLevel::WorkspaceWrite,
                    auto_approve: false,
                    access: Default::default(),
                    plan: false,
                    attachments: Vec::new(),
                    resume: None,
                    worktree: None,
                    env: Default::default(),
                })
            })?;
        if request.cwd.trim().is_empty() {
            if let Some((_, cwd, _)) = journal {
                if !cwd.trim().is_empty() {
                    request.cwd = cwd;
                }
            }
        }
        request.prompt = prompt.to_owned();
        let harness_id = host.harness_for_request(chat_id, &request);
        Some((request, harness_id))
    }

    pub async fn shutdown(&self) {
        self.inner
            .shutting_down
            .store(true, std::sync::atomic::Ordering::Release);
        self.inner.voice.retire();
        if self
            .inner
            .revive_after_shutdown
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let working: Vec<String> = lock(&self.inner.statuses)
                .values()
                .filter(|session| session.status == SessionStatus::Working)
                .map(|session| session.chat_id.clone())
                .collect();
            let runs = lock(&self.inner.runs);
            for chat_id in working {
                if let Some(run) = runs
                    .get(&chat_id)
                    .filter(|h| !h.retiring.load(std::sync::atomic::Ordering::Acquire))
                {
                    run.shutdown_cut
                        .store(true, std::sync::atomic::Ordering::Release);
                }
            }
        } else {
            let live: Vec<String> = lock(&self.inner.runs).keys().cloned().collect();
            for chat_id in live {
                if self.turn_in_flight(&chat_id) {
                    self.inner.journal.note_user_stop(&chat_id);
                }
            }
        }
        let chats: Vec<String> = lock(&self.inner.runs).keys().cloned().collect();
        for chat_id in chats {
            if let Err(err) = self.terminate(&chat_id).await {
                tracing::warn!(chat = %chat_id, error = %err, "shutdown interrupt failed");
            }
        }
    }

    pub fn forgo_revival(&self) {
        self.inner
            .revive_after_shutdown
            .store(false, std::sync::atomic::Ordering::Release);
    }

    fn is_live(&self, chat_id: &str, run_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.run_id == run_id)
    }

    fn set_status(&self, chat_id: &str, status: SessionStatus, fresh_start: bool) {
        self.inner.set_status(chat_id, status, fresh_start);
    }
}

impl Inner {
    async fn prepare_generated_image(
        &self,
        chat_id: &str,
        event: AgentEvent,
        seen: &mut std::collections::HashSet<String>,
    ) -> Vec<AgentEvent> {
        let mut parents = Vec::new();
        let mut leaf = event;
        while let AgentEvent::Subagent {
            parent_tool_use_id,
            event,
        } = leaf
        {
            parents.push(parent_tool_use_id);
            leaf = *event;
        }
        let events = if let AgentEvent::GeneratedImage { id, path, .. } = leaf {
            let key = std::iter::once(chat_id)
                .chain(parents.iter().map(String::as_str))
                .chain(std::iter::once(id.as_str()))
                .collect::<Vec<_>>()
                .join("\0");
            if seen.contains(&key) {
                return vec![];
            }
            let result = if let Some((uploads, allowed_root)) = self.generated_images.get() {
                let uploads = uploads.clone();
                let root = allowed_root.clone();
                let stable_key = key.clone();
                tokio::task::spawn_blocking(move || {
                    uploads.import_generated_image(std::path::Path::new(&path), &root, &stable_key)
                })
                .await
                .unwrap_or_else(|err| Err(EngineError::Other(err.to_string())))
            } else {
                Err(EngineError::Other(
                    "Generated image intake is not configured".into(),
                ))
            };
            match result {
                Ok(image) => {
                    seen.insert(key);
                    vec![AgentEvent::GeneratedImage {
                        id,
                        path: image.path,
                        name: image.name,
                        mime_type: image.mime_type,
                    }]
                }
                Err(err) => {
                    tracing::warn!(chat = %chat_id, error = %err, "generated image import failed");
                    vec![
                        AgentEvent::ToolResult {
                            id: id.strip_suffix(":image").unwrap_or(&id).into(),
                            is_error: true,
                            output: None,
                            diff: None,
                        },
                        AgentEvent::Error {
                            message: "Generated image unavailable".into(),
                        },
                    ]
                }
            }
        } else {
            vec![leaf]
        };
        events
            .into_iter()
            .map(|mut event| {
                for parent in parents.iter().rev() {
                    event = AgentEvent::Subagent {
                        parent_tool_use_id: parent.clone(),
                        event: Box::new(event),
                    };
                }
                event
            })
            .collect()
    }

    fn publish(&self, chat_id: &str, event: &AgentEvent) -> u64 {
        let seq = match self.journal.append(chat_id, event) {
            Ok(seq) => seq,
            Err(err) => {
                tracing::error!(chat = %chat_id, error = %err, "journal append failed");
                0
            }
        };

        if matches!(event, AgentEvent::Done { .. }) {
            self.journal.clear_user_stop(chat_id);
        }
        if let Some(hub) = lock(&self.hubs).get(chat_id) {
            let _ = hub.send(JournaledEvent {
                seq,
                event: event.clone(),
            });
        }
        seq
    }

    fn touch_session(&self, chat_id: &str) {
        const TOUCH_THROTTLE_MS: i64 = 10_000;
        let now = Utc::now();
        let session = {
            let mut statuses = lock(&self.statuses);
            let Some(entry) = statuses.get_mut(chat_id) else {
                return;
            };
            let age = now
                .signed_duration_since(entry.updated_at)
                .num_milliseconds();
            if age < TOUCH_THROTTLE_MS {
                return;
            }
            entry.updated_at = now;
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            self.sessions_tx.send_replace(list);
            session
        };
        if self.activity_tx.get().is_none()
            && let Some(ws) = self.workspace()
        {
            ws.record_session(&session);
        }
    }

    fn set_status(&self, chat_id: &str, status: SessionStatus, fresh_start: bool) {
        self.set_status_with_completion(chat_id, status, fresh_start, None, None);
    }

    fn set_running_subagents(&self, chat_id: &str, running: usize) {
        let running = u32::try_from(running).unwrap_or(u32::MAX);
        let session = {
            let mut statuses = lock(&self.statuses);
            let Some(entry) = statuses.get_mut(chat_id) else {
                return;
            };
            if entry.running_subagents == running {
                return;
            }
            entry.running_subagents = running;
            entry.updated_at = Utc::now();
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            self.sessions_tx.send_replace(list);
            session
        };
        if self.activity_tx.get().is_none()
            && let Some(ws) = self.workspace()
        {
            ws.record_session(&session);
        }
    }

    fn set_background_tasks(&self, chat_id: &str, tasks: Vec<space_proto::BackgroundTask>) {
        let session = {
            let mut statuses = lock(&self.statuses);
            let Some(entry) = statuses.get_mut(chat_id) else {
                return;
            };
            if entry.background_tasks == tasks {
                return;
            }
            entry.background_tasks = tasks;
            entry.updated_at = Utc::now();
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            self.sessions_tx.send_replace(list);
            session
        };
        if self.activity_tx.get().is_none()
            && let Some(ws) = self.workspace()
        {
            ws.record_session(&session);
        }
    }

    fn has_pending_steers(&self, chat_id: &str, run_id: &str) -> bool {
        lock(&self.runs)
            .get(chat_id)
            .filter(|h| h.run_id == run_id)
            .is_some_and(|h| !lock(&h.routed_steers).is_empty())
    }

    fn set_status_with_completion(
        &self,
        chat_id: &str,
        status: SessionStatus,
        fresh_start: bool,
        completed_turn: Option<String>,
        outcome: Option<DoneStatus>,
    ) {
        let now = Utc::now();
        let session = {
            let mut statuses = lock(&self.statuses);
            let entry = statuses
                .entry(chat_id.to_string())
                .or_insert_with(|| Session {
                    last_completed_turn: None,
                    chat_id: chat_id.to_string(),
                    device_id: self.device_id.clone(),
                    status,
                    started_at: None,
                    updated_at: now,
                    last_turn_outcome: None,
                    terminal_activity: None,
                    running_subagents: 0,
                    background_tasks: Vec::new(),
                });

            let was_active = matches!(
                entry.status,
                SessionStatus::Working | SessionStatus::AwaitingInput
            );
            if let Some(turn) = completed_turn {
                entry.last_completed_turn = Some(turn);
            }
            entry.status = status;
            if let Some(outcome) = outcome {
                entry.last_turn_outcome = Some(space_proto::NativeTurnOutcome {
                    status: outcome,
                    finished_at: now,
                });
            } else if status == SessionStatus::Errored {
                entry.last_turn_outcome = Some(space_proto::NativeTurnOutcome {
                    status: DoneStatus::Errored,
                    finished_at: now,
                });
            } else if status == SessionStatus::Working && (fresh_start || !was_active) {
                entry.last_turn_outcome = None;
            }
            entry.updated_at = now;
            match status {
                SessionStatus::Working if fresh_start || !was_active => {
                    entry.started_at = Some(now);
                }
                SessionStatus::Working | SessionStatus::AwaitingInput => {}
                SessionStatus::Idle | SessionStatus::Errored => {
                    entry.started_at = None;
                }
            }
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));

            self.sessions_tx.send_replace(list);
            session
        };

        if self.activity_tx.get().is_none()
            && let Some(ws) = self.workspace()
        {
            ws.record_session(&session);
        }
    }

    fn doc_host(&self) -> Option<DocHost> {
        lock(&self.doc_host).clone()
    }

    fn continues_with_sent_message(&self, chat_id: &str) -> bool {
        self.doc_host()
            .and_then(|host| host.open(chat_id).ok())
            .is_some_and(|handle| handle.continues_with_sent_message())
    }

    fn side_chats_only(&self, chat_id: &str, harness_id: HarnessId) -> bool {
        !self.registry.native_subagents(harness_id)
            && self.workspace().is_none_or(|ws| {
                !ws.parent_unknown(chat_id)
                    && !ws
                        .chat(chat_id)
                        .ok()
                        .flatten()
                        .is_some_and(|chat| chat.parent_chat_id.is_some())
            })
    }

    fn space_mcp(&self, chat_id: &str, side_chats_only: bool) -> Option<space_proto::McpServer> {
        let port = self.ipc_port.load(std::sync::atomic::Ordering::Relaxed);
        if port == 0 {
            return None;
        }
        let command = std::env::current_exe().ok()?.to_str()?.to_owned();
        let mut env: std::collections::BTreeMap<String, String> = [
            ("SPACE_IPC_PORT".to_owned(), port.to_string()),
            ("SPACE_CHAT_ID".to_owned(), chat_id.to_owned()),
            ("SPACE_DEVICE_ID".to_owned(), self.device_id.clone()),
        ]
        .into_iter()
        .collect();
        if side_chats_only {
            env.insert(
                space_proto::McpServer::SIDE_CHATS_ONLY_ENV.to_owned(),
                "1".to_owned(),
            );
        }
        if let Some(path) = lock(&self.ipc_token_file)
            .as_ref()
            .and_then(|path| path.to_str())
        {
            env.insert(
                space_rpc::ipc_auth::TOKEN_FILE_ENV.to_owned(),
                path.to_owned(),
            );
        }
        Some(space_proto::McpServer {
            name: "space".into(),
            command,
            args: vec!["mcp".into()],
            env,
        })
    }

    fn workspace(&self) -> Option<crate::workspace_host::WorkspaceHost> {
        self.doc_host().and_then(|host| host.workspace().cloned())
    }

    fn note_message(&self, chat_id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(ws) = self.workspace() {
            ws.note_message(chat_id, text);
        }
    }

    fn remember_harness_session(
        &self,
        chat_id: &str,
        session_id: &str,
        cwd: &str,
        harness: HarnessId,
    ) {
        if session_id.is_empty() {
            return;
        }
        lock(&self.harness_sessions).insert(
            chat_id.to_string(),
            HarnessSessionRef {
                session_id: session_id.to_string(),
                cwd: cwd.to_string(),
                harness: Some(harness),
            },
        );
        if let Some(ws) = self.workspace() {
            ws.set_chat_harness_session(chat_id, session_id, cwd, Some(harness));
        }
    }

    fn resume_for(&self, chat_id: &str, cwd: &str, harness: HarnessId) -> Option<String> {
        let cwd_ok = |session_cwd: &str| session_cwd_matches(session_cwd, cwd);
        if let Some(known) = lock(&self.harness_sessions).get(chat_id).cloned()
            && let Some(owner) = known.harness
        {
            return (!known.session_id.is_empty() && cwd_ok(&known.cwd) && owner == harness)
                .then_some(known.session_id);
        }
        if let Some(ws) = self.workspace()
            && let Some(stored) = ws.chat_harness_session(chat_id)
        {
            if stored.session_id.is_empty() {
                return None;
            }

            let owner = stored.harness.or_else(|| {
                let (id, session_cwd, owner) = self.journal_harness_session(chat_id)?;
                let owner = owner?;
                self.remember_harness_session(chat_id, &id, &session_cwd, owner);
                Some(owner)
            });
            let cwd_ok_row = cwd_ok(stored.cwd.as_deref().unwrap_or(""));
            if let Some(owner) = owner {
                lock(&self.harness_sessions).insert(
                    chat_id.to_string(),
                    HarnessSessionRef {
                        session_id: stored.session_id.clone(),
                        cwd: stored.cwd.clone().unwrap_or_default(),
                        harness: Some(owner),
                    },
                );
            }

            return (cwd_ok_row && owner.is_none_or(|owner| owner == harness))
                .then_some(stored.session_id);
        }
        let (session_id, session_cwd, owner) = self.journal_harness_session(chat_id)?;

        if let Some(owner) = owner {
            self.remember_harness_session(chat_id, &session_id, &session_cwd, owner);
        }
        (cwd_ok(&session_cwd) && owner.is_none_or(|owner| owner == harness)).then_some(session_id)
    }

    fn owned_session(&self, chat_id: &str) -> Option<HarnessSessionRef> {
        if let Some(known) = lock(&self.harness_sessions).get(chat_id).cloned()
            && known.harness.is_some()
        {
            return Some(known);
        }
        if let Some(ws) = self.workspace()
            && let Some(stored) = ws.chat_harness_session(chat_id)
        {
            if stored.session_id.is_empty() {
                return None;
            }
            let harness = stored
                .harness
                .or_else(|| self.journal_harness_session(chat_id)?.2)?;
            return Some(HarnessSessionRef {
                session_id: stored.session_id,
                cwd: stored.cwd.unwrap_or_default(),
                harness: Some(harness),
            });
        }
        let (session_id, cwd, harness) = self.journal_harness_session(chat_id)?;
        Some(HarnessSessionRef {
            session_id,
            cwd,
            harness: Some(harness?),
        })
    }

    fn own_provider_session(doc: &SessionDoc, harness: HarnessId, cwd: &str) -> Option<String> {
        if !doc.provider_switched() {
            return None;
        }
        doc.provider_session(harness.as_str())
            .filter(|mark| !mark.session_id.is_empty() && session_cwd_matches(&mark.cwd, cwd))
            .map(|mark| mark.session_id)
    }

    fn note_provider_session(
        doc: &SessionDoc,
        harness: HarnessId,
        session_id: &str,
        cwd: &str,
        through: Option<&str>,
    ) {
        if session_id.is_empty() || !doc.provider_switched() {
            return;
        }
        let entries = doc.read_entries().unwrap_or_default();
        let position = |id: &str| entries.iter().position(|entry| entry.id == id);
        let seen = match through {
            Some(id) => position(id).map(|_| id.to_owned()),
            None => entries.last().map(|entry| entry.id.clone()),
        };
        let previous = doc
            .provider_session(harness.as_str())
            .filter(|mark| mark.session_id == session_id);
        let seen = match (previous.and_then(|mark| mark.seen), seen) {
            (Some(old), Some(new)) if position(&old) > position(&new) => Some(old),
            (old, new) => new.or(old),
        };
        let mark = space_doc::ProviderSessionMark {
            session_id: session_id.to_owned(),
            cwd: cwd.to_owned(),
            seen,
        };
        if let Err(err) = doc.set_provider_session(harness.as_str(), &mark) {
            tracing::warn!(error = %err, "provider session record write failed");
        }
    }

    fn journal_harness_session(
        &self,
        chat_id: &str,
    ) -> Option<(String, String, Option<HarnessId>)> {
        let warn = |err: crate::run_journal::JournalError| {
            tracing::warn!(chat = %chat_id, error = %err, "journal scan for harness session failed");
        };
        let events = match self.journal.events_rev(chat_id) {
            Ok(events) => events,
            Err(err) => {
                warn(err);
                return None;
            }
        };

        let mut done_id: Option<String> = None;
        for item in events {
            let (seq, event) = match item {
                Ok(item) => item,
                Err(err) => {
                    warn(err);
                    return None;
                }
            };
            if seq == 0 {
                continue;
            }
            match event {
                AgentEvent::SessionStarted {
                    session_id,
                    cwd,
                    harness,
                    ..
                } => {
                    if let Some(id) = done_id {
                        return Some((id, cwd, Some(harness)));
                    }
                    if !session_id.is_empty() {
                        return Some((session_id, cwd, Some(harness)));
                    }
                }
                AgentEvent::Done {
                    session_id: Some(session_id),
                    ..
                } if done_id.is_none() && !session_id.is_empty() => {
                    done_id = Some(session_id);
                }
                _ => {}
            }
        }
        done_id.map(|id| (id, String::new(), None))
    }

    fn mark_shutdown_cut(&self, chat_id: &str, run_id: &str) -> bool {
        let cut = self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
            && lock(&self.runs).get(chat_id).is_some_and(|h| {
                h.run_id == run_id && h.shutdown_cut.load(std::sync::atomic::Ordering::Acquire)
            });
        if cut {
            self.journal.note_shutdown_interrupt(chat_id, now_ms());
        }
        cut
    }

    fn resume_was_rejected(&self, chat_id: &str, session_id: &str) -> bool {
        lock(&self.rejected_resumes)
            .get(chat_id)
            .is_some_and(|ids| ids.contains(session_id))
    }

    fn reject_resume(
        &self,
        chat_id: &str,
        session_id: Option<&str>,
        harness: HarnessId,
        cwd: &str,
    ) {
        lock(&self.harness_sessions).insert(
            chat_id.to_string(),
            HarnessSessionRef {
                session_id: String::new(),
                cwd: cwd.to_string(),
                harness: Some(harness),
            },
        );
        if let Some(id) = session_id.filter(|id| !id.is_empty()) {
            lock(&self.rejected_resumes)
                .entry(chat_id.to_string())
                .or_default()
                .insert(id.to_string());
        }
        lock(&self.fresh_start_notices).insert(chat_id.to_string());
    }

    fn ended_by_shutdown(&self, chat_id: &str) -> bool {
        let Ok(events) = self.journal.events_rev(chat_id) else {
            return false;
        };
        events
            .map_while(Result::ok)
            .find_map(|(_, event)| match event {
                AgentEvent::Done { status, error, .. } => Some((status, error)),
                _ => None,
            })
            .is_some_and(|(status, error)| {
                status == DoneStatus::Interrupted && error.as_deref() == Some(SHUTDOWN_NOTE)
            })
    }

    fn reviving(&self, chat_id: &str, message_id: &str) -> bool {
        lock(&self.revivals)
            .get(chat_id)
            .is_some_and(|revival| revival.message_id == message_id)
    }

    fn user_stop_count(&self, chat_id: &str) -> u64 {
        lock(&self.user_stops).get(chat_id).copied().unwrap_or(0)
    }

    fn abandon_retry(&self, chat_id: &str, cut_by_shutdown: bool) {
        let cut = cut_by_shutdown
            && self
                .revive_after_shutdown
                .load(std::sync::atomic::Ordering::Acquire);
        if cut {
            self.journal.note_shutdown_interrupt(chat_id, now_ms());
        }
        lock(&self.fresh_start_notices).remove(chat_id);
        self.publish(
            chat_id,
            &AgentEvent::Done {
                status: DoneStatus::Interrupted,
                result: None,
                error: cut.then(|| SHUTDOWN_NOTE.into()),
                session_id: None,
            },
        );
        self.set_status_with_completion(
            chat_id,
            SessionStatus::Idle,
            false,
            None,
            Some(DoneStatus::Interrupted),
        );
    }

    fn drop_revival(&self, chat_id: &str, message_id: &str) {
        let mut revivals = lock(&self.revivals);
        if revivals
            .get(chat_id)
            .is_some_and(|revival| revival.message_id == message_id)
        {
            revivals.remove(chat_id);
        }
    }

    fn remove_run(&self, chat_id: &str, run_id: &str) {
        let mut runs = lock(&self.runs);
        if runs.get(chat_id).is_some_and(|h| h.run_id == run_id) {
            runs.remove(chat_id);
        }
    }
}

#[derive(Clone, Copy)]
enum ProviderSession<'a> {
    Fresh,

    Continued(Option<&'a str>),
}

fn note_fork_history_session(doc: &SessionDoc, carried: bool, session_id: &str) {
    if carried && !session_id.is_empty() {
        let _ = doc.set_fork_history_session(session_id);
    }
}

fn session_cwd_matches(session_cwd: &str, cwd: &str) -> bool {
    session_cwd.is_empty()
        || session_cwd == cwd
        || std::fs::canonicalize(session_cwd)
            .is_ok_and(|a| std::fs::canonicalize(cwd).is_ok_and(|b| a == b))
}

const HISTORY_REPLAY_CHARS: usize = 80_000;

const HISTORY_MESSAGE_CHARS: usize = 8_000;

const HISTORY_TOOL_OUTPUT_CHARS: usize = 600;

fn clip_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}… [truncated]", &text[..cut]),
        None => text.to_owned(),
    }
}

impl Inner {
    fn note_provider_switch(&self, chat_id: &str, harness_id: HarnessId, doc: &ChatDocHandle) {
        let entries = doc.doc().read_entries().unwrap_or_default();
        let owned = || self.owned_session(chat_id);
        let previous = match crate::doc_host::latest_switch(&entries) {
            Some(to) => to,
            None => owned().and_then(|known| known.harness),
        };
        let Some(previous) = previous else {
            return;
        };
        if previous == harness_id {
            return;
        }
        if !doc.doc().provider_switched()
            && let Some(known) = owned().filter(|known| known.harness == Some(previous))
            && !known.session_id.is_empty()
            && let Err(err) = doc.doc().set_provider_session(
                previous.as_str(),
                &space_doc::ProviderSessionMark {
                    session_id: known.session_id,
                    cwd: known.cwd,

                    seen: entries
                        .iter()
                        .rposition(|entry| entry.role != space_doc::MessageRole::User)
                        .map(|ix| entries[ix].id.clone()),
                },
            )
        {
            tracing::warn!(chat = %chat_id, error = %err, "provider session record write failed");
        }
        let label = |id: HarnessId| {
            self.registry
                .descriptors()
                .into_iter()
                .find(|d| d.id == id)
                .map_or_else(|| id.as_str().to_owned(), |d| d.name)
        };
        match doc.write_provider_switch(
            (previous, &label(previous)),
            (harness_id, &label(harness_id)),
            now_ms(),
        ) {
            Ok(true) => tracing::info!(
                chat = %chat_id,
                from = previous.as_str(),
                to = harness_id.as_str(),
                "chat switched provider"
            ),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "provider switch marker write failed");
            }
        }
    }

    fn fork_history_prompt(
        &self,
        chat_id: &str,
        doc: &SessionDoc,
        harness_id: HarnessId,
        prompt: &str,
        current: Option<&str>,
        provider: ProviderSession<'_>,
    ) -> Option<String> {
        let side_chat = self
            .workspace()
            .and_then(|ws| ws.chat(chat_id).ok().flatten())
            .is_some_and(|chat| chat.parent_chat_id.is_some());
        let switched = doc.provider_switched();
        if native_command(prompt, harness_id) || !(side_chat || switched) {
            return None;
        }
        let mut entries = doc.read_entries().unwrap_or_default();

        let watermark = match provider {
            ProviderSession::Continued(session) if switched => doc
                .provider_session(harness_id.as_str())
                .filter(|mark| session.is_none_or(|id| id == mark.session_id))
                .map(|mark| mark.seen),
            _ => None,
        };
        if let Some(seen) = &watermark {
            let start = seen
                .as_deref()
                .and_then(|seen| entries.iter().position(|entry| entry.id == seen))
                .map_or(0, |ix| ix + 1);
            entries.drain(..start);
        }
        entries.retain(|entry| Some(entry.id.as_str()) != current);
        let end = match provider {
            ProviderSession::Fresh => entries.len(),
            ProviderSession::Continued(_) if watermark.is_some() => entries.len(),
            ProviderSession::Continued(session) => {
                let delivered = doc.fork_history_session();
                if session.is_some() && delivered.as_deref() == session {
                    return None;
                }
                entries.iter().rposition(|entry| {
                    entry.parts.iter().any(|part| {
                        matches!(
                            part,
                            space_doc::MessagePart::Fork { .. }
                                | space_doc::MessagePart::Switch { .. }
                        )
                    })
                })?
            }
        };
        let history: Vec<_> = entries[..end]
            .iter()
            .map(|entry| {
                let text = entry
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        space_doc::MessagePart::Text { text, .. } => Some(text.clone()),
                        space_doc::MessagePart::Tool { call, output, .. } => Some(format!(
                            "Tool: {}\n{}",
                            serde_json::to_string(call).unwrap_or_default(),
                            clip_chars(
                                output.as_deref().unwrap_or_default(),
                                HISTORY_TOOL_OUTPUT_CHARS
                            )
                        )),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (entry.role, clip_chars(&text, HISTORY_MESSAGE_CHARS))
            })
            .filter(|(_, text)| !text.is_empty())
            .map(|(role, text)| serde_json::json!({ "role": role, "text": text }))
            .collect();

        let mut budget = HISTORY_REPLAY_CHARS;
        let mut kept = history
            .iter()
            .rev()
            .take_while(|message| {
                let cost = message.to_string().len();
                let fits = cost <= budget;
                budget = budget.saturating_sub(cost);
                fits
            })
            .count();

        kept = kept.max(1.min(history.len()));
        let omitted = history.len() - kept;
        let history = &history[omitted..];
        if history.is_empty() {
            return None;
        }
        let intro = if watermark.is_some() {
            "While you were away, this conversation continued with a different AI provider. The messages you missed are below; answer the final request as the continuation of the whole conversation. Tool calls listed below ran on the other provider — do not assume their state is still live."
        } else if switched {
            "This conversation was started with a different AI provider and you are now taking over. The earlier messages are below as context; answer the final request as the continuation of that conversation. Tool calls listed below ran on the previous provider — do not assume their state is still live."
        } else {
            "Continue this side conversation using the following prior conversation as context."
        };
        let omitted_note = if omitted > 0 {
            format!("({omitted} earlier messages omitted for length.)\n")
        } else {
            String::new()
        };
        Some(format!(
            "{intro}\n{omitted_note}<conversation>\n{}\n</conversation>\n\n{}",
            serde_json::to_string(history).unwrap_or_default(),
            prompt
        ))
    }
}

fn native_command(prompt: &str, harness: HarnessId) -> bool {
    use space_proto::invocation::{self, Invocation};
    let selected = invocation::invocation_links(prompt)
        .into_iter()
        .next()
        .is_some_and(|(range, selection)| {
            prompt[..range.start]
                .trim_matches([' ', '\t', '\r', '\n'])
                .is_empty()
                && match selection {
                    Invocation::Command { .. } => true,
                    Invocation::Skill {
                        command: Some(command),
                        ..
                    } => command.harness == harness,
                    Invocation::Skill { .. } => false,
                }
        });
    if selected {
        return true;
    }
    let delivered = if harness == HarnessId::Codex {
        invocation::invocation_prompt(prompt)
    } else {
        invocation::harness_prompt(prompt, harness)
    };
    invocation::leading_command(&delivered)
        .is_some_and(|(name, _)| invocation::valid_skill_command_name(name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pickup {
    Resume,

    AwaitingAnswer,

    Exhausted,

    Skip,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct TurnTail {
    reached_provider: bool,

    awaiting_input: bool,

    finished: bool,
}

fn turn_tail(events: impl Iterator<Item = AgentEvent>, closed: bool) -> TurnTail {
    let mut tail = TurnTail {
        finished: true,
        ..TurnTail::default()
    };
    let mut answered = std::collections::HashSet::new();
    for (ix, event) in events.enumerate() {
        match event {
            AgentEvent::Done { .. } if ix == 0 && closed => continue,
            AgentEvent::Done { .. } => break,
            AgentEvent::Subagent { .. } => continue,
            AgentEvent::InputResolved { request_id, .. } => {
                answered.insert(request_id);
            }
            AgentEvent::InputRequested { request_id, .. } => {
                tail.reached_provider = true;
                tail.awaiting_input |= !answered.contains(&request_id);
            }
            AgentEvent::TextDelta { text } | AgentEvent::ReasoningDelta { text } => {
                tail.reached_provider |= !text.trim().is_empty();
            }
            AgentEvent::ToolCall { .. }
            | AgentEvent::ToolResult { .. }
            | AgentEvent::GeneratedImage { .. }
            | AgentEvent::Visual { .. }
            | AgentEvent::AssistantMessageCompleted { .. }
            | AgentEvent::Steered { .. } => tail.reached_provider = true,
            _ => {}
        }
        tail.finished = false;
    }
    tail
}

fn answered_in(entries: &[SessionMessageEntry], user_id: &str) -> bool {
    entries
        .iter()
        .skip_while(|entry| entry.id != user_id)
        .skip(1)
        .any(|entry| {
            entry.role == MessageRole::Assistant
                && entry.parts.iter().any(|part| match part {
                    MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } => {
                        !text.trim().is_empty()
                    }
                    MessagePart::Tool { .. } | MessagePart::Input { .. } => true,
                    _ => false,
                })
        })
}

fn revival_prompt(original: &str) -> String {
    format!(
        "Your previous turn was cut off before it finished (Space restarted). Continue \
         where you left off. Anything you already completed, such as edits, commands or \
         commits, is done: check before repeating it. The request is below for \
         reference; if it is not in your history yet, handle it now.\n\n\
         <request>\n{original}\n</request>"
    )
}

const SHUTDOWN_NOTE: &str = "Run interrupted by engine shutdown";

const FRESH_START_NOTICE: &str = "The provider no longer has this chat's earlier session, \
                                  so this reply starts a new one";

const SPAWN_RETRY_DELAYS: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(250),
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(3),
];

fn transient_start_failure(err: &space_harness::HarnessError, cli_just_replaced: bool) -> bool {
    use std::io::ErrorKind;
    let space_harness::HarnessError::Io(err) = err else {
        return false;
    };
    match err.kind() {
        ErrorKind::PermissionDenied => cli_just_replaced,
        ErrorKind::ResourceBusy
        | ErrorKind::ExecutableFileBusy
        | ErrorKind::WouldBlock
        | ErrorKind::Interrupted => true,

        _ => cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33)),
    }
}

const CLI_REPLACED_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

fn cli_replaced_recently(harness: &dyn Harness) -> bool {
    harness
        .executable_path()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age < CLI_REPLACED_WINDOW)
}

fn resume_rejected(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "no conversation found",
        "conversation not found",
        "session not found",
        "thread not found",
    ]
    .iter()
    .any(|phrase| error.contains(phrase))
}

fn is_active(session: &Session) -> bool {
    matches!(
        session.status,
        SessionStatus::Working | SessionStatus::AwaitingInput
    )
}

pub(crate) fn subagent_doc_id(chat_id: &str, tool_use_id: &str) -> String {
    let clean = tool_use_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let budget = 128usize.saturating_sub(chat_id.len() + "--sub--".len());
    if clean && !tool_use_id.is_empty() && tool_use_id.len() <= budget {
        return format!("{chat_id}--sub--{tool_use_id}");
    }
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(tool_use_id.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    format!("{chat_id}--sub--{hex}")
}

fn is_chat_spawn(id: &str, folded: &[MessagePart], doc: &SessionDoc) -> bool {
    folded.iter().any(|p| {
        matches!(p, MessagePart::Tool { id: part, call, .. }
            if part == id && call.is_subagent_spawn())
    }) || doc.has_subagent_spawn(id)
}

#[cfg(test)]
thread_local! {

    static FLUSH_TICKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct SubagentSink {
    doc_id: String,
    doc: crate::doc_host::DocWriter,
    entry_id: String,
    started_at: i64,
    entry_index: Option<usize>,
    written: Vec<MessagePart>,
    folded: Vec<MessagePart>,
    dirty: bool,
}

impl SubagentSink {
    fn flush(&mut self, device_id: &str) {
        if !self.dirty {
            return;
        }

        self.dirty = false;
        if self.folded.is_empty() {
            return;
        }
        let rendered = render_parts(&self.folded);
        let result = match self.entry_index {
            Some(ix) => {
                let mut w = SegmentWriter::resume(&self.doc, ix, std::mem::take(&mut self.written));
                let r = w.sync(&rendered);
                let (ix, written) = w.into_state();
                self.entry_index = Some(ix);
                self.written = written;
                r
            }
            None => {
                match SegmentWriter::begin(&self.doc, &self.entry_id, device_id, self.started_at) {
                    Ok(mut w) => {
                        let r = w.sync(&rendered);
                        let (ix, written) = w.into_state();
                        self.entry_index = Some(ix);
                        self.written = written;
                        r
                    }
                    Err(e) => Err(e),
                }
            }
        };
        if let Err(err) = result {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent sink flush failed");
        }
    }

    fn push_user(&mut self, device_id: &str, text: &str) {
        let rendered = render_parts(&self.folded);
        let closed = match self.entry_index.take() {
            Some(ix) => SegmentWriter::resume(&self.doc, ix, std::mem::take(&mut self.written))
                .finish(&rendered, MessageStatus::Complete),
            None if !self.folded.is_empty() => {
                match SegmentWriter::begin(&self.doc, &self.entry_id, device_id, self.started_at) {
                    Ok(w) => w.finish(&rendered, MessageStatus::Complete),
                    Err(e) => Err(e),
                }
            }
            None => Ok(()),
        };
        if let Err(err) = closed {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent segment close failed");
        }
        let entry = SessionMessageEntry {
            id: new_id(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.to_owned(),
            }],
            created_at: now_ms(),
            device_id: device_id.to_owned(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        };
        if let Err(err) = self.doc.push_message(&entry) {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent steer write failed");
        }
        self.entry_id = new_id();
        self.started_at = now_ms();
        self.written = Vec::new();
        self.folded = Vec::new();
        self.dirty = false;
    }

    fn finish(mut self, device_id: &str, status: MessageStatus) -> Option<String> {
        let rendered = render_parts(&self.folded);
        let finished = match self.entry_index {
            Some(ix) => SegmentWriter::resume(&self.doc, ix, std::mem::take(&mut self.written))
                .finish(&rendered, status),
            None if !self.folded.is_empty() => {
                match SegmentWriter::begin(&self.doc, &self.entry_id, device_id, self.started_at) {
                    Ok(w) => w.finish(&rendered, status),
                    Err(e) => Err(e),
                }
            }
            None => Ok(()),
        };
        if let Err(err) = finished {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent sink finish failed");
        }
        let entries = space_doc::join_continuation_entries(self.doc.read_entries().ok()?);
        serde_json::to_string(&entries).ok()
    }
}

fn subagent_chip_update(event: &AgentEvent) -> Option<&'static str> {
    match event {
        AgentEvent::Done { status, .. } => Some(match status {
            DoneStatus::Errored => "failed",
            _ => "done",
        }),
        _ => Some("running"),
    }
}

fn render_parts(parts: &[MessagePart]) -> Vec<MessagePart> {
    parts
        .iter()
        .map(|part| match part {
            MessagePart::Tool {
                id,
                call,
                is_error,
                resolved,
                output,
                diff,
                output_ref,
                output_bytes,
                diff_ref,
                diff_stats,
                subagent_ref,
                subagent_status,
                subagent_tail,
            } => MessagePart::Tool {
                id: id.clone(),
                call: sanitize_tool_call(call),
                is_error: *is_error,
                resolved: *resolved,

                output: output.clone(),
                diff: diff.clone(),
                output_ref: output_ref.clone(),
                output_bytes: *output_bytes,
                diff_ref: diff_ref.clone(),
                diff_stats: diff_stats.clone(),
                subagent_ref: subagent_ref.clone(),
                subagent_status: *subagent_status,
                subagent_tail: subagent_tail.clone(),
            },
            other => other.clone(),
        })
        .collect()
}

fn folded_text(parts: &[MessagePart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sync_segment<'a>(
    doc: &'a SessionDoc,
    writer: &mut Option<SegmentWriter<'a>>,
    entry_id: &str,
    device_id: &str,
    started_at: i64,
    folded: &[MessagePart],
) -> Result<(), DocError> {
    if folded.is_empty() {
        return Ok(());
    }
    let rendered = render_parts(folded);
    if writer.is_none() {
        *writer = Some(SegmentWriter::begin(doc, entry_id, device_id, started_at)?);
    }
    if let Some(w) = writer.as_mut() {
        w.sync(&rendered)?;
    }
    Ok(())
}

fn finish_segment<'a>(
    doc: &'a SessionDoc,
    writer: Option<SegmentWriter<'a>>,
    entry_id: &str,
    device_id: &str,
    started_at: i64,
    folded: &[MessagePart],
    status: MessageStatus,
) -> Result<(), DocError> {
    let rendered = render_parts(folded);
    match writer {
        Some(w) => w.finish(&rendered, status),
        None if !folded.is_empty() => {
            SegmentWriter::begin(doc, entry_id, device_id, started_at)?.finish(&rendered, status)
        }
        None => Ok(()),
    }
}

struct RunResumeState {
    idle: bool,
    voice_active: Arc<VoiceActivity>,
    user_message_id: String,
    resume_injected: bool,
    startup_retry: bool,

    spawn_attempt: u8,

    revival: Option<Revival>,

    stops_seen: u64,
    fork_history_sent: Arc<std::sync::atomic::AtomicBool>,

    started: Arc<std::sync::atomic::AtomicBool>,
}

fn cursor_unstarted_history(
    doc: &SessionDoc,
    current_id: &str,
    prompt: &str,
    has_session: bool,
) -> Result<String, DocError> {
    let prompt = space_proto::invocation::harness_prompt(prompt, HarnessId::Cursor);
    let entries = doc.read_entries()?;
    let preceding: Vec<_> = entries
        .iter()
        .take_while(|entry| entry.id != current_id)
        .collect();

    let after = if has_session {
        preceding
            .iter()
            .rposition(|entry| {
                entry.role == MessageRole::Assistant
                    && entry.parts.iter().any(|part| match part {
                        MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } => {
                            !text.is_empty()
                        }
                        MessagePart::Tool { .. } | MessagePart::Input { .. } => true,
                        _ => false,
                    })
            })
            .map_or(0, |i| i + 1)
    } else {
        0
    };
    let previous: Vec<String> = preceding
        .iter()
        .skip(after)
        .filter(|entry| entry.role == MessageRole::User)
        .map(|entry| {
            entry
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|text| !text.is_empty())
        .map(|text| space_proto::invocation::harness_prompt(&text, HarnessId::Cursor))
        .collect();
    if previous.is_empty() {
        return Ok(prompt);
    }
    Ok(format!(
        "The preceding user messages may not have reached a Cursor checkpoint before startup stopped. Retain this JSON as conversation history; do not rerun prior tools or side effects. Respond to the current message.\n{}",
        serde_json::json!({"previousUserMessages": previous, "currentUserMessage": prompt})
    ))
}

fn record_turn_usage(
    inner: &Inner,
    chat_id: &str,
    harness: HarnessId,
    model: Option<&str>,
    turn_usage: &mut Option<(u64, u64)>,
) {
    let Some((input, output)) = turn_usage.take() else {
        return;
    };
    let Some(usage) = inner.usage.get() else {
        return;
    };
    if let Err(err) = usage.record(harness, model, chat_id, now_ms(), input, output) {
        tracing::warn!(chat = %chat_id, error = %err, "usage record failed");
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive_run(
    inner: Arc<Inner>,
    chat_id: String,
    run_id: String,
    harness: Arc<dyn Harness>,
    mut request: RunRequest,
    doc: crate::doc_host::DocWriter,
    mut controls: RunControls,
    mut engine_rx: mpsc::UnboundedReceiver<AgentEvent>,
    mut cancel_rx: watch::Receiver<bool>,
    resume_state: RunResumeState,
    turn: TurnControl,
    side_chats_only: bool,
) {
    let device_id = inner.device_id.clone();

    let harness_id = harness.id();
    let user_prompt = request.prompt.clone();
    let run_cwd = request.cwd.clone();
    let resumed_session = request.resume.clone();

    let usage_model = request.model.clone();
    if request.resume.is_none() {
        let _ = doc.clear_context_usage();
    }

    let mut retry_request = Some(RunRequest {
        resume: None,
        ..request.clone()
    });

    if request.mcp.is_none() {
        request.mcp = inner.space_mcp(&chat_id, side_chats_only);
    }

    if let Some(continuation) = resume_state
        .revival
        .as_ref()
        .and_then(|revival| revival.continuation.clone())
    {
        request.prompt = continuation;
    }

    let mut carried_history = false;

    let mut run_session: Option<(String, String)> = None;
    let provider = match request.resume.as_deref() {
        None => ProviderSession::Fresh,
        resumed => ProviderSession::Continued(resumed),
    };
    if !resume_state.idle
        && let Some(prompt) = inner.fork_history_prompt(
            &chat_id,
            &doc,
            harness_id,
            &request.prompt,
            Some(&resume_state.user_message_id),
            provider,
        )
    {
        request.prompt = prompt;
        carried_history = true;
        resume_state
            .fork_history_sent
            .store(true, std::sync::atomic::Ordering::Release);
    }

    let doc_ref: &SessionDoc = &doc;
    let mut folded: Vec<MessagePart> = Vec::new();

    let mut seen_tools: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_images = std::collections::HashSet::new();

    let mut turn_usage: Option<(u64, u64)> = None;
    for entry in doc_ref.read_entries().unwrap_or_default() {
        for part in entry.parts {
            if let MessagePart::Image { id, .. } = part {
                seen_images.insert(format!("{chat_id}\0{id}"));
                if let Some(tool_id) = id.strip_suffix(":image") {
                    seen_tools.insert(tool_id.to_owned());
                }
            }
        }
    }
    let mut prepared_events = std::collections::VecDeque::new();

    if !resume_state.idle
        && resumed_session.is_none()
        && lock(&inner.fresh_start_notices).remove(&chat_id)
    {
        prepared_events.push_back(AgentEvent::Error {
            message: FRESH_START_NOTICE.into(),
        });
    }
    let mut entry_id = new_id();
    let mut segment_started = now_ms();
    let mut writer: Option<SegmentWriter<'_>> = None;

    let prepared = if harness_id == HarnessId::Cursor {
        cursor_unstarted_history(
            &doc,
            &resume_state.user_message_id,
            &request.prompt,
            request.resume.is_some(),
        )
        .map(|prompt| request.prompt = prompt)
        .map_err(|e| space_harness::HarnessError::Protocol(e.to_string()))
    } else {
        Ok(())
    };

    let mut _execution_lease = None;
    let started = match prepared {
        Ok(()) => {
            let lease = tokio::select! {
                biased;
                _ = controls.interrupt.cancelled() => None,
                lease = inner.registry.execution_lease(harness_id) => Some(Arc::new(lease)),
            };
            if let Some(lease) = lease {
                _execution_lease = Some(lease.clone());
                controls.execution_lease = Some(lease);
                if let Some(listener) = inner.turn_listener.get() {
                    listener(&chat_id, &request.cwd);
                }
                let mut wire_request = request;
                if !matches!(harness_id, HarnessId::Cursor | HarnessId::Opencode) {
                    wire_request.prompt =
                        space_proto::invocation::harness_prompt(&wire_request.prompt, harness_id);
                }

                wire_request.env.insert(
                    space_proto::ORIGIN_ENV.into(),
                    space_proto::chat_origin(&chat_id),
                );

                match inner
                    .registry
                    .prepare_run(harness_id, &mut wire_request)
                    .await
                {
                    Ok(()) if resume_state.idle => harness.start_idle(wire_request, controls).await,
                    Ok(()) => harness.run(wire_request, controls).await,
                    Err(message) => Err(space_harness::HarnessError::NotSignedIn(message)),
                }
            } else {
                Ok(futures::stream::once(async {
                    Ok(AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    })
                })
                .boxed())
            }
        }
        Err(error) => Err(error),
    };

    let cli_just_replaced = match &started {
        Err(space_harness::HarnessError::Io(err))
            if err.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            let harness = harness.clone();
            tokio::task::spawn_blocking(move || cli_replaced_recently(harness.as_ref()))
                .await
                .unwrap_or(false)
        }
        _ => false,
    };
    let mut stream = match started {
        Ok(stream) => {
            resume_state
                .started
                .store(true, std::sync::atomic::Ordering::Release);
            stream
        }

        Err(err)
            if !resume_state.idle
                && usize::from(resume_state.spawn_attempt) < SPAWN_RETRY_DELAYS.len()
                && transient_start_failure(&err, cli_just_replaced) =>
        {
            let delay = SPAWN_RETRY_DELAYS[usize::from(resume_state.spawn_attempt)];
            tracing::warn!(
                chat = %chat_id,
                harness = ?harness_id,
                error = %err,
                attempt = resume_state.spawn_attempt + 1,
                delay_ms = delay.as_millis() as u64,
                "run failed to start; retrying (transient)"
            );
            let stopped = *cancel_rx.borrow()
                || tokio::select! {
                    _ = tokio::time::sleep(delay) => false,

                    _ = cancel_rx.changed() => true,
                }
                || inner
                    .shutting_down
                    .load(std::sync::atomic::Ordering::Acquire);

            if writer.is_some()
                && let Err(err) = finish_segment(
                    doc_ref,
                    writer.take(),
                    &entry_id,
                    &device_id,
                    segment_started,
                    &folded,
                    if stopped {
                        MessageStatus::Aborted
                    } else {
                        MessageStatus::Complete
                    },
                )
            {
                tracing::warn!(chat = %chat_id, error = %err, "setup entry finish failed");
            }
            let ours = lock(&inner.runs)
                .get(&chat_id)
                .is_some_and(|h| h.run_id == run_id);
            if !ours {
                return;
            }

            let cut = stopped && inner.mark_shutdown_cut(&chat_id, &run_id);
            inner.remove_run(&chat_id, &run_id);
            if stopped {
                inner.publish(
                    &chat_id,
                    &AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: cut.then(|| SHUTDOWN_NOTE.into()),
                        session_id: None,
                    },
                );
                inner.set_status_with_completion(
                    &chat_id,
                    SessionStatus::Idle,
                    false,
                    None,
                    Some(DoneStatus::Interrupted),
                );
                return;
            }
            let Some(retry) = retry_request.take() else {
                return;
            };
            if let Some(revival) = resume_state.revival.clone() {
                lock(&inner.revivals).insert(chat_id.clone(), revival);
            }
            let engine = SessionsEngine {
                inner: inner.clone(),
            };
            let message_id = resume_state.user_message_id.clone();
            let startup_retry = resume_state.startup_retry;
            let attempt = resume_state.spawn_attempt + 1;
            let stops_seen = resume_state.stops_seen;
            tokio::spawn(async move {
                if let Err(err) = engine
                    .dispatch_with(
                        &chat_id,
                        harness_id,
                        retry,
                        Some(message_id),
                        startup_retry,
                        attempt,
                        Some(stops_seen),
                    )
                    .await
                {
                    tracing::error!(chat = %chat_id, error = %err, "start retry dispatch failed");
                    engine
                        .inner
                        .set_status(&chat_id, SessionStatus::Errored, false);
                }
            });
            return;
        }
        Err(err) => {
            let message = err.to_string();
            tracing::warn!(chat = %chat_id, harness = ?harness_id, error = %message, "run failed to start");

            let mut parts = std::mem::take(&mut folded);
            parts.push(MessagePart::Error {
                id: "e0".into(),
                message: message.clone(),
            });
            let started_at = if writer.is_some() {
                segment_started
            } else {
                now_ms()
            };
            if let Err(err) = finish_segment(
                doc_ref,
                writer.take(),
                &entry_id,
                &device_id,
                started_at,
                &parts,
                MessageStatus::Complete,
            ) {
                tracing::warn!(chat = %chat_id, error = %err, "start failure entry failed");
            }
            inner.publish(
                &chat_id,
                &AgentEvent::Error {
                    message: message.clone(),
                },
            );
            inner.publish(
                &chat_id,
                &AgentEvent::Done {
                    status: DoneStatus::Errored,
                    result: None,
                    error: Some(message),
                    session_id: None,
                },
            );
            inner.remove_run(&chat_id, &run_id);
            inner.set_status(&chat_id, SessionStatus::Errored, false);
            return;
        }
    };

    let mut dirty = false;
    let mut flush_at = tokio::time::Instant::now();

    let mut interrupt_deadline: Option<tokio::time::Instant> = None;
    let mut interrupted = false;
    let mut saw_session_started = false;

    let mut live_heartbeat = tokio::time::interval(std::time::Duration::from_secs(15));
    live_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut background_processes = turn.watch_background_processes();

    let session_idle = std::env::var("SPACE_SESSION_IDLE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or(std::time::Duration::from_secs(
            if space_proto::voice::is_orchestrator_chat(&chat_id) {
                5 * 60
            } else {
                30 * 60
            },
        ));

    let subagent_silence = session_idle * 8;
    let mut idle_since: Option<tokio::time::Instant> =
        resume_state.idle.then(tokio::time::Instant::now);

    let mut reap_deferred_until: Option<tokio::time::Instant> = None;

    let mut held_for_background = false;
    let steerable = harness.supports_steering();
    let stops_turn_in_place = steerable && harness.stops_turn_in_place();

    let deterministic_turn_end = harness.deterministic_turn_end();
    let authoritative_prompt_end = harness.authoritative_prompt_end();
    let quiesce_after: Option<std::time::Duration> = match std::env::var("SPACE_TURN_QUIESCE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        Some(0) => None,
        Some(ms) => Some(std::time::Duration::from_millis(ms)),
        None if deterministic_turn_end => None,
        None => Some(std::time::Duration::from_secs(120)),
    };
    let mut last_stream_activity = tokio::time::Instant::now();

    let self_quiesce_after: Option<std::time::Duration> =
        match std::env::var("SPACE_SELF_TURN_QUIESCE_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            Some(0) => None,
            Some(ms) => Some(std::time::Duration::from_millis(ms)),
            None => Some(std::time::Duration::from_secs(20)),
        };
    let mut self_continued_turn = false;

    let mut settled_subagents: std::collections::HashSet<String> = std::collections::HashSet::new();

    let mut foreign_subagents: std::collections::HashSet<String> = std::collections::HashSet::new();

    let mut subagents: std::collections::HashMap<String, SubagentSink> =
        std::collections::HashMap::new();

    let mut last_subagent_activity: Option<tokio::time::Instant> = None;

    let mut final_completed_turn = None;
    let mut final_outcome = None;
    let final_status = loop {
        let event: AgentEvent = if let Some(event) = prepared_events.pop_front() {
            event
        } else {
            let raw_event = tokio::select! {
                biased;
                changed = cancel_rx.changed(), if !interrupted => {
                    let _ = changed;
                    interrupted = true;
                    interrupt_deadline = Some(
                        tokio::time::Instant::now() + std::time::Duration::from_secs(3),
                    );
                    continue;
                }
                _ = tokio::time::sleep_until(
                    interrupt_deadline.unwrap_or_else(tokio::time::Instant::now)
                ), if interrupt_deadline.is_some() => AgentEvent::Done {
                    status: DoneStatus::Interrupted,
                    result: None,
                    error: None,
                    session_id: None,
                },
                _ = live_heartbeat.tick() => {
                    inner.touch_session(&chat_id);
                    continue;
                }
                Ok(()) = background_processes.changed() => {
                    let tasks = background_processes.borrow_and_update().clone();
                    inner.set_background_tasks(&chat_id, tasks);
                    continue;
                }

                _ = resume_state.voice_active.ended.notified() => {
                    if idle_since.is_some() {
                        idle_since = Some(tokio::time::Instant::now());
                    }
                    continue;
                }

                _ = tokio::time::sleep_until(tokio::time::Instant::now()),
                    if idle_since.is_some()
                        && !resume_state.voice_active.live()
                        && inner.registry.update_pending(harness_id)
                        && !turn.background_live()
                        && (subagents.is_empty()
                            || last_subagent_activity.is_none_or(|at| at.elapsed() >= subagent_silence)) =>
                {
                    if let Some(token) = lock(&inner.runs)
                        .get(&chat_id)
                        .filter(|h| h.run_id == run_id)
                        .map(|h| h.interrupt_token.clone())
                    {
                        token.cancel();
                    }
                    break SessionStatus::Idle;
                }

                _ = tokio::time::sleep_until(
                    {
                        let window = if subagents.is_empty() { session_idle } else { subagent_silence };
                        let base = idle_since
                            .map(|at| at.max(last_subagent_activity.unwrap_or(at)) + window);
                        match (base, reap_deferred_until) {
                            (Some(base), Some(deferred)) => base.max(deferred),
                            (base, deferred) => base.or(deferred).unwrap_or_else(tokio::time::Instant::now),
                        }
                    }
                ), if idle_since.is_some() && !resume_state.voice_active.live() => {

                    if resume_state.voice_active.live() {
                        continue;
                    }

                    if turn.background_live() {
                        tracing::info!(chat = %chat_id, "idle reaper deferred: the agent reports background work");
                        reap_deferred_until = Some(tokio::time::Instant::now() + session_idle);
                        held_for_background = true;
                        continue;
                    }
                    if std::mem::take(&mut held_for_background) {

                        reap_deferred_until = Some(tokio::time::Instant::now() + session_idle);
                        continue;
                    }
                    tracing::info!(
                        chat = %chat_id,
                        live_subagents = subagents.len(),
                        "reaping idle persistent session"
                    );
                    if let Some(token) = lock(&inner.runs)
                        .get(&chat_id)
                        .filter(|h| h.run_id == run_id)
                        .map(|h| h.interrupt_token.clone())
                    {
                        token.cancel();
                    }
                    break SessionStatus::Idle;
                }

                Some(event) = engine_rx.recv() => {
                    prepared_events.push_back(event);
                    continue;
                }
                next = stream.next() => match next {
                    Some(Ok(event)) => event,

                    Some(Err(err)) if idle_since.is_some() => {
                        tracing::warn!(chat = %chat_id, error = %err, "parked session child died; ending clean");
                        break SessionStatus::Idle;
                    }
                    Some(Err(err)) => AgentEvent::Done {
                        status: DoneStatus::Errored,
                        result: None,
                        error: Some(err.to_string()),
                        session_id: None,
                    },
                    None if interrupted => AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    },

                    None if idle_since.is_some() => break SessionStatus::Idle,
                    None => AgentEvent::Done {
                        status: DoneStatus::Errored,
                        result: None,
                        error: Some("harness stream ended without Done".into()),
                        session_id: None,
                    },
                },
                _ = tokio::time::sleep_until(flush_at), if dirty || subagents.values().any(|s| s.dirty) => {
                    #[cfg(test)]
                    FLUSH_TICKS.with(|t| t.set(t.get() + 1));

                    if dirty {
                        if let Err(err) = sync_segment(
                            doc_ref, &mut writer, &entry_id, &device_id, segment_started, &folded,
                        ) {
                            tracing::warn!(chat = %chat_id, error = %err, "segment sync failed");
                        }
                        dirty = false;
                    }
                    for sink in subagents.values_mut() {
                        sink.flush(&device_id);
                    }
                    continue;
                }

                _ = tokio::time::sleep_until({
                    let mut window = quiesce_after.unwrap_or_default();
                    if self_continued_turn && let Some(short) = self_quiesce_after {
                        window = window.min(short);
                    }
                    last_stream_activity + window
                }), if quiesce_after.is_some()
                    && (self_continued_turn || !authoritative_prompt_end)
                    && idle_since.is_none()
                    && !interrupted
                    && steerable
                    && !folded.iter().any(|p| match p {
                        MessagePart::Tool { id, resolved: false, .. } => {
                            id != space_proto::LIVE_PLAN_TOOL_ID
                        }
                        MessagePart::Input { resolved: false, .. } => true,
                        _ => false,
                    }) =>
                {
                    tracing::warn!(
                        chat = %chat_id,
                        quiet_ms = quiesce_after.unwrap_or_default().as_millis() as u64,
                        "turn quiesced: stream silent after completed output with no \
                         turn-end; parking (suspected missing harness Done)"
                    );

                    let completed_turn = ((!folded.is_empty() || writer.is_some())
                        && !inner.has_pending_steers(&chat_id, &run_id)
                        && !inner.continues_with_sent_message(&chat_id))
                        .then(|| entry_id.clone());
                    if !folded.is_empty() || writer.is_some() {
                        if let Err(err) = finish_segment(
                            doc_ref,
                            writer.take(),
                            &entry_id,
                            &device_id,
                            segment_started,
                            &folded,
                            MessageStatus::Complete,
                        ) {
                            tracing::warn!(chat = %chat_id, error = %err, "quiesce segment finish failed");
                        }
                        inner.note_message(&chat_id, &folded_text(&folded));
                    }
                    folded.clear();
                    dirty = false;
                    entry_id = new_id();
                    segment_started = now_ms();
                    idle_since = Some(tokio::time::Instant::now());
                    reap_deferred_until = None;
                    self_continued_turn = false;
                    inner.set_status_with_completion(
                        &chat_id, SessionStatus::Idle, false, completed_turn, Some(DoneStatus::Completed),
                    );
                    continue;
                }
            };

            prepared_events.extend(
                inner
                    .prepare_generated_image(&chat_id, raw_event, &mut seen_images)
                    .await,
            );
            let Some(event) = prepared_events.pop_front() else {
                continue;
            };
            event
        };

        if let AgentEvent::Subagent {
            parent_tool_use_id,
            event: sub_event,
        } = &event
        {
            inner.publish(&chat_id, &event);
            last_subagent_activity = Some(tokio::time::Instant::now());

            if !subagents.is_empty() {
                inner.touch_session(&chat_id);
            }
            let is_steer = matches!(
                sub_event.as_ref(),
                AgentEvent::UserMessage { .. } | AgentEvent::Steered { .. }
            );
            if is_steer {
                settled_subagents.remove(parent_tool_use_id);
            } else if settled_subagents.contains(parent_tool_use_id)
                && !subagents.contains_key(parent_tool_use_id)
            {
                continue;
            }
            let sub_id = subagent_doc_id(&chat_id, parent_tool_use_id);
            let chip_streaming = folded
                .iter()
                .any(|p| matches!(p, MessagePart::Tool { id, .. } if id == parent_tool_use_id));
            let sink_known = subagents.contains_key(parent_tool_use_id);

            let done_only = !sink_known && matches!(sub_event.as_ref(), AgentEvent::Done { .. });
            let opens_sink =
                !sink_known && !done_only && !foreign_subagents.contains(parent_tool_use_id) && {
                    let spawn = is_chat_spawn(parent_tool_use_id, &folded, doc_ref);
                    if !spawn {
                        foreign_subagents.insert(parent_tool_use_id.clone());
                    }
                    spawn
                };
            if chip_streaming {
                if !sink_known && !done_only {
                    for p in folded.iter_mut() {
                        if let MessagePart::Tool {
                            id,
                            call,
                            subagent_ref,
                            ..
                        } = p
                            && id == parent_tool_use_id
                            && call.is_subagent_spawn()
                        {
                            *subagent_ref = Some(sub_id.clone());
                        }
                    }
                }
                space_doc::fold_event_into_parts(&mut folded, &event);
                if !dirty {
                    dirty = true;
                    flush_at = tokio::time::Instant::now()
                        + std::time::Duration::from_millis(STREAM_COMMIT_MS);
                }
            }

            if opens_sink {
                let opened = inner.doc_host().and_then(|host| match host.open(&sub_id) {
                    Ok(handle) => Some(handle.writer()),
                    Err(err) => {
                        tracing::warn!(doc = %sub_id, error = %err, "subagent doc open failed (chip-only)");
                        None
                    }
                });
                if let Some(sub_doc) = opened {
                    subagents.insert(
                        parent_tool_use_id.clone(),
                        SubagentSink {
                            doc_id: sub_id.clone(),
                            doc: sub_doc,
                            entry_id: new_id(),
                            started_at: now_ms(),
                            entry_index: None,
                            written: Vec::new(),
                            folded: Vec::new(),
                            dirty: false,
                        },
                    );
                    inner.set_running_subagents(&chat_id, subagents.len());
                    if !chip_streaming {
                        let _ = doc_ref.update_subagent_chip(
                            parent_tool_use_id,
                            Some(&sub_id),
                            Some("running"),
                            None,
                        );
                    }
                }
            }
            let done = matches!(sub_event.as_ref(), AgentEvent::Done { .. });
            if done {
                settled_subagents.insert(parent_tool_use_id.clone());
                if !chip_streaming {
                    let _ = doc_ref.update_subagent_chip(
                        parent_tool_use_id,
                        None,
                        subagent_chip_update(sub_event),
                        None,
                    );
                }
            }
            if let Some(sink) = subagents.get_mut(parent_tool_use_id) {
                if let AgentEvent::UserMessage { text } = sub_event.as_ref() {
                    sink.push_user(&device_id, text);
                    continue;
                }
                let was_clean = !sink.dirty;
                space_doc::fold_event_into_parts(&mut sink.folded, sub_event);
                sink.dirty = true;

                if was_clean && !dirty && flush_at <= tokio::time::Instant::now() {
                    flush_at = tokio::time::Instant::now()
                        + std::time::Duration::from_millis(STREAM_COMMIT_MS);
                }
                if done {
                    let status = match sub_event.as_ref() {
                        AgentEvent::Done {
                            status: DoneStatus::Errored,
                            ..
                        } => MessageStatus::Complete,
                        AgentEvent::Done {
                            status: DoneStatus::Interrupted,
                            ..
                        } => MessageStatus::Aborted,
                        _ => MessageStatus::Complete,
                    };
                    let sink = subagents.remove(parent_tool_use_id).expect("checked");
                    inner.set_running_subagents(&chat_id, subagents.len());
                    let _ = sink.finish(&device_id, status);
                }
            }
            continue;
        }

        inner.touch_session(&chat_id);
        last_stream_activity = tokio::time::Instant::now();

        if let AgentEvent::InputRequested { request_id, .. } = &event {
            let pending = lock(&inner.runs)
                .get(&chat_id)
                .map(|h| h.pending_inputs.clone());
            let known = pending.is_some_and(|p| lock(&p).contains_key(request_id));
            if !known {
                tracing::warn!(
                    chat = %chat_id,
                    request = %request_id,
                    "dropping harness-emitted InputRequested (unknown id; \
                     the engine input bridge owns this lifecycle)"
                );
                continue;
            }
        }

        if let AgentEvent::PlanUsage {
            windows,
            plan_label,
        } = &event
        {
            let credential = lock(&inner.runs)
                .get(&chat_id)
                .and_then(|h| h.credential.clone());
            if let Some(credential) = credential {
                inner
                    .registry
                    .record_plan_usage(harness_id, &credential, windows.clone(), plan_label.clone())
                    .await;
            }
            continue;
        }

        if let AgentEvent::ContextUsage { tokens, window } = &event {
            if let Err(err) = doc_ref.update_context_usage(*tokens, *window) {
                tracing::warn!(%chat_id, error = %err, "context usage write failed");
            }
            continue;
        }

        if idle_since.is_none()
            && let AgentEvent::Usage {
                input_tokens,
                output_tokens,
            } = &event
        {
            turn_usage = Some((*input_tokens, *output_tokens));
        }

        let turn_was_active = idle_since.is_none();
        const RESUME_GATE: std::time::Duration = std::time::Duration::from_secs(1);
        if idle_since.is_some() {
            let self_continued = idle_since
                .is_some_and(|parked_at| parked_at.elapsed() >= RESUME_GATE)
                && (matches!(
                    &event,
                    AgentEvent::TextDelta { text } if !text.is_empty()
                ) || matches!(
                    &event,
                    AgentEvent::ToolCall { id, .. }
                        if id == space_proto::LIVE_PLAN_TOOL_ID || !seen_tools.contains(id)
                ));
            if self_continued {
                tracing::info!(
                    chat = %chat_id,
                    "parked session resumed by self-continued agent output"
                );
                idle_since = None;
                self_continued_turn = true;

                entry_id = new_id();
                segment_started = now_ms();
                inner.set_status(&chat_id, SessionStatus::Working, true);
            } else {
                match &event {
                    AgentEvent::SessionStarted { .. }
                        if resume_state.idle && !saw_session_started => {}
                    AgentEvent::Steered { .. } => {
                        idle_since = None;
                        inner.set_status(&chat_id, SessionStatus::Working, true);
                    }
                    AgentEvent::Done { .. } => {
                        idle_since = None;
                    }

                    AgentEvent::InputRequested { request_id, .. } => {
                        let resolver = lock(&inner.runs)
                            .get(&chat_id)
                            .and_then(|h| lock(&h.pending_inputs).remove(request_id));
                        if let Some(tx) = resolver {
                            let _ = tx.send(Vec::new());
                        }
                        tracing::debug!(chat = %chat_id, "parked session: post-turn input request auto-declined");
                        continue;
                    }

                    AgentEvent::InputResolved { .. } => continue,
                    _ => continue,
                }
            }
        }

        if matches!(&event, AgentEvent::ReasoningDelta { text } if text.is_empty()) {
            continue;
        }

        let in_segment = |folded: &[MessagePart], id: &str| {
            folded
                .iter()
                .any(|p| matches!(p, MessagePart::Tool { id: pid, .. } if pid == id))
        };
        match &event {
            AgentEvent::ToolCall { id, .. } if id == space_proto::LIVE_PLAN_TOOL_ID => {}
            AgentEvent::ToolResult { id, .. } if id == space_proto::LIVE_PLAN_TOOL_ID => {}
            AgentEvent::ToolCall { id, .. } => {
                if !in_segment(&folded, id) && seen_tools.contains(id) {
                    continue;
                }
                seen_tools.insert(id.clone());

                foreign_subagents.remove(id);
            }
            AgentEvent::ToolResult { id, .. }
                if !in_segment(&folded, id) && seen_tools.contains(id) =>
            {
                continue;
            }
            _ => {}
        }

        if resume_state.resume_injected
            && !resume_state.idle
            && !resume_state.startup_retry
            && !saw_session_started
            && folded.is_empty()
            && !interrupted
            && matches!(
                &event,
                AgentEvent::Done {
                    status: DoneStatus::Errored,
                    ..
                }
            )
            && let Some(retry) = retry_request.take()
        {
            let rejected = matches!(
                &event,
                AgentEvent::Done { error: Some(error), .. } if resume_rejected(error)
            );
            if rejected {
                tracing::warn!(
                    chat = %chat_id,
                    "provider no longer has the resumed session; retrying once in a fresh one"
                );
                inner.reject_resume(&chat_id, resumed_session.as_deref(), harness_id, &run_cwd);
            } else {
                tracing::warn!(
                    chat = %chat_id,
                    "run died before session start; retrying once (resume kept)"
                );

                if let Some(revival) = resume_state.revival.clone() {
                    lock(&inner.revivals).insert(chat_id.clone(), revival);
                }
            }
            inner.remove_run(&chat_id, &run_id);
            let engine = SessionsEngine {
                inner: inner.clone(),
            };
            let chat = chat_id.clone();
            let message_id = resume_state.user_message_id.clone();
            let stops_seen = resume_state.stops_seen;
            tokio::spawn(async move {
                if let Err(err) = engine
                    .dispatch_with(
                        &chat,
                        harness_id,
                        retry,
                        Some(message_id),
                        true,
                        0,
                        Some(stops_seen),
                    )
                    .await
                {
                    tracing::error!(chat = %chat, error = %err, "startup-crash retry dispatch failed");

                    engine
                        .inner
                        .set_status(&chat, SessionStatus::Errored, false);
                }
            });
            return;
        }

        let event = match event {
            AgentEvent::Done {
                status: status @ (DoneStatus::Interrupted | DoneStatus::Errored),
                result,
                error,
                session_id,
            } if interrupted && turn_was_active && inner.mark_shutdown_cut(&chat_id, &run_id) => {
                if let Some(error) = error.filter(|_| status == DoneStatus::Errored) {
                    tracing::info!(chat = %chat_id, %error, "a turn the shutdown cut off ended with an error");
                }
                AgentEvent::Done {
                    status: DoneStatus::Interrupted,
                    result,
                    error: Some(SHUTDOWN_NOTE.into()),
                    session_id,
                }
            }
            event => event,
        };

        if let AgentEvent::Steered {
            next_assistant_message_id,
            ..
        } = &event
        {
            inner.publish(&chat_id, &event);

            self_continued_turn = false;
            if let Err(err) = finish_segment(
                doc_ref,
                writer.take(),
                &entry_id,
                &device_id,
                segment_started,
                &folded,
                MessageStatus::Complete,
            ) {
                tracing::warn!(chat = %chat_id, error = %err, "segment finish failed");
            }
            inner.note_message(&chat_id, &folded_text(&folded));
            folded.clear();
            dirty = false;
            entry_id = next_assistant_message_id.clone().unwrap_or_else(new_id);
            segment_started = now_ms();

            inner.set_status(&chat_id, SessionStatus::Working, true);

            let confirmed = lock(&inner.runs)
                .get(&chat_id)
                .filter(|h| h.run_id == run_id)
                .and_then(|h| lock(&h.routed_steers).pop_front());

            if confirmed.is_some_and(|steer| steer.fork_history)
                && let Some(session) = lock(&inner.harness_sessions)
                    .get(&chat_id)
                    .map(|known| known.session_id.clone())
                    .filter(|id| !id.is_empty())
            {
                let _ = doc.set_fork_history_session(&session);
            }
            continue;
        }

        match &event {
            AgentEvent::SessionStarted {
                session_id, cwd, ..
            } => {
                saw_session_started = true;

                inner.remember_harness_session(&chat_id, session_id, cwd, harness_id);
                note_fork_history_session(&doc, carried_history, session_id);

                if !resume_state.idle {
                    Inner::note_provider_session(
                        &doc,
                        harness_id,
                        session_id,
                        cwd,
                        Some(&resume_state.user_message_id),
                    );
                }
                run_session = Some((session_id.clone(), cwd.clone()));
            }
            AgentEvent::Done {
                session_id: Some(session_id),
                ..
            } => {
                inner.remember_harness_session(&chat_id, session_id, &run_cwd, harness_id);
                note_fork_history_session(&doc, carried_history, session_id);
                let cwd = run_session
                    .take()
                    .filter(|(started, _)| started == session_id)
                    .map_or_else(|| run_cwd.clone(), |(_, cwd)| cwd);
                run_session = Some((session_id.clone(), cwd));
            }
            AgentEvent::InputRequested { .. } => {
                inner.set_status(&chat_id, SessionStatus::AwaitingInput, false);
            }
            AgentEvent::InputResolved { .. } => {
                inner.set_status(&chat_id, SessionStatus::Working, false);
            }
            _ => {}
        }

        inner.publish(&chat_id, &event);

        let skip_fold = matches!(&event, AgentEvent::SessionStarted { .. }) && !folded.is_empty();
        if !skip_fold {
            fold_event_into_parts(&mut folded, &event);
        }

        if let AgentEvent::Done { status, .. } = &event {
            record_turn_usage(
                &inner,
                &chat_id,
                harness_id,
                usage_model.as_deref(),
                &mut turn_usage,
            );

            let pending = lock(&inner.runs)
                .get(&chat_id)
                .filter(|h| h.run_id == run_id)
                .map(|h| h.pending_inputs.clone());
            if let Some(pending) = pending {
                for (_, tx) in lock(&pending).drain() {
                    let _ = tx.send(Vec::new());
                }
            }
            let message_status = match status {
                DoneStatus::Interrupted => MessageStatus::Aborted,
                DoneStatus::Completed | DoneStatus::Errored => MessageStatus::Complete,
            };

            for part in folded.iter_mut() {
                if let MessagePart::Input {
                    resolved, answers, ..
                } = part
                {
                    if !*resolved {
                        *answers = Some(Vec::new());
                    }
                    *resolved = true;
                }
            }

            let nothing_streamed = writer.is_none() && folded.is_empty();
            if !nothing_streamed {
                if let Err(err) = finish_segment(
                    doc_ref,
                    writer.take(),
                    &entry_id,
                    &device_id,
                    segment_started,
                    &folded,
                    message_status,
                ) {
                    tracing::warn!(chat = %chat_id, error = %err, "final segment finish failed");
                }
                inner.note_message(&chat_id, &folded_text(&folded));
            }

            if let Some((session_id, cwd)) = &run_session {
                Inner::note_provider_session(&doc, harness_id, session_id, cwd, None);
            }
            if *status == DoneStatus::Completed {
                inner.journal.clear_resume_attempts(&chat_id);
            }

            if *status == DoneStatus::Completed
                && let Some(titles) = inner.titles.get()
            {
                titles.maybe_generate(&chat_id, harness_id, &user_prompt, &run_cwd);
            }

            let stopped_in_place =
                *status == DoneStatus::Interrupted && stops_turn_in_place && !interrupted;
            if stopped_in_place
                && let Some(ledger) = lock(&inner.runs)
                    .get(&chat_id)
                    .filter(|h| h.run_id == run_id)
                    .map(|h| h.routed_steers.clone())
            {
                lock(&ledger).clear();
            }

            let pending_steer = inner.has_pending_steers(&chat_id, &run_id);
            let completed_turn = (*status == DoneStatus::Completed
                && !interrupted
                && turn_was_active
                && !pending_steer
                && !inner.continues_with_sent_message(&chat_id))
            .then(|| entry_id.clone());

            if (*status == DoneStatus::Completed || stopped_in_place)
                && steerable
                && !interrupted
                && !inner.registry.update_pending(harness_id)
            {
                folded.clear();
                dirty = false;
                entry_id = new_id();
                segment_started = now_ms();

                saw_session_started = true;
                idle_since = Some(tokio::time::Instant::now());
                reap_deferred_until = None;
                self_continued_turn = false;

                inner.set_status_with_completion(
                    &chat_id,
                    if pending_steer {
                        SessionStatus::Working
                    } else {
                        SessionStatus::Idle
                    },
                    false,
                    completed_turn,
                    (!pending_steer && turn_was_active).then_some(*status),
                );
                continue;
            }
            final_completed_turn = completed_turn;

            final_outcome = turn_was_active.then_some(*status);
            break match status {
                DoneStatus::Errored => SessionStatus::Errored,
                _ => SessionStatus::Idle,
            };
        }

        if !folded.is_empty() && !dirty {
            dirty = true;
            flush_at =
                tokio::time::Instant::now() + std::time::Duration::from_millis(STREAM_COMMIT_MS);
        }
    };

    record_turn_usage(
        &inner,
        &chat_id,
        harness_id,
        usage_model.as_deref(),
        &mut turn_usage,
    );
    for (parent_id, sink) in subagents.drain() {
        let _ = doc_ref.update_subagent_chip(&parent_id, None, Some("failed"), None);
        let _ = sink.finish(&device_id, MessageStatus::Aborted);
    }
    inner.set_running_subagents(&chat_id, 0);

    inner.set_background_tasks(&chat_id, Vec::new());

    let orphans: Vec<RoutedSteer> = lock(&inner.runs)
        .get(&chat_id)
        .filter(|h| h.run_id == run_id)
        .map(|h| std::mem::take(&mut *lock(&h.routed_steers)).into())
        .unwrap_or_default();
    inner.remove_run(&chat_id, &run_id);
    inner.set_status_with_completion(
        &chat_id,
        final_status,
        false,
        final_completed_turn,
        final_outcome,
    );

    let orphans: Vec<RoutedSteer> = if inner
        .shutting_down
        .load(std::sync::atomic::Ordering::Acquire)
    {
        Vec::new()
    } else if interrupted {
        orphans.into_iter().filter(|s| s.after_stop).collect()
    } else {
        orphans
    };
    if !orphans.is_empty() {
        let engine = SessionsEngine {
            inner: inner.clone(),
        };
        let chat = chat_id.clone();
        tokio::spawn(async move {
            for steer in orphans {
                let Some(mut request) = steer
                    .request
                    .map(|request| *request)
                    .or_else(|| engine.last_request(&chat))
                else {
                    tracing::warn!(chat = %chat, "orphaned steer lost: no run config to re-dispatch");
                    break;
                };
                request.prompt = steer.prompt.clone();
                request.resume = None;
                tracing::info!(chat = %chat, "re-dispatching steer orphaned by a dying run");
                let Some(host) = engine.inner.doc_host() else {
                    tracing::warn!(chat = %chat, "orphaned steer lost: doc host unavailable");
                    break;
                };
                if let Err(err) = host
                    .dispatch_with_source_context(
                        &engine,
                        &chat,
                        harness_id,
                        request,
                        Some(steer.message_id.clone()),
                    )
                    .await
                {
                    tracing::warn!(chat = %chat, error = %err, "orphaned steer re-dispatch failed");
                    engine
                        .inner
                        .set_status(&chat, SessionStatus::Errored, false);
                    break;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_recovery_converts_rich_messages_before_json_encoding() {
        let doc = space_doc::SessionDoc::init("cursor-rich-recovery").unwrap();
        let skill = space_proto::invocation::Invocation::Skill {
            name: "review \"quoted\"".into(),
            path: "/repo/quoted \"path\"/SKILL.md".into(),
            command: None,
        }
        .link();
        let previous = format!("Previous {skill}\nSecond line with \\ and \"quotes\"");
        doc.push_message(&space_doc::SessionMessageEntry {
            id: "u1".into(),
            role: space_doc::MessageRole::User,
            parts: vec![space_doc::MessagePart::Text {
                id: "u1-text".into(),
                text: previous.clone(),
            }],
            created_at: 0,
            device_id: "test".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        })
        .unwrap();
        let current = format!("Current {skill}\nKeep **Markdown**");
        let delivered = super::cursor_unstarted_history(&doc, "u2", &current, false).unwrap();
        let (_, json) = delivered.split_once('\n').unwrap();
        let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(
            parsed["currentUserMessage"],
            space_proto::invocation::harness_prompt(&current, space_proto::HarnessId::Cursor)
        );
        assert_eq!(
            parsed["previousUserMessages"][0],
            space_proto::invocation::harness_prompt(&previous, space_proto::HarnessId::Cursor)
        );
    }

    #[test]
    fn cursor_without_a_session_id_retains_only_preceding_user_messages() {
        let doc = space_doc::SessionDoc::init("cursor-unstarted").unwrap();
        for (id, role, text) in [
            (
                "u1",
                space_doc::MessageRole::User,
                "first interrupted request",
            ),
            ("a1", space_doc::MessageRole::Assistant, "partial output"),
            ("u2", space_doc::MessageRole::User, "current request"),
            ("u3", space_doc::MessageRole::User, "future pending request"),
        ] {
            doc.push_message(&space_doc::SessionMessageEntry {
                id: id.into(),
                role,
                parts: vec![space_doc::MessagePart::Text {
                    id: format!("{id}-text"),
                    text: text.into(),
                }],
                created_at: 0,
                device_id: "test".into(),
                status: None,
                continuation_of: None,
                duration_ms: None,
            })
            .unwrap();
        }
        assert_eq!(
            super::cursor_unstarted_history(&doc, "u1", "first interrupted request", false)
                .unwrap(),
            "first interrupted request"
        );
        let prompt = super::cursor_unstarted_history(&doc, "u2", "current request", false).unwrap();
        assert!(prompt.contains("first interrupted request"));
        assert!(prompt.contains("current request"));
        assert!(!prompt.contains("partial output"));
        assert!(!prompt.contains("future pending request"));
        assert!(prompt.contains("do not rerun prior tools or side effects"));
        assert_eq!(
            super::cursor_unstarted_history(&doc, "u2", "current request", true).unwrap(),
            "current request",
            "content from the preceding turn is already in the native session"
        );
        assert!(
            super::cursor_unstarted_history(&doc, "u3", "future pending request", true)
                .unwrap()
                .contains("current request"),
            "an unacknowledged prompt after an older checkpoint must survive"
        );
        assert_eq!(doc.read_entries().unwrap().len(), 4);
    }

    use space_proto::{HarnessId, RunRequest, SandboxLevel};

    #[tokio::test]
    async fn generated_image_failure_is_sanitized_even_inside_subagents() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionsEngine::new(
            "host".into(),
            Arc::new(RunJournal::open(dir.path().join("journals")).unwrap()),
            Arc::new(HarnessRegistry::new()),
        );
        let source = "/outside/private/source.png";
        let event = AgentEvent::Subagent {
            parent_tool_use_id: "child".into(),
            event: Box::new(AgentEvent::GeneratedImage {
                id: "i:image".into(),
                path: source.into(),
                name: "secret".into(),
                mime_type: "bad".into(),
            }),
        };
        let events = sessions
            .inner
            .prepare_generated_image("chat", event, &mut std::collections::HashSet::new())
            .await;
        assert_eq!(events.len(), 2);
        let mut parts = vec![];
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "i".into(),
                call: space_proto::ToolCall::Unknown {
                    name: "Generate image".into(),
                    input: None,
                },
            },
        );
        for event in &events {
            sessions.inner.publish("chat", event);
            let AgentEvent::Subagent {
                parent_tool_use_id,
                event,
            } = event
            else {
                panic!("lost owner")
            };
            assert_eq!(parent_tool_use_id, "child");
            fold_event_into_parts(&mut parts, event);
        }
        assert!(matches!(
            parts[0],
            MessagePart::Tool {
                is_error: true,
                resolved: true,
                ..
            }
        ));
        assert!(matches!(parts[1], MessagePart::Error { .. }));
        let journal =
            serde_json::to_string(&sessions.inner.journal.replay("chat", 0).unwrap()).unwrap();
        assert!(!journal.contains(source));
        assert!(!journal.contains("secret"));
    }

    #[tokio::test]
    async fn journal_harness_session_matches_forward_scan() {
        fn started(id: &str, cwd: &str) -> AgentEvent {
            AgentEvent::SessionStarted {
                harness: space_proto::HarnessId::ClaudeCode,
                model: "m".into(),
                tools: Vec::new(),
                cwd: cwd.into(),
                session_id: id.into(),
                assistant_message_id: "a".into(),
            }
        }
        fn done(id: Option<&str>) -> AgentEvent {
            AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: id.map(Into::into),
            }
        }
        fn text() -> AgentEvent {
            AgentEvent::TextDelta { text: "t".into() }
        }

        fn forward(events: Vec<(u64, AgentEvent)>) -> Option<(String, String)> {
            let mut current_cwd = String::new();
            let mut found: Option<(String, String)> = None;
            for (_, event) in events {
                match event {
                    AgentEvent::SessionStarted {
                        session_id, cwd, ..
                    } => {
                        current_cwd = cwd;
                        if !session_id.is_empty() {
                            found = Some((session_id, current_cwd.clone()));
                        }
                    }
                    AgentEvent::Done {
                        session_id: Some(session_id),
                        ..
                    } if !session_id.is_empty() => {
                        found = Some((session_id, current_cwd.clone()));
                    }
                    _ => {}
                }
            }
            found
        }

        type Case = (
            &'static str,
            Vec<AgentEvent>,
            Option<(&'static str, &'static str)>,
        );
        let cases: Vec<Case> = vec![
            ("empty", vec![], None),
            ("no-ids", vec![text(), done(None), done(Some(""))], None),
            (
                "started-only",
                vec![started("s1", "/a"), text()],
                Some(("s1", "/a")),
            ),
            (
                "done-inherits-run-cwd",
                vec![started("s1", "/a"), text(), done(Some("s2"))],
                Some(("s2", "/a")),
            ),
            (
                "done-before-any-started",
                vec![text(), done(Some("s1"))],
                Some(("s1", "")),
            ),
            (
                "empty-started-sets-cwd-for-later-done",
                vec![started("s1", "/a"), started("", "/b"), done(Some("s2"))],
                Some(("s2", "/b")),
            ),
            (
                "later-empty-started-does-not-override",
                vec![
                    started("s1", "/a"),
                    done(Some("s2")),
                    started("", "/b"),
                    text(),
                ],
                Some(("s2", "/a")),
            ),
            (
                "newest-run-wins",
                vec![
                    started("s1", "/a"),
                    done(Some("s1")),
                    started("s3", "/c"),
                    text(),
                ],
                Some(("s3", "/c")),
            ),
            (
                "empty-done-ids-ignored",
                vec![started("s1", "/a"), done(Some("")), done(None)],
                Some(("s1", "/a")),
            ),
            (
                "only-empty-started-then-done-from-older-run",
                vec![
                    started("s1", "/a"),
                    done(Some("s9")),
                    started("", "/b"),
                    done(None),
                ],
                Some(("s9", "/a")),
            ),
        ];

        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionsEngine::new(
            "host".into(),
            Arc::new(RunJournal::open(dir.path().join("journals")).unwrap()),
            Arc::new(HarnessRegistry::new()),
        );
        for (chat, events, want) in cases {
            for event in &events {
                sessions.inner.journal.append(chat, event).unwrap();
            }
            let want = want.map(|(id, cwd)| (id.to_string(), cwd.to_string()));
            let replayed = sessions.inner.journal.replay(chat, 0).unwrap();
            assert_eq!(forward(replayed), want, "{chat}: reference");
            let found = sessions
                .inner
                .journal_harness_session(chat)
                .map(|(id, cwd, _)| (id, cwd));
            assert_eq!(found, want, "{chat}");
        }

        let path = dir.path().join("journals").join("started-only.jsonl");
        let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        std::io::Write::write_all(&mut f, b"{\"seq\":3,\"event\":{\"type\":\"done\"").unwrap();
        assert_eq!(
            sessions.inner.journal_harness_session("started-only"),
            Some((
                "s1".into(),
                "/a".into(),
                Some(space_proto::HarnessId::ClaudeCode)
            ))
        );
    }

    fn request() -> RunRequest {
        RunRequest {
            mcp: None,
            prompt: "first".into(),
            harness: None,
            model: Some("grok-4.6".into()),
            reasoning: Some(space_proto::ReasoningLevel::High),
            model_options: serde_json::Map::new(),
            cwd: "/tmp".into(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            access: Default::default(),
            plan: false,
            resume: None,
            attachments: Vec::new(),
            worktree: None,
            env: Default::default(),
        }
    }

    struct IdleStartupFixture {
        idle_calls: Arc<std::sync::atomic::AtomicUsize>,
        inference_calls: Arc<std::sync::atomic::AtomicUsize>,
        fail: bool,
    }
    #[async_trait::async_trait]
    impl space_harness::Harness for IdleStartupFixture {
        fn id(&self) -> HarnessId {
            HarnessId::Codex
        }
        fn display_name(&self) -> &str {
            "Offline idle fixture"
        }
        fn supports_steering(&self) -> bool {
            false
        }
        fn steering_mode(&self) -> space_proto::SteeringMode {
            space_proto::SteeringMode::TurnBoundary
        }
        fn reasoning_levels(&self) -> &[space_proto::ReasoningLevel] {
            &[]
        }
        async fn models(&self) -> Result<Vec<space_proto::Model>, space_harness::HarnessError> {
            Ok(vec![])
        }
        async fn start_idle(
            &self,
            request: RunRequest,
            _controls: space_harness::RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, space_harness::HarnessError>>,
            space_harness::HarnessError,
        > {
            use futures::StreamExt;
            self.idle_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert!(request.prompt.is_empty());
            assert_eq!(request.resume.as_deref(), Some("old-native-thread"));
            let event = if self.fail {
                AgentEvent::Done {
                    status: space_proto::DoneStatus::Errored,
                    result: None,
                    error: Some("offline startup failed".into()),
                    session_id: None,
                }
            } else {
                AgentEvent::SessionStarted {
                    harness: HarnessId::Codex,
                    model: "fixture".into(),
                    tools: vec![],
                    cwd: request.cwd,
                    session_id: "new-native-thread".into(),
                    assistant_message_id: "fixture-empty".into(),
                }
            };
            Ok(futures::stream::iter([Ok(event)])
                .chain(futures::stream::pending())
                .boxed())
        }
        async fn run(
            &self,
            _request: RunRequest,
            _controls: space_harness::RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, space_harness::HarnessError>>,
            space_harness::HarnessError,
        > {
            self.inference_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(space_harness::HarnessError::Protocol(
                "fixture forbids inference".into(),
            ))
        }
    }

    async fn idle_startup_case(fail: bool) {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let idle_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let inference_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let registry = crate::HarnessRegistry::new();
        registry.register(Arc::new(IdleStartupFixture {
            idle_calls: idle_calls.clone(),
            inference_calls: inference_calls.clone(),
            fail,
        }));
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            Arc::new(registry),
            HarnessId::Codex,
        )
        .unwrap();
        core.workspace
            .create_chat("idle", None, Some(&core.device_id), None, None)
            .unwrap();
        let mut request = request();
        request.prompt.clear();
        core.sessions.inner.remember_harness_session(
            "idle",
            "old-native-thread",
            &request.cwd,
            HarnessId::Codex,
        );
        core.sessions.start_idle("idle", request).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let completed = if fail {
                    core.sessions
                        .session_status("idle")
                        .is_some_and(|s| s.status == SessionStatus::Errored)
                } else {
                    core.sessions
                        .inner
                        .resume_for("idle", "/tmp", HarnessId::Codex)
                        .as_deref()
                        == Some("new-native-thread")
                };
                if completed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(idle_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(inference_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        let entries = core
            .doc_host
            .open("idle")
            .unwrap()
            .doc()
            .read_entries()
            .unwrap();
        assert!(
            !entries
                .iter()
                .any(|entry| entry.role == space_doc::MessageRole::User)
        );
        if !fail {
            assert!(entries.is_empty());
            assert_eq!(
                core.sessions.session_status("idle").unwrap().status,
                SessionStatus::Idle
            );
            assert_eq!(
                core.workspace
                    .chat_harness_session("idle")
                    .unwrap()
                    .session_id,
                "new-native-thread"
            );
            let events = core.sessions.inner.journal.replay("idle", 0).unwrap();
            assert!(events.iter().any(|(_, event)| matches!(event, AgentEvent::SessionStarted { session_id, .. } if session_id == "new-native-thread")));
        }
        core.sessions.shutdown().await;
    }
    #[tokio::test]
    async fn voice_idle_startup_failure_never_retries_as_inference() {
        idle_startup_case(true).await;
    }
    #[tokio::test]
    async fn voice_idle_startup_remembers_thread_without_creating_messages() {
        idle_startup_case(false).await;
    }

    #[test]
    fn live_routing_requires_the_same_runtime_configuration() {
        let initial = request();
        let config = RuntimeConfig::new(
            HarnessId::Grok,
            &initial,
            Arc::new(space_harness::AcpHarness::grok()),
        );

        let mut follow_up = initial.clone();
        follow_up.prompt = "second".into();
        follow_up.resume = Some("session-1".into());
        assert!(config.can_route(HarnessId::Grok, &follow_up));
        assert!(!config.can_route(HarnessId::Devin, &follow_up));

        follow_up.attachments.push("/tmp/image.png".into());
        assert!(config.can_route(HarnessId::Grok, &follow_up));

        let mut spelled = initial.clone();
        spelled
            .model_options
            .insert("fastMode".into(), serde_json::json!(true));
        let config = RuntimeConfig::new(
            HarnessId::Grok,
            &spelled,
            Arc::new(space_harness::AcpHarness::grok()),
        );
        follow_up
            .model_options
            .insert("fastMode".into(), serde_json::json!("true"));
        assert!(config.can_route(HarnessId::Grok, &follow_up));

        follow_up.model = Some("grok-4.5".into());
        assert!(!config.can_route(HarnessId::Grok, &follow_up));
        follow_up.model = initial.model.clone();

        follow_up.reasoning = Some(space_proto::ReasoningLevel::Medium);
        assert!(!config.can_route(HarnessId::Grok, &follow_up));
    }

    #[test]
    fn claude_routing_compares_what_the_cli_launches_with() {
        let claude = || -> Arc<dyn Harness> { Arc::new(space_harness::ClaudeHarness::new()) };
        let mut initial = request();
        initial.model = Some("claude-opus-5-5".into());
        initial
            .model_options
            .insert("fastMode".into(), serde_json::json!(false));
        let config = RuntimeConfig::new(HarnessId::ClaudeCode, &initial, claude());

        let mut follow_up = initial.clone();
        follow_up.sandbox = SandboxLevel::DangerFullAccess;
        follow_up.model_options.clear();
        follow_up.worktree = None;
        assert!(config.can_route(HarnessId::ClaudeCode, &follow_up));

        follow_up
            .model_options
            .insert("fastMode".into(), serde_json::json!("true"));
        assert!(!config.can_route(HarnessId::ClaudeCode, &follow_up));
        follow_up.model_options.clear();

        follow_up.cwd = "/elsewhere".into();
        assert!(!config.can_route(HarnessId::ClaudeCode, &follow_up));
    }

    #[test]
    fn clean_tool_ids_ride_verbatim_and_fit_id_re() {
        let id = subagent_doc_id("chat-abc123", "toolu_01EjFLnNhCiMR2PBNKcVvkT");
        assert_eq!(id, "chat-abc123--sub--toolu_01EjFLnNhCiMR2PBNKcVvkT");
        assert!(id.len() <= 128);
        assert!(
            id.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
    }

    #[test]
    fn unclean_or_oversized_ids_hash_deterministically() {
        let dirty = subagent_doc_id("chat", "call/with:odd chars");
        assert!(
            dirty
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "{dirty}"
        );
        assert_eq!(dirty, subagent_doc_id("chat", "call/with:odd chars"));
        let long_chat = "c".repeat(100);
        let long = subagent_doc_id(&long_chat, &"t".repeat(64));
        assert!(long.len() <= 128, "{}", long.len());

        assert_ne!(
            subagent_doc_id("chat", "a:b"),
            subagent_doc_id("chat", "a:c")
        );
    }

    #[tokio::test]
    async fn subagent_sink_flush_clears_dirty_when_nothing_folded() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(space_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            crate::doc_host::DocHostConfig {
                device_id: "dev-test".into(),
                default_harness: HarnessId::Mock,
            },
        );
        let handle = host.open("chat-sub-flush--sub--t1").unwrap();
        let mut sink = SubagentSink {
            doc_id: "chat-sub-flush--sub--t1".into(),
            doc: handle.writer(),
            entry_id: "entry-1".into(),
            started_at: 0,
            entry_index: None,
            written: Vec::new(),
            folded: Vec::new(),
            dirty: true,
        };

        sink.flush("dev-test");
        assert!(!sink.dirty);
    }

    struct FeedHarness {
        feed: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    }

    #[async_trait::async_trait]
    impl Harness for FeedHarness {
        fn id(&self) -> HarnessId {
            HarnessId::Mock
        }
        fn display_name(&self) -> &str {
            "Feed"
        }
        fn supports_steering(&self) -> bool {
            true
        }
        fn steering_mode(&self) -> space_proto::SteeringMode {
            space_proto::SteeringMode::StepBoundary
        }
        fn reasoning_levels(&self) -> &[space_proto::ReasoningLevel] {
            &[space_proto::ReasoningLevel::Medium]
        }
        async fn models(&self) -> Result<Vec<space_proto::Model>, space_harness::HarnessError> {
            Ok(vec![])
        }
        async fn run(
            &self,
            _request: RunRequest,
            _controls: RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, space_harness::HarnessError>>,
            space_harness::HarnessError,
        > {
            let mut feed = self
                .feed
                .lock()
                .unwrap()
                .take()
                .expect("FeedHarness serves one run per test");
            Ok(futures::stream::poll_fn(move |cx| feed.poll_recv(cx).map(|e| e.map(Ok))).boxed())
        }
    }

    #[tokio::test]
    async fn empty_subagent_events_commit_once_per_window_not_per_tick() {
        use super::*;
        FLUSH_TICKS.with(|t| t.set(0));
        let (feed, rx) = mpsc::unbounded_channel();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(FeedHarness {
            feed: Mutex::new(Some(rx)),
        }));
        let dir = tempfile::tempdir().unwrap();
        let core =
            crate::EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock).unwrap();
        let chat = "chat-sink-spin";
        core.sessions
            .dispatch(chat, HarnessId::Mock, request(), None)
            .await
            .unwrap();
        feed.send(AgentEvent::SessionStarted {
            harness: HarnessId::Mock,
            model: "mock-1".into(),
            tools: vec![],
            cwd: "/tmp".into(),
            session_id: "hs-1".into(),
            assistant_message_id: "a1".into(),
        })
        .unwrap();

        feed.send(AgentEvent::ToolCall {
            id: "tool-1".into(),
            call: space_proto::ToolCall::Unknown {
                name: "Agent: probe".into(),
                input: None,
            },
        })
        .unwrap();
        feed.send(done(DoneStatus::Completed)).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(3 * STREAM_COMMIT_MS)).await;

        for _ in 0..12 {
            feed.send(AgentEvent::Subagent {
                parent_tool_use_id: "tool-1".into(),
                event: Box::new(AgentEvent::ReasoningDelta {
                    text: String::new(),
                }),
            })
            .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let ticks = FLUSH_TICKS.with(|t| t.get());
        assert!(
            (1..=8).contains(&ticks),
            "commit branch fired {ticks} times in 1s for 12 empty subagent events"
        );
        assert_eq!(
            core.sessions
                .session_status(chat)
                .map(|s| (s.status, s.running_subagents)),
            Some((SessionStatus::Idle, 1)),
            "parked, with the subagent's sink open"
        );
        core.sessions.shutdown().await;
    }

    #[tokio::test]
    async fn running_subagents_count_only_this_chats_spawn_chips() {
        use super::*;
        let (feed, rx) = mpsc::unbounded_channel();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(FeedHarness {
            feed: Mutex::new(Some(rx)),
        }));
        let dir = tempfile::tempdir().unwrap();
        let core =
            crate::EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock).unwrap();
        let chat = "chat-lanes";
        core.sessions
            .dispatch(chat, HarnessId::Mock, request(), None)
            .await
            .unwrap();
        let call = |id: &str, name: &str| AgentEvent::ToolCall {
            id: id.into(),
            call: space_proto::ToolCall::Unknown {
                name: name.into(),
                input: None,
            },
        };
        let tagged = |parent: &str, event: AgentEvent| AgentEvent::Subagent {
            parent_tool_use_id: parent.into(),
            event: Box::new(event),
        };
        for event in [
            started(),
            call("skill-1", "Skill"),
            tagged("skill-1", text("early")),
            call("skill-1", "Agent: /fanout"),
            tagged(
                "skill-1",
                AgentEvent::UserMessage {
                    text: "Fan out two agents.".into(),
                },
            ),
            tagged("skill-1", call("nested-1", "Agent: alpha")),
            tagged("skill-1", call("nested-2", "Agent: bravo")),
            tagged("nested-1", text("sleeping")),
            tagged("nested-2", text("sleeping")),
            tagged("forked-command-fanout", text("the fork, replayed")),
            text("fanned out"),
        ] {
            feed.send(event).unwrap();
        }
        let parts_of = |doc_id: &str| -> Vec<MessagePart> {
            core.doc_host
                .open(doc_id)
                .ok()
                .and_then(|h| h.doc().read_entries().ok())
                .unwrap_or_default()
                .into_iter()
                .flat_map(|e| e.parts)
                .collect()
        };
        let skill_doc = subagent_doc_id(chat, "skill-1");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);

        while !parts_of(chat)
            .iter()
            .any(|p| matches!(p, MessagePart::Text { text, .. } if text == "fanned out"))
            || parts_of(&skill_doc)
                .iter()
                .filter(|p| matches!(p, MessagePart::Tool { call, .. } if call.is_subagent_spawn()))
                .count()
                < 2
        {
            assert!(tokio::time::Instant::now() < deadline, "the script routed");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let listed: Vec<String> = parts_of(chat)
            .into_iter()
            .filter_map(|p| match p {
                MessagePart::Tool {
                    call,
                    subagent_ref: Some(doc),
                    ..
                } if call.is_subagent_spawn() => Some(doc),
                _ => None,
            })
            .collect();
        assert_eq!(listed, [skill_doc]);
        assert_eq!(
            core.sessions
                .session_status(chat)
                .map(|s| s.running_subagents),
            Some(1),
            "the badge counts what the lanes card lists"
        );
        feed.send(done(DoneStatus::Completed)).unwrap();
        core.sessions.shutdown().await;
    }

    fn done(status: DoneStatus) -> AgentEvent {
        AgentEvent::Done {
            status,
            result: None,
            error: None,
            session_id: None,
        }
    }

    fn started() -> AgentEvent {
        AgentEvent::SessionStarted {
            harness: HarnessId::Mock,
            model: "m".into(),
            tools: vec![],
            cwd: "/tmp".into(),
            session_id: "hs".into(),
            assistant_message_id: "a".into(),
        }
    }

    fn text(s: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: s.into() }
    }

    fn tail_of(mut events: Vec<AgentEvent>, closed: bool) -> TurnTail {
        events.reverse();
        turn_tail(events.into_iter(), closed)
    }

    #[test]
    fn turn_tail_reads_the_last_turn_only() {
        let tail = tail_of(vec![done(DoneStatus::Completed), started()], false);
        assert_eq!(tail, TurnTail::default());

        assert!(tail_of(vec![started(), text("partial")], false).reached_provider);
        assert!(
            !tail_of(
                vec![started(), AgentEvent::ReasoningDelta { text: "".into() }],
                false
            )
            .reached_provider
        );

        let tail = tail_of(
            vec![
                started(),
                text("old"),
                done(DoneStatus::Completed),
                started(),
            ],
            false,
        );
        assert!(!tail.reached_provider);

        let tail = tail_of(
            vec![started(), text("partial"), done(DoneStatus::Interrupted)],
            true,
        );
        assert!(tail.reached_provider && !tail.finished);

        let steered = AgentEvent::Steered {
            assistant_message_id: None,
            next_assistant_message_id: None,
        };
        assert!(tail_of(vec![done(DoneStatus::Completed), steered], false).reached_provider);
    }

    #[test]
    fn turn_tail_flags_open_questions_and_finished_turns() {
        let asked = |id: &str| AgentEvent::InputRequested {
            request_id: id.into(),
            questions: vec![],
        };
        let answered = |id: &str| AgentEvent::InputResolved {
            request_id: id.into(),
            answers: None,
        };
        assert!(tail_of(vec![started(), asked("q1")], false).awaiting_input);
        assert!(
            !tail_of(
                vec![started(), asked("q1"), answered("q1"), text("ok")],
                false
            )
            .awaiting_input
        );
        assert!(tail_of(vec![asked("q1"), answered("q1"), asked("q2")], false).awaiting_input);

        let sub = AgentEvent::Subagent {
            parent_tool_use_id: "t".into(),
            event: Box::new(text("bg")),
        };
        let tail = tail_of(
            vec![
                started(),
                text("x"),
                done(DoneStatus::Completed),
                sub.clone(),
            ],
            false,
        );
        assert!(tail.finished && !tail.reached_provider);
        assert!(!tail_of(vec![started(), sub], false).finished);
    }

    #[test]
    fn answered_in_needs_content_after_the_message() {
        let entry = |id: &str, role: MessageRole, text: &str| SessionMessageEntry {
            id: id.into(),
            role,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.into(),
            }],
            created_at: 0,
            device_id: "d".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        };
        let entries = vec![
            entry("u1", MessageRole::User, "first"),
            entry("a1", MessageRole::Assistant, "partial"),
            entry("u2", MessageRole::User, "steer still in the mailbox"),
        ];
        assert!(answered_in(&entries, "u1"));
        assert!(!answered_in(&entries, "u2"));
        assert!(!answered_in(&entries, "missing"));
        let blank = vec![
            entry("u1", MessageRole::User, "q"),
            entry("a1", MessageRole::Assistant, "  "),
        ];
        assert!(!answered_in(&blank, "u1"));
    }

    #[test]
    fn only_transient_start_failures_retry() {
        use space_harness::HarnessError;
        use std::io::{Error, ErrorKind};
        for kind in [
            ErrorKind::ResourceBusy,
            ErrorKind::ExecutableFileBusy,
            ErrorKind::WouldBlock,
            ErrorKind::Interrupted,
        ] {
            assert!(
                transient_start_failure(&HarnessError::Io(Error::from(kind)), false),
                "{kind:?}"
            );
        }

        let denied = HarnessError::Io(Error::from(ErrorKind::PermissionDenied));
        assert!(transient_start_failure(&denied, true));
        assert!(!transient_start_failure(&denied, false));
        assert!(!transient_start_failure(
            &HarnessError::Io(Error::from(ErrorKind::BrokenPipe)),
            true
        ));
        assert!(!transient_start_failure(
            &HarnessError::NotInstalled("claude".into()),
            true
        ));
        assert!(!transient_start_failure(
            &HarnessError::NotSignedIn("sign in".into()),
            true
        ));
        assert!(!transient_start_failure(
            &HarnessError::Protocol("bad frame".into()),
            true
        ));

        assert_eq!(
            transient_start_failure(&HarnessError::Io(Error::from_raw_os_error(32)), false),
            cfg!(windows)
        );
    }

    #[test]
    fn resume_rejection_is_read_narrowly() {
        assert!(resume_rejected(
            "Claude exited unexpectedly (exit code 1): No conversation found with session ID: abc"
        ));
        assert!(resume_rejected("Session not found"));
        assert!(!resume_rejected("claude: command not found"));
        assert!(!resume_rejected(
            "failed to create session: node executable not found"
        ));
        assert!(!resume_rejected("exited unexpectedly (exit code 1): boom"));
    }

    #[test]
    fn a_leading_path_is_not_a_native_command() {
        for harness in [HarnessId::ClaudeCode, HarnessId::Codex, HarnessId::Opencode] {
            assert!(native_command("/compact", harness), "{harness:?}");
            assert!(
                native_command("  /review the tests", harness),
                "{harness:?}"
            );
            assert!(
                !native_command("/tmp/app/main.rs panics on start", harness),
                "{harness:?}"
            );
            assert!(
                !native_command("fix /tmp/app/main.rs", harness),
                "{harness:?}"
            );
        }
        let selected = space_proto::invocation::Invocation::Command {
            name: "review".into(),
        }
        .link();
        assert!(native_command(
            &format!("{selected} the parser"),
            HarnessId::ClaudeCode
        ));
    }

    #[test]
    fn revival_prompt_carries_the_request_for_a_session_that_started_over() {
        let nudge = revival_prompt("refactor the parser");
        assert!(nudge.contains("Continue where you left off"));
        assert!(nudge.contains("check before repeating it"));
        assert!(nudge.contains("if it is not in your history yet, handle it now"));
        assert!(nudge.ends_with("<request>\nrefactor the parser\n</request>"));
    }
}
