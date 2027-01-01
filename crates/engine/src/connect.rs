use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mdns_sd::{ServiceDaemon, ServiceInfo};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as TokioMutex, oneshot, watch};
use tokio_util::sync::CancellationToken;

use space_proto::Session;
use space_rpc::RpcService;

use crate::bridge;
use crate::registry::HarnessRegistry;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

const PORT_LOW: u16 = 4000;
const PORT_SPAN: u16 = 6000;
const PORT_SCAN: u16 = 10;

const PAIR_MAX_FAILURES: u32 = 5;
const PAIR_LOCK: Duration = Duration::from_secs(60);

const MAX_PENDING: usize = 16;

const MAX_ATTEMPT_ENTRIES: usize = 4096;

const MAX_TRAFFIC_SAMPLES: usize = 512;

const STATS_WINDOW: Duration = Duration::from_secs(1);

const DECIDED_REQUEST_TTL: Duration = Duration::from_secs(120);

const PENDING_REQUEST_TTL: Duration = Duration::from_secs(10 * 60);

pub const DEVICE_NAME_MAX: usize = 50;

fn random_port() -> u16 {
    let mut bytes = [0u8; 2];
    match getrandom::fill(&mut bytes) {
        Ok(()) => PORT_LOW + u16::from_be_bytes(bytes) % PORT_SPAN,
        Err(_) => {
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as u16)
                .unwrap_or(0);
            PORT_LOW + seed % PORT_SPAN
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn hex_token(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| format!("secure random numbers are unavailable: {e}"))?;
    let mut out = String::with_capacity(bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Phone,
    Computer,
}

fn device_identity(ua: &str) -> (DeviceKind, String) {
    if ua.contains("Android") {
        let model = ua
            .split("Android")
            .nth(1)
            .and_then(|rest| rest.split_once(';'))
            .map(|(_, after)| {
                after
                    .split([')', ';'])
                    .next()
                    .unwrap_or("")
                    .split(" Build")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        let label = if model.is_empty() || model.eq_ignore_ascii_case("wv") {
            "Android device".to_string()
        } else {
            model
        };
        return (DeviceKind::Phone, label);
    }
    if ua.contains("iPhone") {
        return (DeviceKind::Phone, "iPhone".to_string());
    }
    if ua.contains("iPad") {
        return (DeviceKind::Phone, "iPad".to_string());
    }
    if ua.contains("Windows") {
        return (DeviceKind::Computer, "Windows PC".to_string());
    }
    if ua.contains("Mac OS") {
        return (DeviceKind::Computer, "Mac".to_string());
    }
    if ua.contains("Linux") {
        return (DeviceKind::Computer, "Linux PC".to_string());
    }
    (DeviceKind::Computer, "Unknown device".to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectSettingsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_port")]
    port: u16,

    #[serde(default)]
    devices: Vec<PersistedDevice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedDevice {
    id: String,
    label: String,
    #[serde(default = "default_kind")]
    kind: DeviceKind,
    ip: String,
    paired_at_ms: i64,
    last_seen_ms: i64,
}

fn default_kind() -> DeviceKind {
    DeviceKind::Computer
}

fn default_port() -> u16 {
    random_port()
}

impl Default for ConnectSettingsFile {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: false,
            port: default_port(),
            devices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDevice {
    pub session_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub ip: String,
    pub paired_at_ms: i64,
    pub last_seen_ms: i64,
    pub connections: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPending {
    pub request_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub ip: String,
    pub requested_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectStats {
    pub ping_ms: Option<u32>,
    pub down_bytes_per_sec: u64,
    pub up_bytes_per_sec: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: Option<u16>,

    pub host: Option<String>,

    pub url: Option<String>,
    pub devices: Vec<ConnectDevice>,

    #[serde(default)]
    pub computer_name: String,

    #[serde(default)]
    pub device_name: String,

    #[serde(default)]
    pub accent: Option<String>,

    #[serde(default)]
    pub pending: Vec<ConnectPending>,
    pub stats: ConnectStats,

    #[serde(default)]
    pub uptime_seconds: u64,
    pub last_error: Option<String>,
}

#[derive(Default)]
struct TrafficInner {
    samples: VecDeque<(Instant, u64, u64)>,
    down_total: u64,
    up_total: u64,

    pings: VecDeque<u32>,
}

#[derive(Default)]
pub(crate) struct Traffic(StdMutex<TrafficInner>);

impl Traffic {
    pub(crate) fn add_down(&self, bytes: u64) {
        self.add(bytes, 0);
    }

    pub(crate) fn add_up(&self, bytes: u64) {
        self.add(0, bytes);
    }

    fn add(&self, down: u64, up: u64) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.down_total += down;
        guard.up_total += up;
        let now = Instant::now();
        let (down_total, up_total) = (guard.down_total, guard.up_total);
        guard.samples.push_back((now, down_total, up_total));
        while guard
            .samples
            .front()
            .is_some_and(|&(at, _, _)| now.duration_since(at) > STATS_WINDOW)
        {
            guard.samples.pop_front();
        }
        while guard.samples.len() > MAX_TRAFFIC_SAMPLES {
            guard.samples.pop_front();
        }
    }

    pub(crate) fn report_ping(&self, ms: u32) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.pings.push_back(ms.min(60_000));
        while guard.pings.len() > 5 {
            guard.pings.pop_front();
        }
    }

    fn clear_ping(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pings
            .clear();
    }

    fn snapshot(&self) -> ConnectStats {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while guard
            .samples
            .front()
            .is_some_and(|&(at, _, _)| now.duration_since(at) > STATS_WINDOW)
        {
            guard.samples.pop_front();
        }
        let (down_bps, up_bps) = match (guard.samples.front(), guard.samples.back()) {
            (Some(&(t0, d0, u0)), Some(&(t1, d1, u1))) if t1 > t0 => {
                let secs = t1.duration_since(t0).as_secs_f64().max(0.001);
                (
                    ((d1 - d0) as f64 / secs) as u64,
                    ((u1 - u0) as f64 / secs) as u64,
                )
            }
            _ => (0, 0),
        };
        let mut pings: Vec<u32> = guard.pings.iter().copied().collect();
        pings.sort_unstable();
        ConnectStats {
            ping_ms: pings.get(pings.len() / 2).copied(),
            down_bytes_per_sec: down_bps,
            up_bytes_per_sec: up_bps,
        }
    }
}

#[derive(Debug, Clone)]
struct DeviceSession {
    label: String,
    kind: DeviceKind,
    ip: IpAddr,
    paired_at_ms: i64,
    last_seen_ms: i64,
    last_seen: Instant,
    connections: u32,
}

#[derive(Debug, Clone, Copy)]
struct AttemptState {
    failures: u32,
    locked_until: Option<Instant>,
    last: Instant,
}

#[derive(Debug, Clone)]
enum PendingDecision {
    Allowed(String),
    Denied,
}

#[derive(Debug, Clone)]
struct PendingRequest {
    label: String,
    kind: DeviceKind,
    ip: IpAddr,
    requested_at_ms: i64,
    created: Instant,
    decision: Option<PendingDecision>,
}

pub(crate) enum PairStatus {
    Unknown,
    Pending,
    Allowed(String),
    Denied,
}

#[derive(Default)]
struct PairedState {
    sessions: HashMap<String, DeviceSession>,

    kickers: HashMap<String, Vec<oneshot::Sender<()>>>,
    attempts: HashMap<IpAddr, AttemptState>,
    pending: HashMap<String, PendingRequest>,
}

impl PairedState {
    fn prune_attempts(&mut self, now: Instant) {
        self.attempts.retain(|_, a| {
            matches!(a.locked_until, Some(until) if until > now)
                || now.duration_since(a.last) < PAIR_LOCK
        });

        if self.attempts.len() > MAX_ATTEMPT_ENTRIES {
            self.attempts
                .retain(|_, a| matches!(a.locked_until, Some(until) if until > now));
        }
    }

    fn locked_for(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let a = self.attempts.get(&ip)?;
        let until = a.locked_until?;
        if until > now {
            Some((until - now).as_secs().max(1))
        } else {
            None
        }
    }

    fn record_attempt(&mut self, ip: IpAddr, now: Instant) {
        let a = self.attempts.entry(ip).or_insert(AttemptState {
            failures: 0,
            locked_until: None,
            last: now,
        });
        a.failures += 1;
        a.last = now;
        if a.failures >= PAIR_MAX_FAILURES {
            a.locked_until = Some(now + PAIR_LOCK);
            a.failures = 0;
        }
    }

    fn clear_attempts(&mut self, ip: IpAddr) {
        self.attempts.remove(&ip);
    }

    fn prune_pending(&mut self, now: Instant) {
        self.pending.retain(|_, p| {
            let age = now.duration_since(p.created);
            match p.decision {
                Some(_) => age <= DECIDED_REQUEST_TTL,
                None => age <= PENDING_REQUEST_TTL,
            }
        });
    }

    fn revoke(&mut self, session_id: &str) -> Vec<oneshot::Sender<()>> {
        self.sessions.remove(session_id);
        self.kickers.remove(session_id).unwrap_or_default()
    }

    fn kick_all(&mut self) {
        for list in self.kickers.values_mut() {
            for kicker in list.drain(..) {
                let _ = kicker.send(());
            }
        }
    }

    fn pair_status(&mut self, request_id: &str) -> PairStatus {
        match self.pending.get(request_id) {
            None => PairStatus::Unknown,
            Some(p) => match &p.decision {
                None => PairStatus::Pending,
                Some(PendingDecision::Allowed(session)) => PairStatus::Allowed(session.clone()),
                Some(PendingDecision::Denied) => PairStatus::Denied,
            },
        }
    }
}

fn fire_kickers(kickers: Vec<oneshot::Sender<()>>) {
    for kicker in kickers {
        let _ = kicker.send(());
    }
}

const MDNS_SERVICE_TYPE: &str = "_spaceconnect._tcp.local.";
const MDNS_BASE: &str = "space";
const MDNS_PROBE_TIMEOUT_MS: u64 = 800;

fn hostname_candidates(device_id: &str) -> Vec<String> {
    let mut names = vec![format!("{MDNS_BASE}.local.")];
    for n in 2..=9 {
        names.push(format!("{MDNS_BASE}-{n}.local."));
    }
    let short: String = device_id.chars().take(4).collect();
    let short = if short.is_empty() {
        "dev".into()
    } else {
        short
    };
    names.push(format!("{MDNS_BASE}-{short}.local."));
    names
}

async fn pick_hostname(daemon: &ServiceDaemon, device_id: &str) -> String {
    let candidates = hostname_candidates(device_id);
    for candidate in &candidates {
        let receiver = match daemon.resolve_hostname(candidate, Some(MDNS_PROBE_TIMEOUT_MS)) {
            Ok(receiver) => receiver,
            Err(_) => return candidate.clone(),
        };
        let taken =
            tokio::time::timeout(Duration::from_millis(MDNS_PROBE_TIMEOUT_MS + 300), async {
                while let Ok(event) = receiver.recv_async().await {
                    match event {
                        mdns_sd::HostnameResolutionEvent::AddressesFound(_, addresses) => {
                            return !addresses.is_empty();
                        }
                        mdns_sd::HostnameResolutionEvent::SearchTimeout(_)
                        | mdns_sd::HostnameResolutionEvent::SearchStopped(_) => return false,
                        _ => {}
                    }
                }
                false
            })
            .await
            .unwrap_or(false);
        let _ = daemon.stop_resolve_hostname(candidate);
        if !taken {
            return candidate.clone();
        }
        tracing::info!(hostname = %candidate, "connect: mDNS name already answered; trying the next");
    }
    candidates
        .last()
        .cloned()
        .unwrap_or_else(|| format!("{MDNS_BASE}.local."))
}

fn build_service_info(hostname: &str, port: u16) -> Result<ServiceInfo, mdns_sd::Error> {
    let mut properties = HashMap::new();
    properties.insert("version".to_string(), "1".to_string());
    let info = ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        "Space",
        hostname,
        (),
        port,
        Some(properties),
    )?;
    Ok(info.enable_addr_auto())
}

struct Running {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    port: u16,

    hostname: Option<String>,
    mdns: Option<ServiceDaemon>,

    started: Instant,
}

pub struct ConnectService {
    pub(crate) inner: Arc<ConnectInner>,
}

pub(crate) struct ConnectInner {
    pub(crate) device_id: String,

    pub(crate) device_name: String,

    display_name: StdMutex<Option<String>>,

    accent: StdMutex<Option<String>>,
    pub(crate) workspace: WorkspaceHost,
    pub(crate) registry: Arc<HarnessRegistry>,

    pub(crate) rpc: StdMutex<Option<Arc<dyn RpcService>>>,
    rpc_bound: AtomicBool,
    pub(crate) sessions_watch: StdMutex<watch::Receiver<Vec<Session>>>,
    settings: StdMutex<ConnectSettingsFile>,
    settings_path: PathBuf,
    lifecycle: TokioMutex<()>,
    runtime: StdMutex<Option<Running>>,
    last_error: StdMutex<Option<String>>,
    paired: TokioMutex<PairedState>,
    pub(crate) traffic: Arc<Traffic>,
}

impl ConnectService {
    pub fn new(
        data_dir: &Path,
        device_id: String,
        workspace: WorkspaceHost,
        sessions: SessionsEngine,
        registry: Arc<HarnessRegistry>,
    ) -> Self {
        let settings_path = data_dir.join("connect-settings.json");
        let mut file = std::fs::read_to_string(&settings_path)
            .ok()
            .and_then(|text| serde_json::from_str::<ConnectSettingsFile>(&text).ok())
            .unwrap_or_default();
        if !(PORT_LOW..PORT_LOW + PORT_SPAN).contains(&file.port) {
            file.port = default_port();
        }
        file.version = 1;

        let mut paired = PairedState::default();
        for device in &file.devices {
            paired.sessions.insert(
                device.id.clone(),
                DeviceSession {
                    label: device.label.clone(),
                    kind: device.kind,
                    ip: device
                        .ip
                        .parse()
                        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
                    paired_at_ms: device.paired_at_ms,
                    last_seen_ms: device.last_seen_ms,
                    last_seen: Instant::now(),
                    connections: 0,
                },
            );
        }
        let device_name = crate::local_device_name(&device_id);
        Self {
            inner: Arc::new(ConnectInner {
                device_id,
                device_name,
                display_name: StdMutex::new(None),
                accent: StdMutex::new(None),
                workspace,
                registry,
                rpc: StdMutex::new(None),
                rpc_bound: AtomicBool::new(false),
                sessions_watch: StdMutex::new(sessions.watch_sessions()),
                settings: StdMutex::new(file),
                settings_path,
                lifecycle: TokioMutex::new(()),
                runtime: StdMutex::new(None),
                last_error: StdMutex::new(None),
                paired: TokioMutex::new(paired),
                traffic: Arc::new(Traffic::default()),
            }),
        }
    }

    pub fn bind_rpc(&self, rpc: Arc<dyn RpcService>) {
        *self.inner.rpc.lock().unwrap() = Some(rpc);
        if !self.inner.rpc_bound.swap(true, Ordering::SeqCst) {
            let enabled = self.inner.settings.lock().unwrap().enabled;
            if enabled && tokio::runtime::Handle::try_current().is_ok() {
                let service = self.clone();
                tokio::spawn(async move {
                    let _life = service.inner.lifecycle.lock().await;
                    if let Err(err) = service.start_locked().await {
                        tracing::warn!(error = %err, "connect: bridge autostart failed");
                    }
                });
            }
        }
    }

    pub async fn status(&self) -> ConnectStatus {
        let (enabled, configured_port) = {
            let s = self.inner.settings.lock().unwrap();
            (s.enabled, s.port)
        };
        let (bound_port, hostname, uptime_seconds) = self
            .inner
            .runtime
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| {
                (
                    Some(r.port),
                    r.hostname
                        .as_deref()
                        .map(|h| h.trim_end_matches('.').to_string()),
                    r.started.elapsed().as_secs(),
                )
            })
            .unwrap_or((None, None, 0));
        let port = bound_port.or(enabled.then_some(configured_port));
        let url = match (bound_port, &hostname) {
            (Some(p), Some(h)) => Some(format!("http://{h}:{p}")),
            _ => None,
        };
        let (devices, pending, any_connected) = {
            let mut st = self.inner.paired.lock().await;

            st.prune_pending(Instant::now());
            let mut devices: Vec<ConnectDevice> = st
                .sessions
                .iter()
                .map(|(id, s)| ConnectDevice {
                    session_id: id.clone(),
                    label: s.label.clone(),
                    kind: s.kind,
                    ip: s.ip.to_string(),
                    paired_at_ms: s.paired_at_ms,
                    last_seen_ms: s.last_seen_ms,
                    connections: s.connections,
                })
                .collect();

            devices.sort_by_key(|d| {
                (
                    std::cmp::Reverse(d.connections > 0),
                    std::cmp::Reverse(d.last_seen_ms),
                )
            });
            let mut pending: Vec<ConnectPending> = st
                .pending
                .iter()
                .filter(|(_, p)| p.decision.is_none())
                .map(|(id, p)| ConnectPending {
                    request_id: id.clone(),
                    label: p.label.clone(),
                    kind: p.kind,
                    ip: p.ip.to_string(),
                    requested_at_ms: p.requested_at_ms,
                })
                .collect();
            pending.sort_by_key(|p| p.requested_at_ms);
            let any_connected = st.sessions.values().any(|s| s.connections > 0);
            (devices, pending, any_connected)
        };
        let mut stats = self.inner.traffic.snapshot();

        if !any_connected {
            stats.ping_ms = None;
        }
        ConnectStatus {
            enabled,
            running: bound_port.is_some(),
            port,
            host: hostname,
            url,
            devices,
            computer_name: self.inner.computer_name(),
            device_name: self.inner.device_name.clone(),
            accent: self.inner.accent.lock().unwrap().clone(),
            pending,
            stats,
            uptime_seconds,
            last_error: self.inner.last_error.lock().unwrap().clone(),
        }
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<ConnectStatus, String> {
        let _life = self.inner.lifecycle.lock().await;
        let was_enabled = self.inner.settings.lock().unwrap().enabled;
        if enabled != was_enabled {
            self.inner.settings.lock().unwrap().enabled = enabled;
            self.inner.persist();
        }
        if enabled {
            self.start_locked().await?;
        } else {
            self.stop_locked().await;
        }
        Ok(self.status().await)
    }

    pub async fn regenerate_code(&self) -> Result<ConnectStatus, String> {
        let _life = self.inner.lifecycle.lock().await;
        let enabled = self.inner.settings.lock().unwrap().enabled;
        if self.inner.runtime.lock().unwrap().is_some() {
            self.stop_locked().await;
        }
        self.inner.settings.lock().unwrap().port = random_port();
        self.inner.persist();
        if enabled {
            self.start_locked().await?;
        }
        Ok(self.status().await)
    }

    pub async fn disconnect_device(&self, session_id: &str) -> ConnectStatus {
        let mut st = self.inner.paired.lock().await;
        fire_kickers(st.kickers.remove(session_id).unwrap_or_default());
        drop(st);
        self.status().await
    }

    pub async fn remove_device(&self, session_id: &str) -> ConnectStatus {
        let kickers = {
            let mut st = self.inner.paired.lock().await;
            let kickers = st.revoke(session_id);
            self.inner.sync_devices(&st);
            kickers
        };
        fire_kickers(kickers);
        self.status().await
    }

    pub async fn set_accent(&self, accent: &str) -> Result<ConnectStatus, String> {
        let accent = accent.trim();
        if !accent.is_empty()
            && (accent.len() != 7
                || !accent.starts_with('#')
                || !accent[1..].chars().all(|c| c.is_ascii_hexdigit()))
        {
            return Err("An accent must be a #rrggbb color.".into());
        }
        *self.inner.accent.lock().unwrap() = if accent.is_empty() {
            None
        } else {
            Some(accent.to_lowercase())
        };
        Ok(self.status().await)
    }

    pub async fn set_display_name(&self, name: &str) -> ConnectStatus {
        let name = name.trim();
        *self.inner.display_name.lock().unwrap() = if name.is_empty() {
            None
        } else {
            Some(name.chars().take(DEVICE_NAME_MAX).collect())
        };
        self.status().await
    }

    pub async fn rename_device(
        &self,
        session_id: &str,
        label: &str,
    ) -> Result<ConnectStatus, String> {
        let label = label.trim();
        let chars = label.chars().count();
        if chars == 0 || chars > DEVICE_NAME_MAX {
            return Err(format!(
                "A device name must be 1 to {DEVICE_NAME_MAX} characters."
            ));
        }
        {
            let mut st = self.inner.paired.lock().await;
            let Some(session) = st.sessions.get_mut(session_id) else {
                return Err("Device not found".into());
            };
            session.label = label.to_string();
            self.inner.sync_devices(&st);
        }
        Ok(self.status().await)
    }

    pub async fn approve_request(&self, request_id: &str) -> Result<ConnectStatus, String> {
        let mut st = self.inner.paired.lock().await;
        st.prune_pending(Instant::now());
        let Some(pending) = st.pending.get(request_id) else {
            return Err("Pairing request not found (it may have expired)".into());
        };
        if pending.decision.is_some() {
            drop(st);
            return Ok(self.status().await);
        }
        let (label, kind, ip) = (pending.label.clone(), pending.kind, pending.ip);
        let id = hex_token(32)?;
        let now = Instant::now();
        let stamp = now_ms();
        st.clear_attempts(ip);
        st.sessions.insert(
            id.clone(),
            DeviceSession {
                label,
                kind,
                ip,
                paired_at_ms: stamp,
                last_seen_ms: stamp,
                last_seen: now,
                connections: 0,
            },
        );
        if let Some(p) = st.pending.get_mut(request_id) {
            p.decision = Some(PendingDecision::Allowed(id));
        }
        self.inner.sync_devices(&st);
        drop(st);
        Ok(self.status().await)
    }

    pub async fn deny_request(&self, request_id: &str) -> ConnectStatus {
        let mut st = self.inner.paired.lock().await;
        if let Some(p) = st.pending.get_mut(request_id)
            && p.decision.is_none()
        {
            p.decision = Some(PendingDecision::Denied);
        }
        drop(st);
        self.status().await
    }

    pub async fn shutdown(&self) {
        let _life = self.inner.lifecycle.lock().await;
        self.stop_locked().await;
        let st = self.inner.paired.lock().await;
        if !st.sessions.is_empty() {
            self.inner.sync_devices(&st);
        }
    }

    async fn start_locked(&self) -> Result<(), String> {
        if self.inner.runtime.lock().unwrap().is_some() {
            return Ok(());
        }
        *self.inner.last_error.lock().unwrap() = None;
        if self.inner.rpc.lock().unwrap().is_none() {
            let err = "engine RPC is not bound yet".to_string();
            *self.inner.last_error.lock().unwrap() = Some(err.clone());
            return Err(err);
        }
        let base = self.inner.settings.lock().unwrap().port;
        let base = if (PORT_LOW..PORT_LOW + PORT_SPAN).contains(&base) {
            base
        } else {
            default_port()
        };
        let mut bound = None;
        let mut last_err = String::new();
        for offset in 0..PORT_SCAN {
            let port = PORT_LOW + (base - PORT_LOW + offset) % PORT_SPAN;
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
                Ok(listener) => {
                    bound = Some((listener, port));
                    break;
                }
                Err(err) => last_err = err.to_string(),
            }
        }
        let Some((listener, port)) = bound else {
            let err = format!("could not bind a Connect port near {base}: {last_err}");
            *self.inner.last_error.lock().unwrap() = Some(err.clone());
            return Err(err);
        };
        if port != base {
            self.inner.settings.lock().unwrap().port = port;
            self.inner.persist();
        }

        let mut mdns = None;
        let mut hostname: Option<String> = None;
        match ServiceDaemon::new() {
            Ok(daemon) => {
                let candidate = pick_hostname(&daemon, &self.inner.device_id).await;
                match build_service_info(&candidate, port) {
                    Ok(info) => match daemon.register(info) {
                        Ok(()) => {
                            hostname = Some(candidate);
                            mdns = Some(daemon);
                        }
                        Err(err) => {
                            let _ = daemon.shutdown();
                            *self.inner.last_error.lock().unwrap() =
                                Some(format!("space.local could not be advertised: {err}"));
                        }
                    },
                    Err(err) => {
                        let _ = daemon.shutdown();
                        *self.inner.last_error.lock().unwrap() =
                            Some(format!("space.local could not be advertised: {err}"));
                    }
                }
            }
            Err(err) => {
                *self.inner.last_error.lock().unwrap() =
                    Some(format!("space.local could not be advertised: {err}"));
            }
        }

        let cancel = CancellationToken::new();
        let task = {
            let svc = self.clone();
            let token = cancel.clone();
            tokio::spawn(async move { bridge::accept_loop(listener, svc, token).await })
        };
        *self.inner.runtime.lock().unwrap() = Some(Running {
            cancel,
            task,
            port,
            hostname: hostname.clone(),
            mdns,
            started: Instant::now(),
        });
        tracing::info!(port, hostname = ?hostname, "connect: bridge listening");
        Ok(())
    }

    async fn stop_locked(&self) {
        let running = self.inner.runtime.lock().unwrap().take();
        let Some(running) = running else { return };
        *self.inner.last_error.lock().unwrap() = None;
        if let Some(daemon) = &running.mdns {
            let _ = daemon.shutdown();
        }
        running.cancel.cancel();

        self.inner.paired.lock().await.kick_all();
        if tokio::time::timeout(Duration::from_secs(2), running.task)
            .await
            .is_err()
        {
            tracing::warn!("connect: bridge did not stop in time");
        }
    }
}

impl Clone for ConnectService {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl ConnectInner {
    pub(crate) fn computer_name(&self) -> String {
        self.display_name
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| self.device_name.clone())
    }

    fn persist(&self) {
        let text = match serde_json::to_string_pretty(&*self.settings.lock().unwrap()) {
            Ok(text) => text,
            Err(err) => {
                tracing::warn!(error = %err, "connect settings serialize failed");
                return;
            }
        };
        let tmp = self
            .settings_path
            .with_extension(format!("json.tmp-{}", std::process::id()));
        if std::fs::write(&tmp, text).is_ok()
            && let Err(err) = std::fs::rename(&tmp, &self.settings_path)
        {
            tracing::warn!(error = %err, "connect settings save failed");
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn sync_devices(&self, st: &PairedState) {
        {
            let mut settings = self.settings.lock().unwrap();
            let mut devices: Vec<PersistedDevice> = st
                .sessions
                .iter()
                .map(|(id, s)| PersistedDevice {
                    id: id.clone(),
                    label: s.label.clone(),
                    kind: s.kind,
                    ip: s.ip.to_string(),
                    paired_at_ms: s.paired_at_ms,
                    last_seen_ms: s.last_seen_ms,
                })
                .collect();

            devices.sort_by(|a, b| a.id.cmp(&b.id));
            settings.devices = devices;
        }
        self.persist();
    }

    pub(crate) async fn poll_pair_status(&self, request_id: &str) -> PairStatus {
        let mut st = self.paired.lock().await;
        st.prune_pending(Instant::now());
        st.pair_status(request_id)
    }

    pub(crate) fn accent_color(&self) -> Option<String> {
        self.accent.lock().unwrap().clone()
    }

    pub(crate) fn ui_font_size(&self) -> f64 {
        self.settings_path
            .parent()
            .and_then(|dir| std::fs::read_to_string(dir.join("ui-settings.json")).ok())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| value.get("uiFontSize").and_then(|n| n.as_f64()))
            .map(|n| n.clamp(12.0, 20.0))
            .unwrap_or(16.0)
    }

    pub(crate) fn advertised_host_port(&self) -> (String, u16) {
        self.runtime
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| {
                let host = r
                    .hostname
                    .as_deref()
                    .map(|h| h.trim_end_matches('.').to_string())
                    .unwrap_or_default();
                (host, r.port)
            })
            .unwrap_or_default()
    }

    pub(crate) async fn create_pair_request(
        &self,
        ip: IpAddr,
        user_agent: &str,
    ) -> Result<String, PairError> {
        let now = Instant::now();
        let mut st = self.paired.lock().await;
        st.prune_pending(now);
        st.prune_attempts(now);
        if let Some(retry) = st.locked_for(ip, now) {
            return Err(PairError::Locked(retry));
        }
        if st.pending.values().filter(|p| p.decision.is_none()).count() >= MAX_PENDING {
            return Err(PairError::Busy);
        }
        let (kind, label) = device_identity(user_agent);
        let id = hex_token(16).map_err(|_| PairError::Unavailable)?;
        st.record_attempt(ip, now);
        st.pending.insert(
            id.clone(),
            PendingRequest {
                label,
                kind,
                ip,
                requested_at_ms: now_ms(),
                created: now,
                decision: None,
            },
        );
        Ok(id)
    }

    pub(crate) async fn valid_session(&self, session_id: &str) -> bool {
        let now = Instant::now();
        let mut st = self.paired.lock().await;
        match st.sessions.get_mut(session_id) {
            Some(session) => {
                if now.duration_since(session.last_seen) > Duration::from_secs(60) {
                    session.last_seen = now;
                    session.last_seen_ms = now_ms();
                }
                true
            }
            None => false,
        }
    }

    pub(crate) async fn register_conn(&self, session_id: &str, kick: oneshot::Sender<()>) {
        let mut st = self.paired.lock().await;
        if let Some(s) = st.sessions.get_mut(session_id) {
            s.connections += 1;
        }
        st.kickers
            .entry(session_id.to_string())
            .or_default()
            .push(kick);
    }

    pub(crate) async fn unregister_conn(&self, session_id: &str) {
        let mut st = self.paired.lock().await;
        let last = match st.sessions.get_mut(session_id) {
            Some(s) => {
                s.connections = s.connections.saturating_sub(1);
                s.connections == 0
            }
            None => false,
        };

        if let Some(list) = st.kickers.get_mut(session_id) {
            if last {
                list.clear();
            } else {
                list.retain(|kicker| !kicker.is_closed());
            }
        }
        if st
            .kickers
            .get(session_id)
            .is_some_and(|list| list.is_empty())
        {
            st.kickers.remove(session_id);
        }

        if st.sessions.values().all(|s| s.connections == 0) {
            self.traffic.clear_ping();
        }
    }
}

#[derive(Debug)]
pub(crate) enum PairError {
    Locked(u64),
    Busy,
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_ports_are_four_digits() {
        for _ in 0..200 {
            let port = random_port();
            assert!((4000..=9999).contains(&port), "port {port}");
        }
    }

    #[test]
    fn device_identities_read_the_model_and_kind() {
        assert_eq!(
            device_identity(
                "Mozilla/5.0 (Linux; Android 14; SM-S918B Build/UP1A) AppleWebKit Chrome/120 Mobile Safari"
            ),
            (DeviceKind::Phone, "SM-S918B".to_string())
        );
        assert_eq!(
            device_identity(
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit Chrome/120 Mobile"
            ),
            (DeviceKind::Phone, "Pixel 8".to_string())
        );
        assert_eq!(
            device_identity("Mozilla/5.0 (Linux; Android 10; wv) AppleWebKit Chrome/120 Mobile"),
            (DeviceKind::Phone, "Android device".to_string())
        );
        assert_eq!(
            device_identity("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0) Safari/605"),
            (DeviceKind::Phone, "iPhone".to_string())
        );
        assert_eq!(
            device_identity("Mozilla/5.0 (Windows NT 10.0) Chrome/120"),
            (DeviceKind::Computer, "Windows PC".to_string())
        );
        assert_eq!(
            device_identity("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) Safari/605"),
            (DeviceKind::Computer, "Mac".to_string())
        );
        assert_eq!(
            device_identity(""),
            (DeviceKind::Computer, "Unknown device".to_string())
        );
    }

    #[test]
    fn hostname_candidates_prefer_space_local_and_stay_unique() {
        let names = hostname_candidates("4dffb090-02a4-4365-9cb8-0895871c5d7e");
        assert_eq!(names[0], "space.local.");
        assert!(names.iter().all(|n| n.ends_with(".local.")));
        assert_eq!(names.last().unwrap(), "space-4dff.local.");
        let mut deduped = names.clone();
        deduped.dedup();
        assert_eq!(deduped.len(), names.len(), "candidates are distinct");
    }

    #[test]
    fn request_throttle_locks_a_flooding_ip() {
        let mut st = PairedState::default();
        let ip: IpAddr = "192.168.1.9".parse().unwrap();
        let now = Instant::now();
        for _ in 0..PAIR_MAX_FAILURES {
            assert!(st.locked_for(ip, now).is_none());
            st.record_attempt(ip, now);
        }
        assert!(st.locked_for(ip, now).is_some(), "locked after a flood");
        assert!(
            st.locked_for(ip, now + PAIR_LOCK + Duration::from_secs(1))
                .is_none()
        );
    }

    #[test]
    fn settings_file_round_trips_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connect-settings.json");
        let file = ConnectSettingsFile {
            version: 1,
            enabled: true,
            port: 4784,
            devices: Vec::new(),
        };
        std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap()).unwrap();
        let back: ConnectSettingsFile =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.port, 4784);
        assert!(back.enabled);
        let partial: ConnectSettingsFile = serde_json::from_str("{}").unwrap();
        assert!(
            (4000..=9999).contains(&partial.port),
            "default port is 4 digits: {}",
            partial.port
        );
        assert!(!partial.enabled);
        assert!(partial.devices.is_empty());

        let with_device = ConnectSettingsFile {
            devices: vec![PersistedDevice {
                id: "sess-1".into(),
                label: "Pixel 8".into(),
                kind: DeviceKind::Phone,
                ip: "192.168.1.9".into(),
                paired_at_ms: 1000,
                last_seen_ms: 2000,
            }],
            ..partial
        };
        let back: ConnectSettingsFile =
            serde_json::from_str(&serde_json::to_string(&with_device).unwrap()).unwrap();
        assert_eq!(back.devices, with_device.devices);
        assert_eq!(back.devices[0].kind, DeviceKind::Phone);

        let legacy: PersistedDevice = serde_json::from_str(
            r#"{"id":"x","label":"Old","ip":"1.2.3.4","pairedAtMs":1,"lastSeenMs":2}"#,
        )
        .unwrap();
        assert_eq!(legacy.kind, DeviceKind::Computer);
    }

    #[test]
    fn traffic_reports_rates_and_median_ping() {
        let traffic = Traffic::default();
        traffic.add_down(1000);
        traffic.add_up(500);
        std::thread::sleep(Duration::from_millis(20));
        traffic.add_down(1000);
        let snap = traffic.snapshot();
        assert!(snap.down_bytes_per_sec > 0, "down rate: {snap:?}");
        assert!(snap.up_bytes_per_sec > 0, "up rate: {snap:?}");
        assert_eq!(snap.ping_ms, None);
        for ms in [40, 10, 20] {
            traffic.report_ping(ms);
        }
        assert_eq!(traffic.snapshot().ping_ms, Some(20));
    }

    #[test]
    fn clearing_pings_forgets_the_latency() {
        let traffic = Traffic::default();
        traffic.report_ping(298);
        assert_eq!(traffic.snapshot().ping_ms, Some(298));

        traffic.clear_ping();
        assert_eq!(traffic.snapshot().ping_ms, None);
    }

    #[test]
    fn traffic_samples_stay_bounded() {
        let traffic = Traffic::default();
        for _ in 0..(MAX_TRAFFIC_SAMPLES * 4) {
            traffic.add_down(16);
        }
        let guard = traffic.0.lock().unwrap();
        assert!(guard.samples.len() <= MAX_TRAFFIC_SAMPLES);
    }

    #[test]
    fn pairing_request_lifecycle() {
        let mut st = PairedState::default();
        let ip: IpAddr = "192.168.1.9".parse().unwrap();
        let id = "req-1".to_string();
        st.pending.insert(
            id.clone(),
            PendingRequest {
                label: "Pixel 8".into(),
                kind: DeviceKind::Phone,
                ip,
                requested_at_ms: 10,
                created: Instant::now(),
                decision: None,
            },
        );
        assert!(matches!(st.pair_status(&id), PairStatus::Pending));
        st.pending.get_mut(&id).unwrap().decision = Some(PendingDecision::Denied);
        assert!(matches!(st.pair_status(&id), PairStatus::Denied));
        let later = Instant::now() + DECIDED_REQUEST_TTL + Duration::from_secs(1);
        st.prune_pending(later);
        assert!(matches!(st.pair_status(&id), PairStatus::Unknown));
        let created = Instant::now();
        st.pending.insert(
            "req-2".into(),
            PendingRequest {
                label: "iPhone".into(),
                kind: DeviceKind::Phone,
                ip,
                requested_at_ms: 10,
                created,
                decision: None,
            },
        );

        st.prune_pending(created + PENDING_REQUEST_TTL - Duration::from_secs(1));
        assert!(matches!(st.pair_status("req-2"), PairStatus::Pending));
        st.prune_pending(created + PENDING_REQUEST_TTL + Duration::from_secs(1));
        assert!(matches!(st.pair_status("req-2"), PairStatus::Unknown));
    }
}
