use super::{NativeEvent, Route};
use gpui::{AtlasTileUpdate, Bounds, DevicePixels, RenderImage, Window, point, size};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Write as _},
    os::{
        fd::{AsFd as _, AsRawFd as _, FromRawFd as _, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::Instant,
};

pub(super) const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/space-wpe"));

const MAX_PACKET: usize = 64 * 1024 * 1024;
const MAX_DIMENSION: u32 = 8192;

const GPUI_SCROLL_SCALE: f32 = 3.0;
const FOURCC_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
pub(super) const DRM_FORMAT_MOD_LINEAR: u64 = 0;

#[derive(Clone)]
pub(super) struct Outbox(mpsc::Sender<Vec<u8>>);

impl Outbox {
    pub(super) fn send(&self, id: u32, mut command: Value) -> Result<(), String> {
        command["id"] = id.into();
        let data = serde_json::to_vec(&command).map_err(|e| e.to_string())?;
        if data.len() > MAX_PACKET {
            return Err("Browser command is too large".into());
        }
        let mut framed = Vec::with_capacity(data.len() + 4);
        framed.extend_from_slice(&(data.len() as u32).to_le_bytes());
        framed.extend_from_slice(&data);
        self.0
            .send(framed)
            .map_err(|_| "Browser helper is shutting down".into())
    }

    pub(super) fn close(&self) {
        let _ = self.0.send(Vec::new());
    }
}

pub(super) fn writer(socket: UnixStream) -> Outbox {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new()
        .name("browser-commands".into())
        .spawn(move || {
            let mut socket = socket;
            for message in rx {
                if message.is_empty() || socket.write_all(&message).is_err() {
                    break;
                }
            }
            let _ = socket.shutdown(std::net::Shutdown::Write);
        })
        .expect("browser command thread");
    Outbox(tx)
}

pub(super) struct Reader {
    socket: UnixStream,
    data: Vec<u8>,
    fds: VecDeque<OwnedFd>,
}

impl Reader {
    pub(super) fn new(socket: UnixStream) -> Self {
        Self {
            socket,
            data: Vec::new(),
            fds: VecDeque::new(),
        }
    }

    pub(super) fn next(&mut self) -> io::Result<(u8, u32, Vec<u8>)> {
        loop {
            if self.data.len() >= 9 {
                let length = u32::from_le_bytes(self.data[5..9].try_into().unwrap()) as usize;
                if length > MAX_PACKET {
                    return Err(io::Error::other("Browser packet is too large"));
                }
                if self.data.len() >= 9 + length {
                    let kind = self.data[0];
                    let id = u32::from_le_bytes(self.data[1..5].try_into().unwrap());
                    let payload = self.data[9..9 + length].to_vec();
                    self.data.drain(..9 + length);
                    return Ok((kind, id, payload));
                }
            }
            self.receive()?;
        }
    }

    pub(super) fn take_fd(&mut self) -> io::Result<OwnedFd> {
        self.fds
            .pop_front()
            .ok_or_else(|| io::Error::other("Browser packet is missing its descriptor"))
    }

    fn receive(&mut self) -> io::Result<()> {
        let mut chunk = vec![0u8; 64 * 1024];

        let mut control = [0u64; 16];
        let mut iov = libc::iovec {
            iov_base: chunk.as_mut_ptr().cast(),
            iov_len: chunk.len(),
        };

        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        let n = loop {
            let n = unsafe {
                libc::recvmsg(
                    self.socket.as_raw_fd(),
                    &mut message,
                    libc::MSG_CMSG_CLOEXEC,
                )
            };
            if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break n;
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }

        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    let bytes = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                    let data = libc::CMSG_DATA(header) as *const RawFd;
                    for i in 0..bytes / std::mem::size_of::<RawFd>() {
                        self.fds
                            .push_back(OwnedFd::from_raw_fd(data.add(i).read_unaligned()));
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        if message.msg_flags & libc::MSG_CTRUNC != 0 {
            return Err(io::Error::other("Browser helper sent too many descriptors"));
        }
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.data.extend_from_slice(&chunk[..n as usize]);
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Dmabuf,
    Shm,
}

pub(super) struct Buffer {
    pub(super) kind: Kind,
    fd: OwnedFd,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: u32,
    pub(super) offset: u32,
    fourcc: u32,

    pub(super) modifier: u64,
    map: OnceLock<Option<Mapping>>,
}

impl Buffer {
    pub(super) fn parse(info: &Value, fd: OwnedFd) -> Option<(u32, Self)> {
        let field = |name: &str| info[name].as_u64().and_then(|v| u32::try_from(v).ok());
        let kind = match info["kind"].as_str()? {
            "dmabuf" => Kind::Dmabuf,
            "shm" => Kind::Shm,
            _ => return None,
        };
        let modifier = match kind {
            Kind::Dmabuf => {
                let value = &info["modifier"];
                value
                    .as_u64()
                    .or_else(|| value.as_i64().map(|v| v as u64))?
            }
            Kind::Shm => DRM_FORMAT_MOD_LINEAR,
        };
        let buffer = Self {
            kind,
            fd,
            width: field("width")?,
            height: field("height")?,
            stride: field("stride")?,
            offset: field("offset")?,
            fourcc: field("fourcc")?,
            modifier,
            map: OnceLock::new(),
        };
        let valid = (1..=MAX_DIMENSION).contains(&buffer.width)
            && (1..=MAX_DIMENSION).contains(&buffer.height)
            && buffer.stride >= buffer.width * 4
            && buffer.offset.is_multiple_of(4)
            && buffer.fourcc == FOURCC_ARGB8888;
        valid.then_some((field("buffer")?, buffer))
    }

    fn len(&self) -> usize {
        self.offset as usize + self.stride as usize * self.height as usize
    }

    fn pixels(&self) -> Option<&[u8]> {
        self.map
            .get_or_init(|| Mapping::new(&self.fd, self.len()))
            .as_ref()
            .map(|map| map.bytes())
    }

    fn size(&self) -> gpui::Size<DevicePixels> {
        size(
            DevicePixels(self.width as i32),
            DevicePixels(self.height as i32),
        )
    }
}

struct Mapping(*mut libc::c_void, usize);

unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    fn new(fd: &OwnedFd, len: usize) -> Option<Self> {
        let fd = fd.as_raw_fd();

        unsafe {
            let seals = libc::fcntl(fd, libc::F_GET_SEALS);
            let mut stat: libc::stat = std::mem::zeroed();
            if seals < 0
                || seals & libc::F_SEAL_SHRINK == 0
                || libc::fstat(fd, &mut stat) < 0
                || (stat.st_size as usize) < len
            {
                return None;
            }
            let map = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            );
            (map != libc::MAP_FAILED).then_some(Self(map, len))
        }
    }
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.0.cast(), self.1) }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0, self.1) };
    }
}

pub(super) struct Frame {
    buffer: u32,
    scale: f32,
    damage: Vec<Bounds<DevicePixels>>,
}

impl Frame {
    pub(super) fn parse(value: &Value) -> Option<Self> {
        let scale = value["scale"].as_f64()? as f32;
        if !scale.is_finite() || !(0.5..=4.).contains(&scale) {
            return None;
        }
        let damage = value["damage"]
            .as_array()?
            .iter()
            .filter_map(|rect| {
                let n = |i: usize| rect.get(i)?.as_i64().map(|v| v.clamp(0, 8192) as i32);
                Some(Bounds::new(
                    point(DevicePixels(n(0)?), DevicePixels(n(1)?)),
                    size(DevicePixels(n(2)?), DevicePixels(n(3)?)),
                ))
            })
            .collect();
        Some(Self {
            buffer: u32::try_from(value["buffer"].as_u64()?).ok()?,
            scale,
            damage,
        })
    }
}

#[derive(Default)]
pub(super) struct Surface {
    buffers: HashMap<u32, Arc<Buffer>>,
    frame: Option<Frame>,
    forgotten: Vec<u32>,
    pub(super) vsync: bool,
    pub(super) cursor: Option<String>,
}

impl Surface {
    pub(super) fn add_buffer(&mut self, id: u32, buffer: Buffer) {
        self.buffers.insert(id, Arc::new(buffer));
    }
    pub(super) fn forget_buffer(&mut self, id: u32) {
        self.buffers.remove(&id);
        self.forgotten.push(id);
    }

    pub(super) fn push_frame(&mut self, mut frame: Frame, outbox: &Outbox, page: u32) {
        if let Some(previous) = self.frame.take() {
            if previous.buffer != frame.buffer
                && !self
                    .buffers
                    .get(&previous.buffer)
                    .is_some_and(|b| b.kind == Kind::Shm)
            {
                let _ = outbox.send(page, json!({"cmd":"released","buffer":previous.buffer}));
            }
            frame.damage.extend(previous.damage);
            if frame.damage.len() > 16 {
                let all = frame.damage.iter().copied().reduce(|a, b| a.union(&b));
                frame.damage = all.into_iter().collect();
            }
        }
        self.frame = Some(frame);
    }
}

pub(super) fn packet(
    route: &Route,
    outbox: &Outbox,
    page: u32,
    kind: u8,
    data: &[u8],
    reader: &mut Reader,
) -> io::Result<Option<NativeEvent>> {
    let json = || serde_json::from_slice::<Value>(data).ok();
    Ok(match kind {
        b'B' => {
            let fd = reader.take_fd()?;
            if let Some((id, buffer)) = json().and_then(|info| Buffer::parse(&info, fd)) {
                route.surface.lock().unwrap().add_buffer(id, buffer);
            }
            None
        }
        b'X' => {
            if let Some(id) = json().and_then(|v| v["buffer"].as_u64()) {
                route.surface.lock().unwrap().forget_buffer(id as u32);
            }
            None
        }
        b'F' => {
            let frame = json().as_ref().and_then(Frame::parse);
            let frame = frame.ok_or_else(|| io::Error::other("Invalid browser frame"))?;
            route
                .surface
                .lock()
                .unwrap()
                .push_frame(frame, outbox, page);
            Some(NativeEvent::Frame)
        }
        b'V' => {
            let on = json().is_some_and(|v| v["on"].as_bool() == Some(true));
            route.surface.lock().unwrap().vsync = on;
            Some(NativeEvent::Vsync)
        }
        b'K' => {
            route.surface.lock().unwrap().cursor = Some(String::from_utf8_lossy(data).into_owned());
            Some(NativeEvent::Cursor)
        }
        _ => None,
    })
}

fn refreshes(window: &Window, done: Arc<Mutex<FrameDone>>, outbox: Outbox, page: u32) {
    window.on_next_display_frame(move |window, _| {
        let (ack, idle) = {
            let mut done = done.lock().unwrap();
            (done.refresh(), done.idle())
        };
        if ack {
            let _ = outbox.send(page, json!({"cmd":"presented"}));
        }
        if !idle {
            refreshes(window, done, outbox, page);
        }
    });
}

struct Shown {
    id: u32,
    buffer: Arc<Buffer>,
    scale: f32,
}

#[derive(Default)]
struct FrameDone {
    acked: bool,

    deferred: bool,
}

impl FrameDone {
    fn painted(&mut self) -> bool {
        if self.acked {
            self.deferred = true;
            false
        } else {
            self.acked = true;
            true
        }
    }

    fn refresh(&mut self) -> bool {
        self.acked = std::mem::take(&mut self.deferred);
        self.acked
    }

    fn idle(&self) -> bool {
        !self.acked && !self.deferred
    }
}

pub(super) struct Presenter {
    outbox: Outbox,
    page: u32,
    imports: HashMap<u32, gpui::DmabufImport>,
    window: Option<gpui::AnyWindowHandle>,
    shown: Option<Shown>,
    done: Arc<Mutex<FrameDone>>,

    readback: bool,

    stale: bool,

    missed: bool,
    pub(super) ticking: bool,
    last_tick: Option<Instant>,
    frame_interval: f64,
    refresh_mhz: u32,
    focused: Option<bool>,
    active: Option<bool>,
    #[cfg(feature = "browser-fixture")]
    pub(super) log: super::FrameLog,
}

impl Presenter {
    pub(super) fn new(outbox: Outbox, page: u32) -> Self {
        Self {
            outbox,
            page,
            imports: HashMap::new(),
            window: None,
            shown: None,
            done: Arc::default(),
            readback: false,
            stale: true,
            missed: false,
            ticking: false,
            last_tick: None,
            frame_interval: 0.,
            refresh_mhz: 60_000,
            focused: None,
            active: None,
            #[cfg(feature = "browser-fixture")]
            log: Default::default(),
        }
    }

    fn send(&self, command: Value) {
        let _ = self.outbox.send(self.page, command);
    }

    pub(super) fn sync_focus(&mut self, focused: bool, active: bool) {
        if self.focused.replace(focused) != Some(focused) {
            self.send(json!({"cmd":"focus","value":u8::from(focused)}));
        }
        if self.active.replace(active) != Some(active) {
            self.send(json!({"cmd":"active","value":u8::from(active)}));
        }
    }

    pub(super) fn vblank(&mut self) {
        self.vblank_at(Instant::now());
    }

    fn vblank_at(&mut self, now: Instant) {
        if let Some(last) = self.last_tick.replace(now) {
            let interval = now.duration_since(last).as_secs_f64();

            if interval > 0.001 && interval < 0.05 {
                self.frame_interval = if self.frame_interval == 0. {
                    interval
                } else {
                    self.frame_interval * 0.97 + interval * 0.03
                };
                let mhz = (1000. / self.frame_interval).round() as u32;
                if mhz.abs_diff(self.refresh_mhz) * 20 > self.refresh_mhz {
                    self.refresh_mhz = mhz;
                    self.send(json!({"cmd":"refresh","mhz":mhz}));
                }
            }
        }
        self.send(json!({"cmd":"vblank"}));
    }

    fn frame_done(&self, window: &Window) {
        let (idle, ack) = {
            let mut done = self.done.lock().unwrap();
            (done.idle(), done.painted())
        };
        if ack {
            self.send(json!({"cmd":"presented"}));
        }
        if idle {
            refreshes(window, self.done.clone(), self.outbox.clone(), self.page);
        }
    }

    pub(super) fn stop_ticking(&mut self) {
        self.ticking = false;
        self.last_tick = None;
    }

    pub(super) fn paint(
        &mut self,
        route: &Route,
        image: &mut Option<Arc<RenderImage>>,
        bounds: Bounds<gpui::Pixels>,
        window: &mut Window,
    ) {
        let next = {
            let mut surface = route.surface.lock().unwrap();
            for id in std::mem::take(&mut surface.forgotten) {
                self.imports.remove(&id);
            }
            surface.frame.take().map(|frame| {
                let buffer = surface.buffers.get(&frame.buffer).cloned();
                (frame, buffer)
            })
        };
        let handle = window.window_handle();
        if self.window != Some(handle) {
            if self.window.replace(handle).is_some() {
                self.done = Arc::default();
                self.send(json!({"cmd":"presented"}));
            }
            self.imports.clear();
            *image = None;
        }
        match next {
            Some((frame, Some(buffer))) => self.apply(frame, buffer, image, window),

            Some((frame, None)) => {
                self.missed = true;
                self.send(json!({"cmd":"released","buffer":frame.buffer}));
                self.frame_done(window);
            }
            None => {
                let lost = image
                    .as_ref()
                    .is_some_and(|image| window.insert_blank_image(image, 0).unwrap_or(false));
                if image.is_none() || self.stale || lost {
                    self.refill(image, window);
                }
            }
        }
        if let (Some(image), Some(shown)) = (image.as_ref(), &self.shown)
            && !self.stale
        {
            let pixels = image.size(0);
            let viewport = Bounds::new(
                bounds.origin,
                size(
                    gpui::px(pixels.width.0 as f32 / shown.scale),
                    gpui::px(pixels.height.0 as f32 / shown.scale),
                ),
            );
            let _ = window.paint_image(viewport, Default::default(), image.clone(), 0, false);
        }
    }

    fn image_for(
        &mut self,
        buffer: &Buffer,
        image: &mut Option<Arc<RenderImage>>,
        window: &mut Window,
    ) -> Arc<RenderImage> {
        let pixels = buffer.size();
        if image.as_ref().map(|image| image.size(0)) != Some(pixels) {
            if let Some(old) = image.take() {
                let _ = window.drop_image(old);
            }
            *image = Some(Arc::new(RenderImage::blank(pixels)));
            self.stale = true;
        }
        image.clone().unwrap()
    }

    fn refill(&mut self, image: &mut Option<Arc<RenderImage>>, window: &mut Window) {
        let Some((id, buffer)) = self.shown.as_ref().map(|s| (s.id, s.buffer.clone())) else {
            return;
        };
        let target = self.image_for(&buffer, image, window);
        match self.copy(window, &target, &buffer, id, None, None) {
            Ok(()) => self.stale = false,
            Err(error) => tracing::warn!("browser frame could not be restored: {error:#}"),
        }
    }

    fn apply(
        &mut self,
        frame: Frame,
        buffer: Arc<Buffer>,
        image: &mut Option<Arc<RenderImage>>,
        window: &mut Window,
    ) {
        let target = self.image_for(&buffer, image, window);
        let damage = (!self.stale && !self.missed).then_some(&frame.damage[..]);

        let previous = self
            .shown
            .take()
            .filter(|shown| shown.buffer.kind == Kind::Dmabuf && shown.id != frame.buffer);
        let release = previous.map(|previous| {
            let outbox = self.outbox.clone();
            let page = self.page;
            Box::new(move || {
                let _ = outbox.send(page, json!({"cmd":"released","buffer":previous.id}));
            }) as Box<dyn FnOnce() + Send>
        });
        match self.copy(window, &target, &buffer, frame.buffer, damage, release) {
            Ok(()) => {
                self.stale = false;
                self.missed = false;
                self.shown = Some(Shown {
                    id: frame.buffer,
                    buffer,
                    scale: frame.scale,
                });
                self.frame_done(window);
                #[cfg(feature = "browser-fixture")]
                self.log.painted();
            }
            Err(error) if buffer.kind == Kind::Dmabuf && !self.readback => {
                tracing::warn!("browser frames fall back to shared memory: {error:#}");
                self.readback = true;
                self.stale = true;
                self.send(json!({"cmd":"readback","buffer":frame.buffer}));
            }
            Err(error) => {
                tracing::warn!("browser frame dropped: {error:#}");
                self.stale = true;
                self.frame_done(window);
                if buffer.kind == Kind::Dmabuf {
                    self.send(json!({"cmd":"released","buffer":frame.buffer}));
                }
            }
        }
    }

    fn copy(
        &mut self,
        window: &mut Window,
        image: &RenderImage,
        buffer: &Buffer,
        id: u32,
        damage: Option<&[Bounds<DevicePixels>]>,
        mut release: Option<Box<dyn FnOnce() + Send>>,
    ) -> anyhow::Result<()> {
        let result = (|| {
            let whole = Bounds::new(point(DevicePixels(0), DevicePixels(0)), buffer.size());

            let created = window.insert_blank_image(image, 0)?;
            let mut regions: Vec<_> = damage
                .filter(|_| !created)
                .unwrap_or(std::slice::from_ref(&whole))
                .iter()
                .map(|region| region.intersect(&whole))
                .filter(|region| region.size.width.0 > 0 && region.size.height.0 > 0)
                .collect();

            if regions.is_empty() {
                regions.push(whole);
            }
            let result = match buffer.kind {
                Kind::Shm => Self::copy_pixels(window, image, buffer, &regions, &mut release),
                Kind::Dmabuf => {
                    let fresh = !self.imports.contains_key(&id);
                    match self.copy_imported(window, image, buffer, id, &regions, &mut release) {
                        Err(_) if !fresh => {
                            self.imports.clear();
                            let whole = [whole];
                            self.copy_imported(window, image, buffer, id, &whole, &mut release)
                        }
                        result => result,
                    }
                }
            };
            #[cfg(feature = "browser-fixture")]
            if result.is_ok() {
                let pixels: i64 = regions
                    .iter()
                    .map(|r| i64::from(r.size.width.0) * i64::from(r.size.height.0))
                    .sum();
                self.log
                    .copied(pixels as u64 * 4, buffer.kind == Kind::Dmabuf);
            }
            result
        })();
        if let Some(release) = release {
            let nothing = AtlasTileUpdate::Pixels {
                bytes: &[],
                bytes_per_row: 0,
            };
            let _ = window.update_image(image, 0, Bounds::default(), nothing, Some(release));
        }
        result
    }

    fn copy_pixels(
        window: &mut Window,
        image: &RenderImage,
        buffer: &Buffer,
        regions: &[Bounds<DevicePixels>],
        release: &mut Option<Box<dyn FnOnce() + Send>>,
    ) -> anyhow::Result<()> {
        let pixels = buffer
            .pixels()
            .ok_or_else(|| anyhow::anyhow!("the frame mirror cannot be mapped"))?;
        for region in regions {
            let start = buffer.offset as usize
                + region.origin.y.0 as usize * buffer.stride as usize
                + region.origin.x.0 as usize * 4;
            let update = AtlasTileUpdate::Pixels {
                bytes: &pixels[start..],
                bytes_per_row: buffer.stride,
            };
            anyhow::ensure!(
                window.update_image(image, 0, *region, update, release.take())?,
                "the atlas cannot update browser frames in place"
            );
        }
        Ok(())
    }

    fn copy_imported(
        &mut self,
        window: &mut Window,
        image: &RenderImage,
        buffer: &Buffer,
        id: u32,
        regions: &[Bounds<DevicePixels>],
        release: &mut Option<Box<dyn FnOnce() + Send>>,
    ) -> anyhow::Result<()> {
        let import = match self.imports.entry(id) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(window.import_dmabuf(&gpui::Dmabuf {
                    fd: buffer.fd.as_fd(),
                    width: buffer.width,
                    height: buffer.height,
                    fourcc: buffer.fourcc,
                    modifier: buffer.modifier,
                    offset: buffer.offset,
                    stride: buffer.stride,
                })?)
            }
        };
        let source = import.id();
        for region in regions {
            let update = AtlasTileUpdate::Dmabuf {
                buffer: source,
                origin: region.origin,
            };

            anyhow::ensure!(
                window.update_image(image, 0, *region, update, release.take())?,
                "the atlas cannot copy dma-bufs"
            );
        }
        Ok(())
    }
}

#[cfg(feature = "browser-fixture")]
impl Surface {
    pub(super) fn fixture_buffers(&self) -> usize {
        self.buffers.len()
    }
}

#[cfg(feature = "browser-fixture")]
impl Presenter {
    pub(super) fn fixture_frames(&self) -> Value {
        let shown = self.shown.as_ref().map(|shown| &shown.buffer);
        json!({
            "kind": shown.map(|b| if b.kind == Kind::Dmabuf { "dmabuf" } else { "shm" }),
            "modifier": shown.map(|b| format!("{:#018x}", b.modifier)),
            "size": shown.map(|b| [b.width, b.height]),
            "imports": self.imports.len(),
            "readback": self.readback,

            "vblankMs": self.last_tick.map(|tick| tick.elapsed().as_secs_f64() * 1000.),
        })
    }
}

pub(super) fn scroll_command(
    origin: gpui::Point<gpui::Pixels>,
    event: &gpui::ScrollWheelEvent,
) -> Value {
    let position = event.position - origin;
    let (delta, precise) = match event.delta {
        gpui::ScrollDelta::Pixels(delta) => (point(f32::from(delta.x), f32::from(delta.y)), true),
        gpui::ScrollDelta::Lines(delta) => (delta, false),
    };
    json!({
        "cmd": "scroll",
        "x": f32::from(position.x),
        "y": f32::from(position.y),
        "dx": delta.x / GPUI_SCROLL_SCALE,
        "dy": delta.y / GPUI_SCROLL_SCALE,
        "precise": precise,
        "stop": event.touch_phase == gpui::TouchPhase::Ended,
        "mods": super::modifiers_mask(event.modifiers),
    })
}

pub(super) fn cursor_style(name: &str) -> gpui::CursorStyle {
    use gpui::CursorStyle::*;
    match name {
        "pointer" => PointingHand,
        "text" => IBeam,
        "vertical-text" => IBeamCursorForVerticalLayout,
        "crosshair" | "cell" => Crosshair,
        "grab" => OpenHand,
        "grabbing" | "move" | "all-scroll" => ClosedHand,
        "not-allowed" | "no-drop" => OperationNotAllowed,
        "alias" => DragLink,
        "copy" => DragCopy,
        "context-menu" => ContextualMenu,
        "col-resize" => ResizeColumn,
        "row-resize" => ResizeRow,
        "ew-resize" => ResizeLeftRight,
        "ns-resize" => ResizeUpDown,
        "e-resize" => ResizeRight,
        "w-resize" => ResizeLeft,
        "n-resize" => ResizeUp,
        "s-resize" => ResizeDown,
        "nesw-resize" | "ne-resize" | "sw-resize" => ResizeUpRightDownLeft,
        "nwse-resize" | "nw-resize" | "se-resize" => ResizeUpLeftDownRight,

        _ => Arrow,
    }
}

#[cfg(test)]
#[path = "wpe_tests.rs"]
mod tests;
