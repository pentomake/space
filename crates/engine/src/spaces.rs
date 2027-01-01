use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use space_proto::Space;

use crate::fs_watch::{FsWatch, FsWatchHub};
use crate::repos::Repos;
use crate::workspace_host::WorkspaceHost;

const WATCH_DEBOUNCE: Duration = Duration::from_millis(500);

const REPAIR_INTERVAL: Duration = Duration::from_secs(120);

struct SpaceEntry {
    path: PathBuf,
    kick_tx: mpsc::UnboundedSender<()>,

    folder_watch: Mutex<Option<FsWatch>>,
}

struct SpacesSyncInner {
    repos: Repos,
    workspace: WorkspaceHost,
    device_id: String,
    entries: Mutex<HashMap<String, Arc<SpaceEntry>>>,

    cancel: CancellationToken,
    supervisor: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct SpacesSync {
    inner: Arc<SpacesSyncInner>,
}

impl SpacesSync {
    pub fn start(repos: Repos, workspace: WorkspaceHost, device_id: &str) -> Self {
        let sync = Self {
            inner: Arc::new(SpacesSyncInner {
                repos,
                workspace: workspace.clone(),
                device_id: device_id.to_string(),
                entries: Mutex::new(HashMap::new()),
                cancel: CancellationToken::new(),
                supervisor: Mutex::new(None),
            }),
        };
        let task = tokio::spawn(spaces_task(
            Arc::downgrade(&sync.inner),
            workspace.watch_spaces(),
            sync.inner.cancel.clone(),
        ));
        *lock(&sync.inner.supervisor) = Some(task);
        sync
    }

    pub async fn shutdown(&self) {
        self.inner.cancel.cancel();
        let task = lock(&self.inner.supervisor).take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }

    pub async fn reconcile_now(&self) {
        let spaces = self.inner.workspace.watch_spaces().borrow().clone();
        reconcile(&self.inner, &spaces);
        for entry in lock(&self.inner.entries).values() {
            let _ = entry.kick_tx.send(());
        }
    }
}

fn reconcile(inner: &Arc<SpacesSyncInner>, spaces: &[Space]) {
    let owned: HashMap<&str, &Space> = spaces
        .iter()
        .filter(|s| s.device_id == inner.device_id)
        .map(|s| (s.id.as_str(), s))
        .collect();

    let mut entries = lock(&inner.entries);
    entries.retain(|id, _| owned.contains_key(id.as_str()));
    for (id, space) in owned {
        if entries.contains_key(id) {
            continue;
        }
        let (kick_tx, kick_rx) = mpsc::unbounded_channel();
        let entry = Arc::new(SpaceEntry {
            path: PathBuf::from(&space.path),
            kick_tx: kick_tx.clone(),
            folder_watch: Mutex::new(None),
        });
        entries.insert(id.to_string(), entry.clone());
        tokio::spawn(entry_task(
            Arc::downgrade(inner),
            id.to_string(),
            Arc::downgrade(&entry),
            kick_rx,
        ));
        let _ = kick_tx.send(());

        let weak = Arc::downgrade(&entry);
        tokio::task::spawn_blocking(move || {
            let Some(entry) = weak.upgrade() else {
                return;
            };
            let watch = watch_folder(&FsWatchHub::global(), &entry);
            *lock(&entry.folder_watch) = Some(watch);
        });
    }
}

fn watch_folder(hub: &Arc<FsWatchHub>, entry: &SpaceEntry) -> FsWatch {
    let tx = entry.kick_tx.clone();
    hub.watch(
        &entry.path,
        notify::RecursiveMode::NonRecursive,
        move |event| {
            if event.need_rescan()
                || event
                    .paths
                    .iter()
                    .any(|p| p.file_name().is_some_and(|n| n == ".git"))
            {
                let _ = tx.send(());
            }
        },
    )
}

async fn entry_task(
    inner: Weak<SpacesSyncInner>,
    space_id: String,
    entry: Weak<SpaceEntry>,
    mut kick_rx: mpsc::UnboundedReceiver<()>,
) {
    while kick_rx.recv().await.is_some() {
        loop {
            match tokio::time::timeout(WATCH_DEBOUNCE, kick_rx.recv()).await {
                Ok(Some(())) => continue,
                Ok(None) => return,
                Err(_) => break,
            }
        }
        let (Some(inner), Some(entry)) = (inner.upgrade(), entry.upgrade()) else {
            return;
        };
        check_space(&inner, &space_id, &entry.path).await;
    }
}

async fn check_space(inner: &Arc<SpacesSyncInner>, space_id: &str, path: &Path) {
    let detected = inner.repos.is_repo(path).await;
    let (checkout_id, repository_id) = if detected {
        let checkout_id = match inner.repos.checkout_identity(path).await {
            Ok(identity) => Some(identity.id),
            Err(err) => {
                tracing::debug!(space = %space_id, error = %err, "spaces: checkout identity failed");
                None
            }
        };

        let repository_id = match inner.repos.repository_identity(path).await {
            Ok(identity) => Some(Some(identity)),
            Err(err) => {
                tracing::debug!(space = %space_id, error = %err, "spaces: repository identity failed");
                None
            }
        };
        (checkout_id, repository_id)
    } else {
        (None, Some(None))
    };

    let github_repo = if detected {
        inner.repos.github_repo(path).await
    } else {
        None
    };
    let current = match inner.workspace.read_spaces() {
        Ok(spaces) => spaces.into_iter().find(|s| s.id == space_id),
        Err(err) => {
            tracing::warn!(space = %space_id, error = %err, "spaces: row read failed");
            return;
        }
    };
    let Some(current) = current else {
        return;
    };
    let repository_id = repository_id.unwrap_or_else(|| current.repository_id.clone());

    if current.git_detected == detected
        && current.checkout_id == checkout_id
        && current.repository_id == repository_id
        && current.github_repo == github_repo
    {
        return;
    }
    match inner.workspace.set_space_git(
        space_id,
        detected,
        checkout_id.as_deref(),
        repository_id.as_deref(),
        github_repo.as_deref(),
    ) {
        Ok(_) => {
            tracing::info!(space = %space_id, git = detected, "space git presence updated");
        }
        Err(err) => {
            tracing::warn!(space = %space_id, error = %err, "spaces: git stamp failed");
        }
    }
}

fn sweep_orphans(inner: &Arc<SpacesSyncInner>) {
    if !inner.workspace.registry_synced() {
        tracing::debug!("spaces: orphan sweep skipped (registry not yet synced this boot)");
        return;
    }
    let spaces = inner.workspace.watch_spaces().borrow().clone();
    let live: std::collections::HashSet<&str> = spaces.iter().map(|s| s.id.as_str()).collect();
    let chats = inner.workspace.watch_chats().borrow().clone();
    for chat in chats {
        if chat.device_id != inner.device_id {
            continue;
        }
        let Some(space_id) = chat.space_id.as_deref() else {
            continue;
        };
        if live.contains(space_id) {
            continue;
        }
        tracing::info!(chat = %chat.id, space = %space_id, "deleting orphaned chat (space gone)");
        if let Err(err) = inner.workspace.delete_chat(&chat.id) {
            tracing::warn!(chat = %chat.id, error = %err, "spaces: orphan delete failed");
        }
    }
}

async fn spaces_task(
    inner: Weak<SpacesSyncInner>,
    mut spaces_rx: watch::Receiver<Vec<Space>>,
    cancel: CancellationToken,
) {
    let mut repair = tokio::time::interval(REPAIR_INTERVAL);
    repair.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    repair.tick().await;
    {
        let Some(inner) = inner.upgrade() else { return };
        let spaces = spaces_rx.borrow().clone();
        reconcile(&inner, &spaces);
    }
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            changed = spaces_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let Some(inner) = inner.upgrade() else { break };
                let spaces = spaces_rx.borrow_and_update().clone();
                reconcile(&inner, &spaces);
            }
            _ = repair.tick() => {
                let Some(inner) = inner.upgrade() else { break };
                let spaces = spaces_rx.borrow().clone();
                reconcile(&inner, &spaces);
                for entry in lock(&inner.entries).values() {
                    let _ = entry.kick_tx.send(());
                }
                sweep_orphans(&inner);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn folder_watch_kicks_on_attach_and_git_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let (kick_tx, mut kick_rx) = mpsc::unbounded_channel();
        let entry = Arc::new(SpaceEntry {
            path: root.clone(),
            kick_tx,
            folder_watch: Mutex::new(None),
        });
        let hub = FsWatchHub::new();
        let watch = {
            let (hub, entry) = (hub.clone(), entry.clone());
            tokio::task::spawn_blocking(move || watch_folder(&hub, &entry))
                .await
                .unwrap()
        };
        tokio::time::timeout(Duration::from_secs(5), kick_rx.recv())
            .await
            .expect("going live kicks a recheck")
            .expect("kick channel open");
        assert!(watch.is_live());
        *lock(&entry.folder_watch) = Some(watch);
        tokio::time::sleep(Duration::from_millis(300)).await;
        while kick_rx.try_recv().is_ok() {}

        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(kick_rx.try_recv().is_err(), "nested churn must not kick");

        std::fs::create_dir(root.join(".git")).unwrap();
        tokio::time::timeout(Duration::from_secs(5), kick_rx.recv())
            .await
            .expect("`.git` appearing kicks a recheck")
            .expect("kick channel open");

        let (missing_tx, mut missing_rx) = mpsc::unbounded_channel();
        let missing = Arc::new(SpaceEntry {
            path: root.join("gone"),
            kick_tx: missing_tx,
            folder_watch: Mutex::new(None),
        });
        let failed = {
            let hub = hub.clone();
            tokio::task::spawn_blocking(move || {
                let watch = watch_folder(&hub, &missing);
                hub.apply();
                watch
            })
            .await
            .unwrap()
        };
        assert!(!failed.is_live(), "a vanished folder has no live watch");
        assert!(missing_rx.try_recv().is_err(), "and never signals");
    }
}
