#[cfg(not(windows))]
pub use std::process::Stdio;
#[cfg(not(windows))]
pub use tokio::process::{Child, ChildStdin, ChildStdout, Command};
#[cfg(any(windows, test))]
pub(crate) mod cmd_shim;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[cfg(any(windows, test))]
const SPAWN_RETRY_DELAYS: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(100),
    std::time::Duration::from_millis(300),
    std::time::Duration::from_millis(1000),
];

#[cfg(any(windows, test))]
fn sleep_off_runtime(delay: std::time::Duration) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| std::thread::sleep(delay));
        }
        _ => std::thread::sleep(delay),
    }
}

#[cfg(any(windows, test))]
fn spawn_retryable(error: &std::io::Error, image_age: Option<std::time::Duration>) -> bool {
    match error.raw_os_error() {
        Some(32 | 33) => true,
        Some(5) => image_age.is_some_and(|age| age < std::time::Duration::from_secs(60)),
        _ => false,
    }
}

pub(crate) fn ignores_stdin_eof(child: &mut Child) {
    #[cfg(windows)]
    child.ignore_stdin_eof();
    #[cfg(not(windows))]
    let _ = child;
}

#[cfg(unix)]
pub(crate) fn signal_target(child: &Child) -> Option<i32> {
    let pid = child.id()? as i32;

    Some(if unsafe { libc::getpgid(pid) } == pid {
        -pid
    } else {
        pid
    })
}
#[cfg(windows)]
pub(crate) fn signal_target(child: &Child) -> Option<std::sync::Arc<crate::windows_process::Job>> {
    Some(child.job.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct Tracked {
    pub(crate) pid: i32,
    start: Option<u64>,
}

#[cfg(unix)]
impl Tracked {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn now(pid: i32) -> Self {
        Self {
            pid,
            start: proc_table::start_time(pid),
        }
    }
}

#[cfg(unix)]
pub(crate) async fn descendants(root: u32) -> Vec<Tracked> {
    let mut table = tokio::task::spawn_blocking(proc_table::read)
        .await
        .unwrap_or_default();
    if table.is_empty() {
        table = ps_table().await;
    }
    tree_of(root as i32, &table)
        .into_iter()
        .map(|pid| Tracked {
            pid,
            start: table
                .iter()
                .find(|entry| entry.pid == pid)
                .and_then(|entry| entry.start),
        })
        .collect()
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcEntry {
    pid: i32,
    ppid: i32,
    start: Option<u64>,
}

#[cfg(unix)]
fn tree_of(root: i32, table: &[ProcEntry]) -> Vec<i32> {
    let mut found = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for entry in table {
            if entry.ppid == parent && entry.pid > 1 && !found.contains(&entry.pid) {
                found.push(entry.pid);
                frontier.push(entry.pid);
            }
        }
    }
    found
}

#[cfg(unix)]
async fn ps_table() -> Vec<ProcEntry> {
    let Ok(out) = tokio::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .await
    else {
        tracing::warn!("no process table (/proc or ps): agent descendants cannot be traced");
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut cols = line.split_whitespace().map(str::parse::<i32>);
            let (pid, ppid) = (cols.next()?.ok()?, cols.next()?.ok()?);
            Some(ProcEntry {
                pid,
                ppid,
                start: proc_table::start_time(pid),
            })
        })
        .collect()
}

#[cfg(unix)]
mod proc_table {
    use super::ProcEntry;

    #[cfg(target_os = "linux")]
    pub(super) fn read() -> Vec<ProcEntry> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
            .filter_map(|pid| {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                let (ppid, start) = parse_stat(&stat)?;
                Some(ProcEntry {
                    pid,
                    ppid,
                    start: Some(start),
                })
            })
            .collect()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn start_time(pid: i32) -> Option<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        parse_stat(&stat).map(|(_, start)| start)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn read() -> Vec<ProcEntry> {
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }

        let mut pids = vec![0 as libc::pid_t; count as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;

        let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if filled <= 0 {
            return Vec::new();
        }
        pids.truncate((filled as usize).min(pids.len()));
        pids.into_iter()
            .filter_map(|pid| {
                let info = bsd_info(pid)?;
                Some(ProcEntry {
                    pid,
                    ppid: info.pbi_ppid as i32,
                    start: Some(start_of(&info)),
                })
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn start_time(pid: i32) -> Option<u64> {
        bsd_info(pid).map(|info| start_of(&info))
    }

    #[cfg(target_os = "macos")]
    fn bsd_info(pid: i32) -> Option<libc::proc_bsdinfo> {
        unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let written = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            );
            (written == size).then_some(info)
        }
    }

    #[cfg(target_os = "macos")]
    fn start_of(info: &libc::proc_bsdinfo) -> u64 {
        info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn read() -> Vec<ProcEntry> {
        Vec::new()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn start_time(_pid: i32) -> Option<u64> {
        None
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn parse_stat(stat: &str) -> Option<(i32, u64)> {
        let rest = &stat[stat.rfind(')')? + 1..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
    }
}

#[cfg(unix)]
fn still_same(pid: i32, recorded: Option<u64>) -> bool {
    match recorded {
        Some(start) => proc_table::start_time(pid) == Some(start),

        None => (unsafe { libc::kill(pid, 0) }) == 0,
    }
}

#[cfg(unix)]
pub(crate) async fn terminate_tree(tracked: &[Tracked], grace: std::time::Duration) {
    let recorded: Vec<(i32, Option<u64>)> = tracked
        .iter()
        .map(|process| (process.pid, process.start))
        .collect();

    let targets: Vec<(i32, Option<u64>)> = recorded
        .iter()
        .filter(|&&(pid, start)| still_same(pid, start))
        .map(|&(pid, start)| {
            if unsafe { libc::getpgid(pid) } == pid {
                (-pid, start)
            } else {
                (pid, start)
            }
        })
        .collect();

    let alive = |target: i32| unsafe { libc::kill(target, 0) } == 0;

    let current = |&(target, start): &(i32, Option<u64>)| {
        if target < 0 {
            alive(target)
        } else {
            still_same(target, start)
        }
    };
    for target in &targets {
        if current(target) {
            crate::send_signal(&target.0, crate::Signal::Term);
        }
    }
    let deadline = tokio::time::Instant::now() + grace;
    while targets.iter().any(current) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    for target in &targets {
        if current(target) {
            crate::send_signal(&target.0, crate::Signal::Kill);
        }
    }
}

#[cfg(test)]
#[test]
fn a_spawn_retry_wait_does_not_stall_the_runtime() {
    use std::time::Duration;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let ticker = tokio::spawn(async {
            let mut ticks = 0;
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                ticks += 1;
            }
            ticks
        });

        tokio::spawn(async { sleep_off_runtime(Duration::from_millis(400)) });
        let ticks = tokio::time::timeout(Duration::from_millis(300), ticker).await;
        assert_eq!(ticks.ok().and_then(Result::ok), Some(5));
        tokio::task::spawn_blocking(|| sleep_off_runtime(Duration::from_millis(1)))
            .await
            .unwrap();
    });
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async { sleep_off_runtime(Duration::from_millis(1)) });
    sleep_off_runtime(Duration::from_millis(1));
}

#[cfg(test)]
#[test]
fn windows_spawn_retries_only_sharing_failures_and_fresh_images() {
    use std::io::Error;
    use std::time::Duration;
    let fresh = Some(Duration::from_secs(5));
    let old = Some(Duration::from_secs(3600));
    assert!(spawn_retryable(&Error::from_raw_os_error(32), old));
    assert!(spawn_retryable(&Error::from_raw_os_error(33), None));
    assert!(spawn_retryable(&Error::from_raw_os_error(5), fresh));
    assert!(!spawn_retryable(&Error::from_raw_os_error(5), old));
    assert!(!spawn_retryable(&Error::from_raw_os_error(5), None));

    assert!(!spawn_retryable(&Error::from_raw_os_error(2), fresh));
    assert!(!spawn_retryable(&Error::from_raw_os_error(193), fresh));
    assert_eq!(SPAWN_RETRY_DELAYS.len(), 3);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tree_teardown_reaches_shells_in_their_own_process_group() {
        struct Reap(i32);
        impl Drop for Reap {
            fn drop(&mut self) {
                unsafe { libc::kill(self.0, libc::SIGKILL) };
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");

        let script = format!(
            "python3 -c 'import os, time; os.setpgid(0, 0); open(\"{}\", \"w\").write(str(os.getpid())); time.sleep(60)' & sleep 60",
            ready.display()
        );
        let mut parent = tokio::process::Command::new("sh")
            .args(["-c", &script])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let root = parent.id().unwrap();
        let mut shell = None;
        for _ in 0..250 {
            if let Some(pid) = std::fs::read_to_string(&ready)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                shell = Some(pid);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let shell = shell.expect("the shell leads its own process group");
        let _reap = Reap(shell);
        assert_eq!(unsafe { libc::getpgid(shell) }, shell);
        let tree = descendants(root).await;
        assert!(tree.iter().any(|found| found.pid == shell), "{tree:?}");

        parent.kill().await.unwrap();
        assert_eq!(unsafe { libc::kill(shell, 0) }, 0, "orphan survives");
        terminate_tree(&tree, std::time::Duration::from_secs(2)).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_ne!(unsafe { libc::kill(shell, 0) }, 0, "orphan ended");
    }

    #[test]
    fn proc_stat_fields_survive_hostile_command_names() {
        let stat = "4242 (evil) (name) S 17 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 10";
        assert_eq!(proc_table::parse_stat(stat), Some((17, 987654)));
        assert_eq!(proc_table::parse_stat("4242 (truncated) S 17"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn native_table_finds_children_with_start_times() {
        let mut child = tokio::process::Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap() as i32;
        let table = proc_table::read();
        let me = std::process::id() as i32;
        let entry = table
            .iter()
            .find(|entry| entry.pid == pid)
            .expect("child in the native table");
        assert_eq!(entry.ppid, me);
        assert!(entry.start.is_some());
        assert_eq!(proc_table::start_time(pid), entry.start);
        assert!(tree_of(me, &table).contains(&pid));
        child.kill().await.unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn teardown_skips_a_pid_that_was_reused() {
        let mut child = tokio::process::Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap() as i32;
        let start = proc_table::start_time(pid).unwrap();
        let impostor = Tracked {
            pid,
            start: Some(start + 1),
        };
        terminate_tree(&[impostor], std::time::Duration::from_millis(200)).await;
        assert!(
            child.try_wait().unwrap().is_none(),
            "an impostor pid was signaled"
        );
        terminate_tree(&[Tracked::now(pid)], std::time::Duration::from_millis(200)).await;
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
            .await
            .expect("the verified process is ended")
            .unwrap();
        assert!(!status.success());
    }

    #[tokio::test]
    async fn unix_launch_retains_tokio_types_and_output() {
        let mut command: tokio::process::Command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("--list")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let child: tokio::process::Child = command.spawn().unwrap();
        let result = child.wait_with_output().await.unwrap();
        assert!(result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .contains("unix_launch_retains_tokio_types_and_output")
        );
        let result = command.output().await.unwrap();
        assert!(result.status.success());
        assert!(!result.stdout.is_empty());
    }
}

pub(crate) mod owned;
