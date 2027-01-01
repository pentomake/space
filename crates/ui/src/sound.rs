use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const DISABLE_ENV: &str = "SPACE_DISABLE_SOUND";
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(any(target_os = "macos", target_os = "linux"))]
static SOUND_APPSHOT: &[u8] = include_bytes!("../assets/sounds/appshot.wav");

static SOUND_DONE: &[u8] = include_bytes!("../assets/sounds/done.wav");
static SOUND_REQUEST: &[u8] = include_bytes!("../assets/sounds/request.wav");
static SOUND_ATTENTION: &[u8] = include_bytes!("../assets/sounds/attention.wav");
static SOUND_VOICE_START: &[u8] = include_bytes!("../assets/sounds/voice-start.wav");
static SOUND_VOICE_END: &[u8] = include_bytes!("../assets/sounds/voice-end.wav");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Done,

    Request,

    Attention,
}

pub fn play(sound: Sound) {
    let data = match sound {
        Sound::Done => SOUND_DONE,
        Sound::Request => SOUND_REQUEST,
        Sound::Attention => SOUND_ATTENTION,
    };
    play_in_background(data);
}

pub fn play_voice(start: bool) {
    play_in_background(if start {
        SOUND_VOICE_START
    } else {
        SOUND_VOICE_END
    });
}

pub fn play_appshot() {
    if std::env::var_os(DISABLE_ENV).is_none() {
        #[cfg(target_os = "macos")]
        if !macos_player::play(SOUND_APPSHOT) {
            play_in_background(SOUND_APPSHOT);
        }
        #[cfg(target_os = "linux")]
        play_in_background(SOUND_APPSHOT);
    }
}

pub fn prepare_appshot() {
    #[cfg(target_os = "macos")]
    if std::env::var_os(DISABLE_ENV).is_none() {
        macos_player::sender();
    }
}

pub fn prepare() {
    if std::env::var_os(DISABLE_ENV).is_none() {
        #[cfg(target_os = "macos")]
        let _ = macos_player::sender();
        #[cfg(target_os = "linux")]
        let _ = linux_player::sender();
    }
}

#[cfg(target_os = "macos")]
mod macos_player {
    use objc::rc::{StrongPtr, autoreleasepool};
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    use std::collections::HashMap;
    use std::sync::{OnceLock, mpsc};

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    pub(super) fn sender() -> Option<&'static mpsc::SyncSender<&'static [u8]>> {
        static SENDER: OnceLock<Option<mpsc::SyncSender<&'static [u8]>>> = OnceLock::new();
        SENDER
            .get_or_init(|| {
                let (tx, rx) = mpsc::sync_channel::<&'static [u8]>(4);
                std::thread::Builder::new()
                    .name("space-audio".into())
                    .spawn(move || {
                        let mut players: HashMap<usize, Option<StrongPtr>> = HashMap::new();
                        for data in [
                            super::SOUND_APPSHOT,
                            super::SOUND_DONE,
                            super::SOUND_REQUEST,
                            super::SOUND_ATTENTION,
                            super::SOUND_VOICE_START,
                            super::SOUND_VOICE_END,
                        ] {
                            players.insert(data.as_ptr() as usize, autoreleasepool(|| load(data)));
                        }
                        while let Ok(data) = rx.recv() {
                            if std::env::var_os(super::DISABLE_ENV).is_some() {
                                continue;
                            }
                            let started = std::time::Instant::now();
                            let player = players
                                .entry(data.as_ptr() as usize)
                                .or_insert_with(|| autoreleasepool(|| load(data)));
                            let played = player.as_ref().is_some_and(|player| {
                                autoreleasepool(|| unsafe {
                                    let _: () = msg_send![**player, pause];
                                    let _: () = msg_send![**player, setCurrentTime: 0.0_f64];
                                    let played: bool = msg_send![**player, play];
                                    played
                                })
                            });
                            tracing::debug!(
                                elapsed_ms = started.elapsed().as_millis(),
                                played,
                                "native playback requested"
                            );
                            if !played {
                                let _ = super::play_bytes(data);
                            }
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()
    }

    fn load(data: &'static [u8]) -> Option<StrongPtr> {
        let player = decode(data)?;
        let ready: bool = unsafe { msg_send![*player, prepareToPlay] };
        if !ready {
            tracing::warn!("Could not prepare native audio; using system player");
            return None;
        }
        Some(player)
    }

    fn decode(bytes: &[u8]) -> Option<StrongPtr> {
        unsafe {
            let data: *mut Object = msg_send![class!(NSData),
                dataWithBytes: bytes.as_ptr()
                length: bytes.len()];
            let allocated: *mut Object = msg_send![class!(AVAudioPlayer), alloc];
            let mut error: *mut Object = std::ptr::null_mut();
            let player: *mut Object = msg_send![allocated, initWithData: data error: &mut error];
            if player.is_null() {
                tracing::warn!("Could not decode native audio; using system player");
                return None;
            }
            Some(StrongPtr::new(player))
        }
    }

    #[test]
    fn embedded_appshot_decodes_natively_without_playback() {
        autoreleasepool(|| {
            let player = decode(super::SOUND_APPSHOT)
                .expect("embedded Appshot should decode in AVAudioPlayer");
            let duration: f64 = unsafe { msg_send![*player, duration] };
            let playing: bool = unsafe { msg_send![*player, isPlaying] };
            assert!((duration - 0.006).abs() < 0.001);
            assert!(!playing);
        });
    }

    pub(super) fn play(data: &'static [u8]) -> bool {
        matches!(
            sender().map(|tx| tx.try_send(data)),
            Some(Ok(()) | Err(mpsc::TrySendError::Full(_)))
        )
    }
}

fn play_in_background(data: &'static [u8]) {
    if std::env::var_os(DISABLE_ENV).is_some() {
        return;
    }
    std::thread::spawn(move || {
        #[cfg(windows)]
        if play_windows_async(data) {
            return;
        }

        #[cfg(target_os = "macos")]
        if macos_player::play(data) {
            return;
        }
        #[cfg(target_os = "linux")]
        if linux_player::play(data) {
            return;
        }
        if let Err(err) = play_bytes(data) {
            tracing::debug!(error = %err, "sound playback failed");
        }
    });
}

fn play_bytes(data: &[u8]) -> Result<(), String> {
    let (mut file, tmp) = create_temp_file().map_err(|e| e.to_string())?;
    file.write_all(data).map_err(|e| e.to_string())?;
    drop(file);
    let result = run_player(&tmp.path);
    drop(tmp);
    result
}

struct TempSoundFile {
    path: PathBuf,
}

impl Drop for TempSoundFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn create_temp_file() -> std::io::Result<(std::fs::File, TempSoundFile)> {
    for _ in 0..128 {
        let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("space-sound-{}-{id}.wav", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, TempSoundFile { path })),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not reserve a notification sound file",
    ))
}

#[cfg(windows)]
fn play_windows_async(data: &'static [u8]) -> bool {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    use windows::core::PCWSTR;
    if data.is_empty() {
        return false;
    }

    let played = unsafe {
        PlaySoundW(
            PCWSTR(data.as_ptr().cast::<u16>()),
            None,
            SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
        )
    };
    played.as_bool()
}

#[cfg(target_os = "macos")]
fn run_player(path: &Path) -> Result<(), String> {
    run_checked("afplay", &[], path)
}

#[cfg(windows)]
fn run_player(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let script = "(New-Object Media.SoundPlayer $env:SPACE_SOUND_PATH).PlaySync()";
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .env("SPACE_SOUND_PATH", path)
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| format!("powershell failed: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("powershell exited with {}", output.status))
    }
}

#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
mod linux_player {
    use std::io::Write;
    use std::process::{Child, Command, Stdio};
    use std::sync::OnceLock;
    use std::sync::mpsc;

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Params {
        rate: u32,
        channels: u16,
    }

    pub(super) fn play(data: &'static [u8]) -> bool {
        matches!(
            sender().map(|tx| tx.try_send(data)),
            Some(Ok(()) | Err(mpsc::TrySendError::Full(_)))
        )
    }

    pub(super) fn sender() -> Option<&'static mpsc::SyncSender<&'static [u8]>> {
        static SENDER: OnceLock<Option<mpsc::SyncSender<&'static [u8]>>> = OnceLock::new();
        SENDER
            .get_or_init(|| {
                let (tx, rx) = mpsc::sync_channel::<&'static [u8]>(4);
                std::thread::Builder::new()
                    .name("space-audio".into())
                    .spawn(move || run(rx))
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()
    }

    fn run(rx: mpsc::Receiver<&'static [u8]>) {
        let mut child: Option<Child> = None;
        let mut current: Option<Params> = None;

        if let Some((params, _)) = parse_wav(super::SOUND_DONE) {
            child = spawn_child(params);
            if child.is_some() {
                current = Some(params);
            }
        }
        while let Ok(data) = rx.recv() {
            if std::env::var_os(super::DISABLE_ENV).is_some() {
                continue;
            }
            let Some((params, pcm)) = parse_wav(data) else {
                let _ = super::play_bytes(data);
                continue;
            };
            if current != Some(params) {
                if let Some(mut old) = child.take() {
                    let _ = old.kill();
                    let _ = old.wait();
                }
                child = spawn_child(params);
                current = child.is_some().then_some(params);
            }
            let written = match child.as_mut().and_then(|child| child.stdin.as_mut()) {
                Some(stdin) => stdin.write_all(pcm).and_then(|()| stdin.flush()).is_ok(),
                None => false,
            };
            if !written {
                child = None;
                current = None;
                let _ = super::play_bytes(data);
            }
        }
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn spawn_child(params: Params) -> Option<Child> {
        let rate = params.rate.to_string();
        let channels = params.channels.to_string();
        let players: [(&str, Vec<&str>); 3] = [
            (
                "pacat",
                vec![
                    "--playback",
                    "--raw",
                    "--format=s16le",
                    "--rate",
                    &rate,
                    "--channels",
                    &channels,
                ],
            ),
            (
                "paplay",
                vec![
                    "--raw",
                    "--format=s16le",
                    "--rate",
                    &rate,
                    "--channels",
                    &channels,
                    "-",
                ],
            ),
            (
                "pw-cat",
                vec![
                    "--playback",
                    "--raw",
                    "--format=s16le",
                    "--rate",
                    &rate,
                    "--channels",
                    &channels,
                ],
            ),
        ];
        for (program, args) in players {
            match Command::new(program)
                .args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => return Some(child),
                Err(_) => continue,
            }
        }
        None
    }

    fn parse_wav(data: &[u8]) -> Option<(Params, &[u8])> {
        if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
            return None;
        }
        let mut params = None;
        let mut pcm = None;
        let mut offset = 12usize;
        while offset + 8 <= data.len() {
            let id = &data[offset..offset + 4];
            let size = u32::from_le_bytes([
                data[offset + 4],
                data[offset + 5],
                data[offset + 6],
                data[offset + 7],
            ]) as usize;
            let body = offset + 8;
            if body + size > data.len() {
                break;
            }
            if id == b"fmt " && size >= 16 {
                let format = u16::from_le_bytes([data[body], data[body + 1]]);
                let channels = u16::from_le_bytes([data[body + 2], data[body + 3]]);
                let rate = u32::from_le_bytes([
                    data[body + 4],
                    data[body + 5],
                    data[body + 6],
                    data[body + 7],
                ]);
                let bits = u16::from_le_bytes([data[body + 14], data[body + 15]]);
                if format == 1 && bits == 16 && channels > 0 && rate > 0 {
                    params = Some(Params { rate, channels });
                }
            } else if id == b"data" {
                pcm = Some(&data[body..body + size]);
                break;
            }
            offset = body + size + (size % 2);
        }
        Some((params?, pcm?))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn embedded_cues_parse_as_uniform_pcm() {
            for data in [
                super::super::SOUND_DONE,
                super::super::SOUND_REQUEST,
                super::super::SOUND_ATTENTION,
                super::super::SOUND_VOICE_START,
                super::super::SOUND_VOICE_END,
            ] {
                let (params, pcm) = parse_wav(data).expect("embedded cue parses");
                assert_eq!(params.rate, 48_000);
                assert_eq!(params.channels, 2);
                assert!(!pcm.is_empty());
            }
        }

        #[test]
        fn garbage_is_rejected() {
            assert!(parse_wav(b"not a wav").is_none());
            assert!(parse_wav(&[]).is_none());
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run_player(path: &Path) -> Result<(), String> {
    let players: &[(&str, &[&str])] = &[
        ("paplay", &[]),
        ("pw-play", &[]),
        ("aplay", &["-q"]),
        ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
        ("mpv", &["--no-video", "--really-quiet"]),
    ];
    let mut errors = Vec::new();
    for (program, args) in players {
        match run_checked(program, args, path) {
            Ok(()) => return Ok(()),
            Err(err) => errors.push(err),
        }
    }
    Err(format!("no audio player available: {}", errors.join("; ")))
}

#[cfg(not(windows))]
fn run_checked(program: &str, args: &[&str], path: &Path) -> Result<(), String> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{program} exited with {status}")),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{program} timed out"));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program}: {err}"));
            }
        }
    }
}

pub(crate) use space_engine::desktop_notify::{Ping, SessionNotificationState};

impl From<Ping> for Sound {
    fn from(ping: Ping) -> Self {
        match ping {
            Ping::Done => Sound::Done,
            Ping::Request => Sound::Request,
            Ping::Attention => Sound::Attention,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct AttentionSoundGate {
    last_played: Option<Instant>,
}

impl AttentionSoundGate {
    const COALESCE: Duration = Duration::from_millis(250);

    pub(crate) fn should_play(&mut self, now: Instant) -> bool {
        if self
            .last_played
            .is_some_and(|last| now.duration_since(last) < Self::COALESCE)
        {
            return false;
        }
        self.last_played = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_files_are_exclusive_and_cleaned_up() {
        let (first_file, first) = create_temp_file().expect("reserve first temp file");
        let (second_file, second) = create_temp_file().expect("reserve second temp file");
        assert_ne!(first.path, second.path);
        assert!(first.path.exists());
        assert!(second.path.exists());
        drop(first_file);
        drop(second_file);
        let first_path = first.path.clone();
        let second_path = second.path.clone();
        drop(first);
        drop(second);
        assert!(!first_path.exists());
        assert!(!second_path.exists());
    }

    #[test]
    fn embedded_chimes_are_wav() {
        for data in [
            SOUND_DONE,
            SOUND_REQUEST,
            SOUND_ATTENTION,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            SOUND_APPSHOT,
        ] {
            assert!(data.len() > 1000);
            assert_eq!(&data[..4], b"RIFF");
            assert_eq!(&data[8..12], b"WAVE");
        }
    }

    #[test]
    fn attention_gate_coalesces_watch_callbacks() {
        let t0 = Instant::now();
        let mut gate = AttentionSoundGate::default();
        assert!(gate.should_play(t0));
        assert!(!gate.should_play(t0));
        assert!(!gate.should_play(t0 + Duration::from_millis(200)));
        assert!(gate.should_play(t0 + Duration::from_millis(250)));
    }
}
