use chrono::{DateTime, Utc};
use space_proto::Session;
use space_proto::view::{Indicator, effective_indicator};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarProgress {
    #[default]
    None,

    Busy,
}

pub fn progress_from_sessions(sessions: &[Session], now: DateTime<Utc>) -> TaskbarProgress {
    if sessions
        .iter()
        .any(|session| effective_indicator(Some(session), now) == Indicator::Working)
    {
        TaskbarProgress::Busy
    } else {
        TaskbarProgress::None
    }
}

pub fn set(window: &gpui::Window, progress: TaskbarProgress) {
    #[cfg(windows)]
    platform::set(window, progress);
    #[cfg(not(windows))]
    {
        let _ = (window, progress);
    }
}

#[cfg(windows)]
mod platform {
    use super::TaskbarProgress;
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass,
        TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPFLAG, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, WM_NCDESTROY};

    const SUBCLASS_ID: usize = 0x5350_5442;

    struct Job {
        hwnd: isize,
        progress: TaskbarProgress,

        reset: bool,
    }

    thread_local! {

        static SHOWN: RefCell<HashMap<isize, TaskbarProgress>> =
            RefCell::new(HashMap::default());
    }

    thread_local! {

        static HANDLELESS: RefCell<HashSet<gpui::WindowId>> =
            RefCell::new(HashSet::default());
    }

    fn hwnd_of(window: &gpui::Window) -> Option<HWND> {
        let id = window.window_handle().window_id();
        if HANDLELESS.with(|ids| ids.borrow().contains(&id)) {
            return None;
        }
        let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            HasWindowHandle::window_handle(window)
                .ok()
                .and_then(|handle| match handle.as_raw() {
                    RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
                    _ => None,
                })
        }));
        match extracted {
            Ok(hwnd) => hwnd,
            Err(_) => {
                HANDLELESS.with(|ids| {
                    ids.borrow_mut().insert(id);
                });
                None
            }
        }
    }

    pub(super) fn set(window: &gpui::Window, progress: TaskbarProgress) {
        let Some(hwnd) = hwnd_of(window) else {
            return;
        };
        let key = hwnd.0 as isize;
        let was_shown = SHOWN.with(|shown| {
            let mut shown = shown.borrow_mut();
            match shown.get(&key) {
                Some(current) if *current == progress => None,
                Some(_) => {
                    shown.insert(key, progress);
                    Some(true)
                }
                None if progress == TaskbarProgress::None => None,
                None => {
                    shown.insert(key, progress);
                    Some(false)
                }
            }
        });
        let Some(was_shown) = was_shown else {
            return;
        };
        if !was_shown {
            unsafe {
                let _ = SetWindowSubclass(hwnd, Some(procedure), SUBCLASS_ID, 0);
            }
        }
        send(Job {
            hwnd: key,
            progress,
            reset: !was_shown,
        });
    }

    fn button_created() -> u32 {
        static MESSAGE: OnceLock<u32> = OnceLock::new();

        *MESSAGE.get_or_init(|| unsafe {
            RegisterWindowMessageW(windows::core::w!("TaskbarButtonCreated"))
        })
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if msg == WM_NCDESTROY {
            SHOWN.with(|shown| {
                if let Ok(mut shown) = shown.try_borrow_mut() {
                    shown.remove(&(hwnd.0 as isize));
                }
            });

            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(procedure), SUBCLASS_ID);
            }
        } else if msg == button_created() {
            let current = SHOWN.with(|shown| {
                shown
                    .try_borrow()
                    .ok()
                    .and_then(|shown| shown.get(&(hwnd.0 as isize)).copied())
            });
            if let Some(progress) = current {
                send(Job {
                    hwnd: hwnd.0 as isize,
                    progress,
                    reset: true,
                });
            }
        }

        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    fn send(job: Job) {
        static SENDER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
        let sender = SENDER.get_or_init(|| {
            let (to, from) = channel();
            if let Err(error) = std::thread::Builder::new()
                .name("space-taskbar".into())
                .spawn(move || run(from))
            {
                tracing::warn!(%error, "taskbar worker thread failed to start");
            }
            Mutex::new(to)
        });
        let _ = sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(job);
    }

    fn run(from: Receiver<Job>) {
        if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
            tracing::warn!("taskbar worker could not initialise COM");
            return;
        }

        let list: ITaskbarList3 =
            match unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) } {
                Ok(list) => list,
                Err(error) => {
                    tracing::warn!(%error, "taskbar shell object unavailable");
                    return;
                }
            };
        if let Err(error) = unsafe { list.HrInit() } {
            tracing::warn!(%error, "taskbar shell object failed to initialise");
            return;
        }
        let mut shown: HashMap<isize, TaskbarProgress> = HashMap::new();
        while let Ok(first) = from.recv() {
            let mut batch = vec![first];
            for _ in 1..64 {
                let Ok(next) = from.try_recv() else { break };
                if let Some(prev) = batch.iter_mut().find(|job| job.hwnd == next.hwnd) {
                    prev.reset |= next.reset;
                    prev.progress = next.progress;
                } else {
                    batch.push(next);
                }
            }
            for job in batch {
                apply(&list, &mut shown, job);
            }
        }
    }

    fn apply(list: &ITaskbarList3, shown: &mut HashMap<isize, TaskbarProgress>, job: Job) {
        if !job.reset && shown.get(&job.hwnd) == Some(&job.progress) {
            return;
        }
        shown.insert(job.hwnd, job.progress);
        let flag: TBPFLAG = match job.progress {
            TaskbarProgress::None => TBPF_NOPROGRESS,
            TaskbarProgress::Busy => TBPF_INDETERMINATE,
        };
        let hwnd = HWND(job.hwnd as *mut _);

        unsafe {
            let _ = list.SetProgressState(hwnd, flag);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_proto::{Session, SessionStatus};

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000).unwrap()
    }

    fn session(chat_id: &str, status: SessionStatus, updated_at: DateTime<Utc>) -> Session {
        serde_json::from_value(serde_json::json!({
            "chatId": chat_id,
            "deviceId": "d1",
            "status": status,
            "startedAt": null,
            "updatedAt": updated_at.to_rfc3339(),
        }))
        .unwrap()
    }

    fn session_with_terminal(
        chat_id: &str,
        status: SessionStatus,
        updated_at: DateTime<Utc>,
        terminal_state: &str,
    ) -> Session {
        serde_json::from_value(serde_json::json!({
            "chatId": chat_id,
            "deviceId": "d1",
            "status": status,
            "startedAt": null,
            "updatedAt": updated_at.to_rfc3339(),
            "terminalActivity": {
                "terminalId": "t1",
                "report": { "id": "", "state": terminal_state },
                "updatedAt": updated_at.to_rfc3339(),
            },
        }))
        .unwrap()
    }

    #[test]
    fn working_is_busy() {
        let now = now();
        let working = session("c1", SessionStatus::Working, now);
        assert_eq!(
            progress_from_sessions(&[working], now),
            TaskbarProgress::Busy
        );
        let idle = session("c1", SessionStatus::Idle, now);
        assert_eq!(progress_from_sessions(&[idle], now), TaskbarProgress::None);
    }

    #[test]
    fn awaiting_and_errored_are_not_busy() {
        let now = now();
        for status in [SessionStatus::AwaitingInput, SessionStatus::Errored] {
            let session = session("c1", status, now);
            assert_eq!(
                progress_from_sessions(&[session], now),
                TaskbarProgress::None,
                "{status:?} must not light the bar"
            );
        }
    }

    #[test]
    fn any_working_session_is_busy() {
        let now = now();
        let sessions = vec![
            session("c1", SessionStatus::Idle, now),
            session("c2", SessionStatus::Working, now),
        ];
        assert_eq!(
            progress_from_sessions(&sessions, now),
            TaskbarProgress::Busy
        );
    }

    #[test]
    fn terminal_working_is_busy_and_blocked_is_not() {
        let now = now();
        let working = session_with_terminal("c1", SessionStatus::Idle, now, "working");
        assert_eq!(
            progress_from_sessions(&[working], now),
            TaskbarProgress::Busy
        );
        let blocked = session_with_terminal("c1", SessionStatus::Idle, now, "blocked");
        assert_eq!(
            progress_from_sessions(&[blocked], now),
            TaskbarProgress::None
        );
    }

    #[test]
    fn stale_working_shows_no_bar() {
        let now = now();
        let stale = now - chrono::TimeDelta::milliseconds(space_proto::view::SESSION_STALE_MS + 1);
        let working = session("c1", SessionStatus::Working, stale);
        assert_eq!(
            progress_from_sessions(&[working], now),
            TaskbarProgress::None
        );
    }
}
