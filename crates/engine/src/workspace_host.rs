use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use chrono::Utc;
use tokio::sync::watch;

use space_doc::{DeletedSpace, REGISTRY_DOC_ID, RegistryDoc, WorkspaceDoc};
use space_proto::projectless;
use space_proto::{Chat, ChatConfig, Device, HarnessId, Session, SidebarPreferencesState, Space};
use space_sync::DocsStore;

use crate::EngineError;

pub const WORKSPACE_DOC_ID: &str = "workspace2";

const LEGACY_WORKSPACE_DOC_ID: &str = "workspace";
pub const DEFAULT_ORG_ID: &str = "dev-org";

pub const DEFAULT_USER_ID: &str = "dev-user";

const SNAPSHOT_DEBOUNCE_MS: u64 = 1_000;

fn new_projectless_cwd(
    chat_id: &str,
    requested: Option<&str>,
    created_at: chrono::DateTime<Utc>,
) -> String {
    match requested.map(str::trim) {
        Some(cwd) if projectless::is_scratch_cwd(cwd) => cwd.to_string(),
        _ => projectless::scratch_cwd(chat_id, created_at),
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceHostConfig {
    pub device_id: String,

    pub device_name: String,

    pub platform: String,

    pub user_id: String,

    pub local_only: bool,
}

struct WorkspaceHostInner {
    store: Arc<DocsStore>,
    config: WorkspaceHostConfig,
    reg: Arc<Mutex<RegistryDoc>>,
    chats_tx: watch::Sender<Vec<Chat>>,
    sessions_tx: watch::Sender<Vec<Session>>,
    spaces_tx: watch::Sender<Vec<Space>>,
    sidebar_preferences_tx: watch::Sender<SidebarPreferencesState>,

    changed_tx: watch::Sender<u64>,

    claimed: Mutex<std::collections::HashSet<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHarnessSession {
    pub session_id: String,
    pub cwd: Option<String>,

    pub harness: Option<HarnessId>,
}

#[derive(Clone)]
pub struct WorkspaceHost {
    inner: Arc<WorkspaceHostInner>,
}

impl WorkspaceHost {
    pub fn open(store: Arc<DocsStore>, config: WorkspaceHostConfig) -> Result<Self, EngineError> {
        let stored = store.load_snapshot(REGISTRY_DOC_ID)?;
        let mut doc = match stored {
            Some(bytes) => RegistryDoc::from_bytes(&bytes, &config.device_id)
                .map_err(|e| EngineError::Other(format!("registry snapshot load failed: {e}")))?,
            None => {
                let mut doc = RegistryDoc::new(&config.device_id);
                match store.load_snapshot(WORKSPACE_DOC_ID) {
                    Ok(Some(bytes)) => {
                        let raw = loro::LoroDoc::new();
                        match raw.import(&bytes) {
                            Ok(_) => {
                                let legacy = WorkspaceDoc::from_doc(raw);
                                match legacy.read_all() {
                                    Ok(state) => match doc.seed_from_workspace(&state) {
                                        Ok(rows) => {
                                            tracing::info!(
                                                rows,
                                                "migrated legacy workspace doc into the registry"
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(error = %err, "workspace migration seed failed");
                                        }
                                    },
                                    Err(err) => {
                                        tracing::warn!(error = %err, "legacy workspace read failed; starting empty");
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "legacy workspace import failed; starting empty");
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "legacy workspace snapshot load failed; starting empty");
                    }
                }
                doc
            }
        };

        doc.set_local_only(config.local_only);

        store.delete_snapshot(LEGACY_WORKSPACE_DOC_ID).ok();

        let existing = doc
            .read_devices()?
            .into_iter()
            .find(|d| d.id == config.device_id);
        doc.upsert_device(&Device {
            id: config.device_id.clone(),
            name: device_name_on_boot(
                existing.as_ref().map(|device| device.name.as_str()),
                &config.device_name,
            ),
            platform: config.platform.clone(),
        })?;

        let state = doc.read_all()?;
        let (chats_tx, _) = watch::channel(state.chats);
        let (sessions_tx, _) = watch::channel(state.sessions);
        let (spaces_tx, _) = watch::channel(state.spaces);
        let preferences = doc.sidebar_preferences();
        let (sidebar_preferences_tx, _) = watch::channel(SidebarPreferencesState {
            revision: 0,
            synced: false,
            initialized: preferences.is_some(),
            sections: preferences
                .as_ref()
                .map(|p| p.sections.clone())
                .unwrap_or_default(),
            pinned_session_ids: preferences
                .map(|preferences| preferences.pinned_session_ids)
                .unwrap_or_default(),
        });
        let (changed_tx, changed_rx) = watch::channel(0u64);

        let host = Self {
            inner: Arc::new(WorkspaceHostInner {
                store,
                config,
                reg: Arc::new(Mutex::new(doc)),
                chats_tx,
                sessions_tx,
                spaces_tx,
                sidebar_preferences_tx,
                changed_tx,
                claimed: Mutex::default(),
            }),
        };

        if let Err(error) = host.inner.persist_snapshot() {
            tracing::warn!(%error, "registry snapshot save failed");
        }

        let store = host.inner.store.clone();
        tokio::task::spawn_blocking(move || store.reclaim_free_space());
        tokio::spawn(workspace_task(Arc::downgrade(&host.inner), changed_rx));
        Ok(host)
    }

    #[doc(hidden)]
    pub fn upsert_device_row(&self, device: &Device) {
        if let Err(err) = self.mutate(|doc| doc.upsert_device(device)) {
            tracing::warn!(error = %err, "device row upsert failed");
        }
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    pub fn registry_synced(&self) -> bool {
        true
    }

    pub fn user_id(&self) -> &str {
        &self.inner.config.user_id
    }

    fn mutate<R>(&self, f: impl FnOnce(&mut RegistryDoc) -> R) -> R {
        let result = f(&mut lock(&self.inner.reg));
        self.inner.bump_changed();
        result
    }

    fn read<R>(&self, f: impl FnOnce(&RegistryDoc) -> R) -> R {
        f(&lock(&self.inner.reg))
    }

    pub fn chat(&self, chat_id: &str) -> Result<Option<Chat>, EngineError> {
        Ok(self.read(|doc| doc.chat(chat_id))?)
    }

    pub fn parent_unknown(&self, chat_id: &str) -> bool {
        lock(&self.inner.claimed).contains(chat_id)
            && !self.read(|doc| doc.chat_parent_recorded(chat_id))
    }

    pub fn space(&self, space_id: &str) -> Result<Option<Space>, EngineError> {
        Ok(self.read(|doc| doc.space(space_id))?)
    }

    pub fn read_chats(&self) -> Result<Vec<Chat>, EngineError> {
        Ok(self.read(|doc| doc.read_chats())?)
    }

    pub fn read_devices(&self) -> Result<Vec<Device>, EngineError> {
        Ok(self.read(|doc| doc.read_devices())?)
    }

    pub fn read_sessions(&self) -> Result<Vec<Session>, EngineError> {
        Ok(self.read(|doc| doc.read_sessions())?)
    }

    pub fn change_sidebar_pin(
        &self,
        change: &space_proto::SidebarPinChange,
    ) -> Result<(), EngineError> {
        self.mutate(|doc| doc.change_sidebar_pin(change))?;
        if matches!(
            change,
            space_proto::SidebarPinChange::Section {
                change: space_proto::SidebarSectionChange::Import { .. }
            }
        ) {
            self.inner.persist_snapshot()?;
        }
        Ok(())
    }

    pub fn watch_chats(&self) -> watch::Receiver<Vec<Chat>> {
        self.inner.chats_tx.subscribe()
    }

    pub fn watch_session_rows(&self) -> watch::Receiver<Vec<Session>> {
        self.inner.sessions_tx.subscribe()
    }

    pub fn watch_spaces(&self) -> watch::Receiver<Vec<Space>> {
        self.inner.spaces_tx.subscribe()
    }

    pub fn watch_sidebar_preferences(&self) -> watch::Receiver<SidebarPreferencesState> {
        self.inner.sidebar_preferences_tx.subscribe()
    }

    pub fn sidebar_preferences_snapshot(&self) -> SidebarPreferencesState {
        let doc = lock(&self.inner.reg);
        self.inner.publish_sidebar_preferences(&doc, true);
        self.inner.sidebar_preferences_tx.borrow().clone()
    }

    pub fn merged_sessions_watch(
        &self,
        local: watch::Receiver<Vec<Session>>,
    ) -> watch::Receiver<Vec<Session>> {
        let mut rows = self.watch_session_rows();
        let mut local = local;
        let device_id = self.inner.config.device_id.clone();
        let (tx, rx) = watch::channel(merge_sessions(&device_id, &rows.borrow(), &local.borrow()));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = rows.changed() => if changed.is_err() { break },
                    changed = local.changed() => if changed.is_err() { break },
                }
                let merged = merge_sessions(
                    &device_id,
                    &rows.borrow_and_update(),
                    &local.borrow_and_update(),
                );
                if tx.send(merged).is_err() {
                    break;
                }
            }
        });
        rx
    }

    pub fn is_host(&self, chat_id: &str) -> bool {
        match self.read(|doc| doc.chat(chat_id)) {
            Ok(Some(chat)) => chat.device_id == self.inner.config.device_id,
            Ok(None) => true,
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry chat read failed");
                true
            }
        }
    }

    pub fn claim_chat(&self, chat_id: &str, cwd: Option<&str>) -> Result<(), EngineError> {
        if self.read(|doc| doc.chat(chat_id))?.is_some() {
            return Ok(());
        }
        let now = Utc::now();
        let (cwd, space_id) = match cwd {
            Some(cwd) if projectless::is_projectless_cwd(Some(cwd)) => {
                (Some(new_projectless_cwd(chat_id, Some(cwd), now)), None)
            }
            Some(cwd) => (Some(cwd.to_string()), Some(self.space_for_path(cwd)?)),
            None => (None, None),
        };
        self.mutate(|doc| doc.claim_chat(chat_id, cwd.as_deref(), space_id.as_deref(), now));
        lock(&self.inner.claimed).insert(chat_id.to_owned());
        Ok(())
    }

    fn space_for_path(&self, path: &str) -> Result<String, EngineError> {
        let device_id = &self.inner.config.device_id;
        let spaces = self.read(|doc| doc.read_spaces())?;
        if let Some(space) = spaces
            .iter()
            .find(|s| s.device_id == *device_id && s.path == path)
        {
            return Ok(space.id.clone());
        }
        let root = linked_worktree_root(std::path::Path::new(path));
        if let Some(root) = root.as_deref()
            && let Some(space) = spaces.iter().find(|s| {
                s.device_id == *device_id
                    && (s.path == root || same_file::is_same_file(&s.path, root).unwrap_or(false))
            })
        {
            return Ok(space.id.clone());
        }
        let space = Space {
            id: crate::new_id(),
            device_id: device_id.clone(),
            path: root.unwrap_or_else(|| path.to_string()),
            name: None,
            git_detected: false,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            created_at: Utc::now(),
        };
        self.mutate(|doc| doc.upsert_space(&space))?;
        Ok(space.id)
    }

    pub fn chat_config(&self, chat_id: &str) -> Option<ChatConfig> {
        match self.read(|doc| doc.chat(chat_id)) {
            Ok(chat) => chat.and_then(|c| c.config),
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry chat read failed");
                None
            }
        }
    }

    pub fn note_message(&self, chat_id: &str, text: &str) {
        let text = space_proto::annotation::annotation_display(text);
        let preview: String = text.chars().take(120).collect();
        let result = self.claim_chat(chat_id, None).and_then(|_| {
            self.mutate(|doc| doc.set_chat_last_message(chat_id, &preview, Utc::now()))
                .map_err(EngineError::from)
        });
        if let Err(err) = result {
            tracing::warn!(chat = %chat_id, error = %err, "registry last-message write failed");
        }
    }

    pub fn set_chat_harness_session(
        &self,
        chat_id: &str,
        session_id: &str,
        cwd: &str,
        harness: Option<HarnessId>,
    ) {
        let slug = harness.map(HarnessId::as_str);
        match self.mutate(|doc| doc.set_chat_harness_session(chat_id, session_id, cwd, slug)) {
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry harness-session write failed");
            }
        }
    }

    pub fn chat_harness_session(&self, chat_id: &str) -> Option<StoredHarnessSession> {
        match self.read(|doc| doc.chat(chat_id)) {
            Ok(chat) => {
                let chat = chat?;
                let id = chat.harness_session_id?;
                Some(StoredHarnessSession {
                    session_id: id,
                    cwd: chat.harness_session_cwd,
                    harness: chat
                        .harness_session_harness
                        .as_deref()
                        .and_then(HarnessId::from_slug),
                })
            }
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "registry chat read failed");
                None
            }
        }
    }

    pub fn record_session(&self, session: &Session) {
        if let Err(err) = self.mutate(|doc| doc.upsert_session(session)) {
            tracing::warn!(chat = %session.chat_id, error = %err, "registry session write failed");
        }
    }

    pub fn create_chat(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        config: Option<ChatConfig>,
        cwd: Option<String>,
    ) -> Result<(), EngineError> {
        self.create_chat_with_parent(chat_id, space_id, device_id, config, cwd, None)
    }

    pub fn create_chat_with_parent(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        config: Option<ChatConfig>,
        cwd: Option<String>,
        parent_chat_id: Option<String>,
    ) -> Result<(), EngineError> {
        self.create_chat_hosted(
            chat_id,
            space_id,
            device_id,
            None,
            config,
            cwd,
            parent_chat_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_chat_hosted(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        host: Option<&str>,
        config: Option<ChatConfig>,
        cwd: Option<String>,
        parent_chat_id: Option<String>,
    ) -> Result<(), EngineError> {
        if self.read(|doc| doc.chat(chat_id))?.is_some() {
            return Ok(());
        }
        let space = match space_id {
            Some(space_id) => match self.read(|doc| doc.space(space_id))? {
                Some(space) => Some(space),
                None => return Err(EngineError::Other(format!("no such space: {space_id}"))),
            },
            None => None,
        };
        let host_device = match (&space, device_id, host) {
            (_, _, Some(host)) => host.to_string(),
            (Some(space), _, None) => space.device_id.clone(),
            (None, Some(device_id), _) => device_id.to_string(),
            (None, None, _) => {
                return Err(EngineError::Other(
                    "createChat needs a spaceId or a deviceId".into(),
                ));
            }
        };
        let created_at = Utc::now();
        let cwd = match &space {
            Some(space) => cwd.unwrap_or_else(|| space.path.clone()),
            None if projectless::is_projectless_cwd(cwd.as_deref()) => {
                if self.hosts_scratch_folders(&host_device)? {
                    new_projectless_cwd(chat_id, cwd.as_deref(), created_at)
                } else {
                    "~".to_string()
                }
            }
            None => cwd.unwrap_or_default(),
        };
        self.mutate(|doc| {
            doc.upsert_chat(&Chat {
                id: chat_id.to_string(),
                device_id: host_device.clone(),
                title: None,
                archived: false,
                cwd: Some(cwd),
                branch: None,
                checkout_id: None,
                source_context: None,
                config,
                last_message_preview: None,
                last_message_at: None,
                created_at: Utc::now(),
                harness_session_id: None,

                room_gen: Some(2),
                harness_session_cwd: None,
                harness_session_harness: None,
                space_id: space.as_ref().map(|s| s.id.clone()),
                last_seen_at: None,
                parent_chat_id: parent_chat_id.filter(|p| !p.trim().is_empty()),
            })
        })?;
        Ok(())
    }

    fn hosts_scratch_folders(&self, device_id: &str) -> Result<bool, EngineError> {
        Ok(device_id == self.inner.config.device_id)
    }

    pub fn create_space(
        &self,
        space_id: &str,
        device_id: &str,
        path: &str,
        name: Option<String>,
        git_detected: bool,
    ) -> Result<(), EngineError> {
        let spaces = self.read(|doc| doc.read_spaces())?;
        if spaces
            .iter()
            .any(|s| s.id == space_id || (s.device_id == device_id && s.path == path))
        {
            return Ok(());
        }
        self.mutate(|doc| {
            doc.upsert_space(&Space {
                id: space_id.to_string(),
                device_id: device_id.to_string(),
                path: path.to_string(),
                name,
                git_detected,
                git_checked_at: None,
                checkout_id: None,
                repository_id: None,
                github_repo: None,
                created_at: Utc::now(),
            })
        })?;
        Ok(())
    }

    pub fn rename_space(&self, space_id: &str, name: Option<&str>) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.rename_space(space_id, name))?)
    }

    pub fn delete_space(&self, space_id: &str) -> Result<DeletedSpace, EngineError> {
        Ok(self.mutate(|doc| doc.delete_space(space_id))?)
    }

    pub fn mark_chat_seen(
        &self,
        chat_id: &str,
        at: chrono::DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_seen(chat_id, at))?)
    }

    pub fn set_space_git(
        &self,
        space_id: &str,
        detected: bool,
        checkout_id: Option<&str>,
        repository_id: Option<&str>,
        github_repo: Option<&str>,
    ) -> Result<bool, EngineError> {
        match self.read(|doc| doc.space(space_id))? {
            Some(space) if space.device_id == self.inner.config.device_id => {
                Ok(self.mutate(|doc| {
                    doc.set_space_git(
                        space_id,
                        detected,
                        checkout_id,
                        repository_id,
                        github_repo,
                        Utc::now(),
                    )
                })?)
            }
            Some(space) => {
                tracing::warn!(
                    space = %space_id, owner = %space.device_id,
                    "refusing git stamp on space owned by another project"
                );
                Ok(false)
            }
            None => Ok(false),
        }
    }

    pub fn read_spaces(&self) -> Result<Vec<Space>, EngineError> {
        Ok(self.read(|doc| doc.read_spaces())?)
    }

    pub fn rename_chat(&self, chat_id: &str, title: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.rename_chat(chat_id, title))?)
    }

    pub fn set_chat_activity(
        &self,
        chat_id: &str,
        last_message_at: Option<i64>,
        created_at: Option<i64>,
    ) -> Result<bool, EngineError> {
        let Some(mut chat) = self.read(|doc| doc.chat(chat_id))? else {
            return Ok(false);
        };
        if let Some(ms) = last_message_at {
            chat.last_message_at = chrono::DateTime::<Utc>::from_timestamp_millis(ms);
        }
        if let Some(ms) = created_at
            && let Some(at) = chrono::DateTime::<Utc>::from_timestamp_millis(ms)
        {
            chat.created_at = at;
        }
        self.mutate(|doc| doc.upsert_chat(&chat))?;
        Ok(true)
    }

    pub fn set_chat_host(&self, chat_id: &str, device_id: &str) -> Result<bool, EngineError> {
        let Some(mut chat) = self.read(|doc| doc.chat(chat_id))? else {
            return Ok(false);
        };
        chat.device_id = device_id.to_string();
        self.mutate(|doc| doc.upsert_chat(&chat))?;
        Ok(true)
    }

    pub fn import_chat_row(&self, chat: &Chat) -> Result<(), EngineError> {
        Ok(self.mutate(|doc| doc.upsert_chat(chat))?)
    }

    pub fn import_space_row(&self, space: &Space) -> Result<(), EngineError> {
        Ok(self.mutate(|doc| doc.upsert_space(space))?)
    }

    pub fn set_chat_room_gen(&self, chat_id: &str, room_gen: u32) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_room_gen(chat_id, room_gen))?)
    }

    pub fn set_chat_archived(&self, chat_id: &str, archived: bool) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_archived(chat_id, archived))?)
    }

    pub fn set_chat_config(&self, chat_id: &str, config: &ChatConfig) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_config(chat_id, config))?)
    }

    pub fn delete_chat(&self, chat_id: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.delete_chat(chat_id))?)
    }

    pub fn set_chat_branch(&self, chat_id: &str, branch: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_branch(chat_id, branch))?)
    }

    pub fn set_chat_source_context(
        &self,
        chat_id: &str,
        context: &space_proto::ConversationSourceContext,
    ) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_source_context(chat_id, context))?)
    }

    pub fn set_chat_cwd(&self, chat_id: &str, cwd: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_cwd(chat_id, cwd))?)
    }

    pub fn set_chat_checkout(&self, chat_id: &str, checkout_id: &str) -> Result<bool, EngineError> {
        Ok(self.mutate(|doc| doc.set_chat_checkout(chat_id, checkout_id))?)
    }

    pub fn flush(&self) {
        self.inner.save_snapshot();
    }

    pub fn shutdown(&self) {
        self.inner.save_snapshot();
    }
}

impl WorkspaceHostInner {
    fn bump_changed(&self) {
        self.changed_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn publish(&self) {
        self.publish_lists();
    }

    fn publish_lists(&self) {
        let snapshot = {
            let mut doc = lock(&self.reg);
            match doc.reconcile_sidebar_pins(true) {
                Ok(true) => self.bump_changed(),
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "sidebar pin cleanup failed"),
            }
            self.publish_sidebar_preferences(&doc, true);
            doc.read_all()
        };
        match snapshot {
            Ok(state) => {
                publish_if_changed(&self.chats_tx, state.chats);
                publish_if_changed(&self.sessions_tx, state.sessions);
                publish_if_changed(&self.spaces_tx, state.spaces);
            }
            Err(err) => {
                tracing::warn!(error = %err, "registry read failed");
            }
        }
    }

    fn publish_sidebar_preferences(&self, doc: &RegistryDoc, synced: bool) {
        let preferences = doc.sidebar_preferences();
        let initialized = preferences.is_some();
        let sections = preferences
            .as_ref()
            .map(|p| p.sections.clone())
            .unwrap_or_default();
        let pins = preferences
            .map(|p| p.pinned_session_ids)
            .unwrap_or_default();
        self.sidebar_preferences_tx.send_if_modified(|current| {
            let synced = synced || current.synced;
            if current.synced == synced
                && current.initialized == initialized
                && current.pinned_session_ids == pins
                && current.sections == sections
            {
                return false;
            }
            *current = SidebarPreferencesState {
                revision: current.revision + 1,
                synced,
                initialized,
                pinned_session_ids: pins,
                sections,
            };
            true
        });
    }

    fn save_snapshot(&self) {
        if let Err(error) = self.persist_snapshot() {
            tracing::warn!(%error, "registry snapshot save failed");
        }
    }

    fn persist_snapshot(&self) -> Result<usize, EngineError> {
        let doc = lock(&self.reg);
        let bytes = doc.to_bytes()?;
        self.store
            .save_snapshot(REGISTRY_DOC_ID, &bytes)
            .map_err(|error| {
                EngineError::Other(format!("registry snapshot save failed: {error}"))
            })?;
        Ok(bytes.len())
    }
}

pub(crate) fn linked_worktree_root(path: &std::path::Path) -> Option<String> {
    let gitfile = path.join(".git");
    if !std::fs::metadata(&gitfile).ok()?.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(&gitfile).ok()?;
    let target = content
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))?
        .trim();
    let mut target = std::path::PathBuf::from(target);
    if target.is_relative() {
        target = std::fs::canonicalize(path.join(target)).ok()?;
    }
    let worktrees = target.parent()?;
    let dot_git = worktrees.parent()?;
    if worktrees.file_name()? != "worktrees" || dot_git.file_name()? != ".git" {
        return None;
    }
    Some(dot_git.parent()?.to_string_lossy().into_owned())
}

fn merge_sessions(device_id: &str, rows: &[Session], local: &[Session]) -> Vec<Session> {
    let mut merged: std::collections::HashMap<String, Session> = rows
        .iter()
        .filter(|s| s.device_id != device_id)
        .map(|s| (s.chat_id.clone(), s.clone()))
        .collect();
    for session in local {
        merged.insert(session.chat_id.clone(), session.clone());
    }
    let mut list: Vec<Session> = merged.into_values().collect();
    list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
    list
}

async fn workspace_task(weak: Weak<WorkspaceHostInner>, mut changed_rx: watch::Receiver<u64>) {
    let mut save_deadline: Option<tokio::time::Instant> = None;
    loop {
        let sleep_until = save_deadline.unwrap_or_else(tokio::time::Instant::now);
        tokio::select! {
            changed = changed_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let Some(inner) = weak.upgrade() else { break };
                inner.publish();
                if save_deadline.is_none() {
                    save_deadline = Some(
                        tokio::time::Instant::now()
                            + std::time::Duration::from_millis(SNAPSHOT_DEBOUNCE_MS),
                    );
                }
            }
            _ = tokio::time::sleep_until(sleep_until), if save_deadline.is_some() => {
                save_deadline = None;
                let Some(inner) = weak.upgrade() else { break };
                if let Err(error) = tokio::task::spawn_blocking(move || inner.save_snapshot()).await {
                    tracing::warn!(%error, "registry snapshot worker failed");
                }
            }
        }
    }
}

fn publish_if_changed<T: PartialEq>(sender: &watch::Sender<T>, value: T) {
    sender.send_if_modified(|current| {
        if *current == value {
            false
        } else {
            *current = value;
            true
        }
    });
}

fn device_name_on_boot(existing_name: Option<&str>, detected_name: &str) -> String {
    existing_name
        .filter(|name| {
            let name = name.trim();
            !name.is_empty() && name != crate::LEGACY_UNKNOWN_DEVICE_NAME
        })
        .unwrap_or(detected_name)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{device_name_on_boot, linked_worktree_root};

    #[tokio::test]
    async fn publish_keeps_unchanged_lists_quiet_and_late_subscribers_current() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),

                user_id: "test-user".into(),
                local_only: false,
            },
        )
        .unwrap();
        let chats = host.watch_chats();
        let sessions = host.watch_session_rows();
        let mut spaces = host.watch_spaces();

        host.inner.publish();
        assert!(!chats.has_changed().unwrap());
        assert!(!sessions.has_changed().unwrap());
        assert!(!spaces.has_changed().unwrap());

        host.create_space("space", "test-device", "/project", None, false)
            .unwrap();
        host.inner.publish();
        assert!(
            spaces.has_changed().unwrap(),
            "real changes must wake readers"
        );
        assert_eq!(spaces.borrow_and_update()[0].id, "space");
        assert!(!chats.has_changed().unwrap());
        assert!(!sessions.has_changed().unwrap());
        drop(spaces);

        host.rename_space("space", Some("Renamed")).unwrap();
        host.inner.publish();
        assert_eq!(
            host.watch_spaces().borrow()[0].name.as_deref(),
            Some("Renamed")
        );
    }

    #[tokio::test]
    async fn a_claimed_chat_knows_its_parent_once_its_create_lands() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),

                user_id: "test-user".into(),
                local_only: false,
            },
        )
        .unwrap();
        host.create_chat("created", None, Some("test-device"), None, None)
            .unwrap();
        assert!(!host.parent_unknown("created"));

        host.claim_chat("claimed", Some("/tmp")).unwrap();
        assert!(host.parent_unknown("claimed"));
        let mut chat = host.chat("claimed").unwrap().expect("the claimed row");
        chat.parent_chat_id = None;
        host.mutate(|doc| doc.upsert_chat(&chat)).unwrap();
        assert!(!host.parent_unknown("claimed"));
    }

    #[tokio::test]
    async fn sidebar_preferences_watch_preserves_explicit_empty_state() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let host = WorkspaceHost::open(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),

                user_id: "test-user".into(),
                local_only: false,
            },
        )
        .unwrap();
        let mut preferences = host.watch_sidebar_preferences();
        assert!(!preferences.borrow().initialized);

        host.change_sidebar_pin(&space_proto::SidebarPinChange::Unpin {
            session_id: "absent".into(),
        })
        .unwrap();
        host.inner.publish();
        assert!(preferences.has_changed().unwrap());
        let state = preferences.borrow_and_update();
        assert!(state.initialized);
        assert!(state.synced);
        assert!(state.pinned_session_ids.is_empty());
        let first_revision = state.revision;
        drop(state);
        let acknowledgement = host.sidebar_preferences_snapshot();
        assert_eq!(acknowledgement.revision, first_revision);
        assert!(
            !preferences.has_changed().unwrap(),
            "unchanged acknowledgements must not churn watches"
        );
        host.create_chat("cached", None, Some("test-device"), None, None)
            .unwrap();
        host.change_sidebar_pin(&space_proto::SidebarPinChange::Pin {
            session_id: "cached".into(),
            after: None,
            before: None,
        })
        .unwrap();
        let acknowledgement = host.sidebar_preferences_snapshot();
        assert!(acknowledgement.revision > first_revision);
        assert_eq!(*preferences.borrow(), acknowledgement);
        host.change_sidebar_pin(&space_proto::SidebarPinChange::Section {
            change: space_proto::SidebarSectionChange::Create {
                id: "focus".into(),
                name: "Focus".into(),
            },
        })
        .unwrap();
        let sections = host.sidebar_preferences_snapshot();
        assert!(sections.revision > acknowledgement.revision);
        assert_eq!(sections.sections[0].name, "Focus");
        assert_eq!(*preferences.borrow(), sections);
        host.change_sidebar_pin(&space_proto::SidebarPinChange::Section {
            change: space_proto::SidebarSectionChange::Collapse {
                id: "focus".into(),
                collapsed: true,
            },
        })
        .unwrap();
        let collapsed = host.sidebar_preferences_snapshot();
        assert!(collapsed.revision > sections.revision);
        assert!(collapsed.sections[0].collapsed);
        assert_eq!(*preferences.borrow(), collapsed);
    }

    fn save_bloated_registry(store: &space_sync::DocsStore, touches: usize) -> usize {
        use super::*;

        let mut doc = RegistryDoc::new("test-device");
        for i in 0..touches {
            doc.upsert_session(&running_session(
                Utc::now() + chrono::Duration::milliseconds(i as i64),
            ))
            .unwrap();
            doc.take_pushable();
        }
        assert_eq!(doc.pending_len(), touches);
        let bytes = doc.to_bytes().unwrap();
        store.save_snapshot(REGISTRY_DOC_ID, &bytes).unwrap();
        bytes.len()
    }

    fn running_session(at: chrono::DateTime<chrono::Utc>) -> space_proto::Session {
        space_proto::Session {
            chat_id: "chat-1".into(),
            device_id: "test-device".into(),
            status: space_proto::SessionStatus::Working,
            last_completed_turn: None,
            started_at: None,
            updated_at: at,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
        }
    }

    #[tokio::test]
    async fn local_profile_compacts_a_bloated_registry_and_never_queues() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let bloated = save_bloated_registry(&store, 5_000);
        let host = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),

                user_id: "test-user".into(),
                local_only: true,
            },
        )
        .unwrap();
        assert_eq!(host.read(|doc| doc.pending_len()), 0);
        assert_eq!(host.read_sessions().unwrap().len(), 1);

        let saved = store.load_snapshot(REGISTRY_DOC_ID).unwrap().unwrap();
        assert!(saved.len() * 100 < bloated, "{} vs {bloated}", saved.len());
        assert_eq!(
            RegistryDoc::from_bytes(&saved, "test-device")
                .unwrap()
                .pending_len(),
            0
        );

        for i in 0..100 {
            host.record_session(&running_session(Utc::now() + chrono::Duration::seconds(i)));
        }
        assert_eq!(host.read(|doc| doc.pending_len()), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn boot_compaction_reclaims_the_freed_store_pages() {
        use super::*;

        let dir = tempfile::tempdir().unwrap();
        let on_disk = || {
            ["docs.sqlite3", "docs.sqlite3-wal"]
                .iter()
                .map(|f| std::fs::metadata(dir.path().join(f)).map_or(0, |m| m.len()))
                .sum::<u64>()
        };

        let store = Arc::new(DocsStore::open(dir.path()).unwrap());

        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&RegistryDoc::new("test-device").to_bytes().unwrap()).unwrap();
        let preview = "x".repeat(8 * 1024);
        snapshot["pending"] = (0..5_000)
            .map(|i| {
                serde_json::json!({
                    "batch": format!("b-{i}"),
                    "ops": [{
                        "kind": "chats",
                        "id": "chat-1",
                        "op": "update",
                        "set": { "lastMessagePreview": preview },
                        "hlc": format!("{:013}-000000-test-device", i + 1),
                    }],
                })
            })
            .collect();
        store
            .save_snapshot(REGISTRY_DOC_ID, &serde_json::to_vec(&snapshot).unwrap())
            .unwrap();
        let bloated = on_disk();
        assert!(bloated > 40 * 1024 * 1024, "{bloated}");

        let _host = WorkspaceHost::open(
            store.clone(),
            WorkspaceHostConfig {
                device_id: "test-device".into(),
                device_name: "Test device".into(),
                platform: "macos".into(),

                user_id: "test-user".into(),
                local_only: true,
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while on_disk() * 4 > bloated {
            assert!(
                std::time::Instant::now() < deadline,
                "store not reclaimed after the boot compaction"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    #[test]
    fn boot_repairs_the_legacy_unknown_device_sentinel() {
        assert_eq!(
            device_name_on_boot(Some("unknown-device"), "MacBook Pro"),
            "MacBook Pro"
        );
    }

    #[test]
    fn boot_preserves_the_local_device_name() {
        assert_eq!(
            device_name_on_boot(Some("Local laptop"), "MacBook Pro"),
            "Local laptop"
        );
    }

    #[test]
    fn linked_worktree_resolves_to_the_checkout_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let wt = dir.path().join("clever-ember");
        std::fs::create_dir_all(root.join(".git").join("worktrees").join("clever-ember")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!(
                "gitdir: {}\n",
                root.join(".git/worktrees/clever-ember").display()
            ),
        )
        .unwrap();
        assert_eq!(
            linked_worktree_root(&wt).as_deref(),
            Some(root.to_str().unwrap())
        );
    }

    #[test]
    fn primary_checkouts_and_plain_folders_resolve_to_none() {
        let dir = tempfile::tempdir().unwrap();

        let primary = dir.path().join("primary");
        std::fs::create_dir_all(primary.join(".git")).unwrap();
        assert_eq!(linked_worktree_root(&primary), None);

        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(linked_worktree_root(&plain), None);

        let odd = dir.path().join("odd");
        std::fs::create_dir_all(&odd).unwrap();
        std::fs::write(odd.join(".git"), "gitdir: /somewhere/else\n").unwrap();
        assert_eq!(linked_worktree_root(&odd), None);
    }
}
