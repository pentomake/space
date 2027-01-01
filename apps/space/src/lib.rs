pub mod background;
pub mod paths;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn spawn_malloc_trimmer() {
    const PERIOD: std::time::Duration = std::time::Duration::from_secs(60);
    let spawned = std::thread::Builder::new()
        .name("malloc-trim".into())
        .spawn(|| {
            loop {
                std::thread::sleep(PERIOD);
                let started = std::time::Instant::now();

                let released = unsafe { libc::malloc_trim(0) } != 0;
                tracing::debug!(released, elapsed = ?started.elapsed(), "malloc_trim");
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "malloc trimmer not started");
    }
}

pub fn engine_config_from_env() -> space_engine::EngineConfig {
    space_engine::EngineConfig {
        data_dir: paths::data_dir(),
        ipc_port: std::env::var("SPACE_IPC_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(27654),
        default_harness: harness_from_env(),
    }
}

pub fn harness_from_env() -> space_engine::HarnessId {
    match std::env::var("SPACE_HARNESS").as_deref().map(str::trim) {
        Ok("mock") => space_engine::HarnessId::Mock,
        Ok("codex") => space_engine::HarnessId::Codex,
        Ok("cursor") => space_engine::HarnessId::Cursor,
        Ok("devin") => space_engine::HarnessId::Devin,
        Ok("grok") => space_engine::HarnessId::Grok,
        Ok("hermes") => space_engine::HarnessId::Hermes,
        Ok("pi") => space_engine::HarnessId::Pi,
        Ok("antigravity") => space_engine::HarnessId::Antigravity,
        Ok("muse") => space_engine::HarnessId::Muse,
        _ => space_engine::HarnessId::ClaudeCode,
    }
}

pub fn init_logging(long_running: bool, mode: &str, stderr_only: bool) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let default_filter = if long_running {
        "info,loro_internal=warn,loro=warn"
    } else {
        "warn"
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| default_filter.into());
    if stderr_only {
        tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(std::io::stderr),
            )
            .init();
        return;
    }
    let log_file = long_running
        .then(|| open_log_file(mode))
        .flatten()
        .map(|(file, path)| RotatingLog::new(file, path, LOG_LIMIT));
    let registry = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer());
    match log_file {
        Some(file) => registry
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(std::sync::Arc::new(file)),
            )
            .init(),
        None => registry.init(),
    }
}

pub fn long_running_setup() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(panic = %info,
            backtrace = %std::backtrace::Backtrace::force_capture(),
            "application panic");
        default_hook(info);
    }));
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    spawn_malloc_trimmer();
}

pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut config = space_mcp::McpConfig::from_env();

    config.data_dir.get_or_insert_with(paths::data_dir);
    runtime.block_on(space_mcp::run(config))
}

pub fn open_log_file(mode: &str) -> Option<(std::fs::File, std::path::PathBuf)> {
    let dir = paths::data_dir().join("logs");
    open_log_file_in(&dir, mode)
}

const LOG_LIMIT: u64 = 64 * 1024 * 1024;

pub struct RotatingLog {
    state: std::sync::Mutex<LogState>,
    path: std::path::PathBuf,
    limit: u64,
}

struct LogState {
    file: std::fs::File,
    written: u64,
}

impl RotatingLog {
    pub fn new(file: std::fs::File, path: std::path::PathBuf, limit: u64) -> Self {
        let written = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        Self {
            state: std::sync::Mutex::new(LogState { file, written }),
            path,
            limit,
        }
    }

    fn rotate(&self, state: &mut LogState) {
        use std::io::Write as _;
        let _ = state.file.flush();

        state.written = 0;
        let mut old = self.path.clone().into_os_string();
        old.push(".old");

        if std::fs::rename(&self.path, &old).is_err() {
            return;
        }
        if let Ok(file) = std::fs::File::create(&self.path) {
            #[cfg(unix)]
            {
                use std::os::unix::io::AsRawFd;
                unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            }
            state.file = file;
        }
    }
}

impl std::io::Write for &RotatingLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.written >= self.limit {
            self.rotate(&mut state);
        }
        let written = state.file.write(buf)?;
        state.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .file
            .flush()
    }
}

fn open_log_file_in(
    dir: &std::path::Path,
    mode: &str,
) -> Option<(std::fs::File, std::path::PathBuf)> {
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("space-{mode}.log"));
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let preexisting = path.exists();
        let existing = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .ok()?;
        let rc = unsafe { libc::flock(existing.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let overflow = dir.join(format!("space-{mode}.{}.log", std::process::id()));
            return std::fs::File::create(&overflow)
                .ok()
                .map(|file| (file, overflow));
        }

        drop(existing);
        if preexisting {
            let _ = std::fs::rename(&path, dir.join(format!("space-{mode}.log.old")));
        }
        let file = std::fs::File::create(&path).ok()?;
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        sweep_stale_pid_logs(dir, mode);
        Some((file, path))
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::rename(&path, dir.join(format!("space-{mode}.log.old")));
        std::fs::File::create(&path).ok().map(|file| (file, path))
    }
}

#[cfg(test)]
mod rotating_log_tests {
    use super::RotatingLog;
    use std::io::Write as _;

    #[test]
    fn a_log_past_its_limit_moves_to_old_and_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("space-engine.log");
        let file = std::fs::File::create(&path).unwrap();
        let log = RotatingLog::new(file, path.clone(), 100);
        let mut writer = &log;
        writer.write_all(&[b'a'; 120]).unwrap();

        writer.write_all(b"fresh\n").unwrap();
        writer.flush().unwrap();
        let old = dir.path().join("space-engine.log.old");
        assert_eq!(std::fs::metadata(&old).unwrap().len(), 120);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fresh\n");
    }
}

#[cfg(all(test, unix))]
mod log_file_tests {
    use super::open_log_file_in;

    #[test]
    fn second_launch_never_rotates_a_live_processes_log() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();

        let first = open_log_file_in(dir, "headed").expect("first log");
        assert!(dir.join("space-headed.log").is_file());

        let second = open_log_file_in(dir, "headed").expect("second log");
        let pid_path = dir.join(format!("space-headed.{}.log", std::process::id()));
        assert!(pid_path.is_file(), "expected pid-suffixed overflow log");
        assert!(
            !dir.join("space-headed.log.old").exists(),
            "live canonical log must not be rotated away"
        );
        drop(second);

        drop(first);
        let third = open_log_file_in(dir, "headed").expect("third log");
        assert!(
            dir.join("space-headed.log.old").is_file(),
            "rotation resumes"
        );
        drop(third);
    }
}

#[cfg(unix)]
fn sweep_stale_pid_logs(dir: &std::path::Path, mode: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("space-{mode}.");
    let week = std::time::Duration::from_secs(7 * 24 * 60 * 60);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(middle) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".log"))
        else {
            continue;
        };
        if !middle.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > week);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
