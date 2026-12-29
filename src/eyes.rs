//! Screen capture straight from the compositor into shared memory, plus the
//! cheap frame comparison that lets waits finish without asking the model.

use crate::hypr::{self, Monitor};
use anyhow::{Context, Result, bail};
use memmap2::MmapMut;
use std::{
    os::fd::{AsFd, AsRawFd},
    sync::Mutex,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_buffer::WlBuffer, wl_output::{self, WlOutput}, wl_registry, wl_shm::{Format, WlShm}, wl_shm_pool::WlShmPool},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// Long edge of the picture the model sees. Text stays legible and a 16:9
/// screen costs about 1,200 tokens.
const LONG_EDGE: u32 = 1280;
const GRID: (usize, usize) = (48, 27);

#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// BGRX, four bytes per pixel.
    pixels: Vec<u8>,
    pub monitor: Monitor,
}

impl Frame {
    pub fn jpeg(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(200_000);
        jpeg_encoder::Encoder::new(&mut out, 80).encode(&self.pixels, self.width as u16, self.height as u16, jpeg_encoder::ColorType::Bgra)?;
        Ok(out)
    }

    /// From picture pixels to layout coordinates.
    pub fn to_layout(&self, x: f64, y: f64) -> (f64, f64) {
        let (w, h) = self.monitor.logical();
        (self.monitor.x as f64 + x * w / self.width as f64, self.monitor.y as f64 + y * h / self.height as f64)
    }

    /// Average brightness per tile: enough to notice change, cheap to compare.
    pub fn tiles(&self) -> Vec<u8> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out = Vec::with_capacity(GRID.0 * GRID.1);
        for ty in 0..GRID.1 {
            for tx in 0..GRID.0 {
                let (x0, x1) = (tx * w / GRID.0, (tx + 1) * w / GRID.0);
                let (y0, y1) = (ty * h / GRID.1, (ty + 1) * h / GRID.1);
                let (mut sum, mut n) = (0u32, 0u32);
                for y in (y0..y1).step_by(2) {
                    let row = &self.pixels[(y * w + x0) * 4..(y * w + x1) * 4];
                    for p in row.as_chunks::<8>().0 {
                        sum += p[0] as u32 + 2 * p[1] as u32 + p[2] as u32;
                        n += 4;
                    }
                }
                out.push((sum / n.max(1)) as u8);
            }
        }
        out
    }
}

/// How many tiles differ, ignoring a blinking caret or a clock tick.
pub fn difference(a: &[u8], b: &[u8]) -> usize {
    if a.len() != b.len() {
        return usize::MAX;
    }
    a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 2).count()
}

#[derive(Default)]
struct State {
    outputs: Vec<(WlOutput, String)>,
    shape: Option<(Format, u32, u32, u32)>,
    announced: bool,
    done: Option<bool>,
}

struct Buffer {
    shape: (Format, u32, u32, u32),
    map: MmapMut,
    buffer: WlBuffer,
}

struct Inner {
    queue: EventQueue<State>,
    state: State,
    shm: WlShm,
    manager: ZwlrScreencopyManagerV1,
    buffer: Option<Buffer>,
    resizer: fast_image_resize::Resizer,
}

pub struct Eyes(Mutex<Inner>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlOutput, ()> for State {
    fn event(state: &mut Self, output: &WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = event {
            state.outputs.retain(|(o, _)| o != output);
            state.outputs.push((output.clone(), name));
        }
    }
}
impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(state: &mut Self, _: &ZwlrScreencopyFrameV1, event: zwlr_screencopy_frame_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_screencopy_frame_v1::Event::*;
        match event {
            Buffer { format: WEnum::Value(format), width, height, stride } => state.shape = Some((format, width, height, stride)),
            BufferDone => state.announced = true,
            Ready { .. } => state.done = Some(true),
            Failed => state.done = Some(false),
            _ => {}
        }
    }
}
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ZwlrScreencopyManagerV1);

impl Eyes {
    pub fn connect() -> Result<Self> {
        Ok(Self(Mutex::new(Inner::connect()?)))
    }

    /// Capture the focused monitor.
    pub fn look(&self) -> Result<Frame> {
        self.capture(&hypr::focused_monitor()?)
    }

    pub fn capture(&self, monitor: &Monitor) -> Result<Frame> {
        let mut inner = self.0.lock().unwrap();
        if !inner.state.outputs.iter().any(|(_, name)| *name == monitor.name) {
            // Plugged in since the last time.
            *inner = Inner::connect()?;
        }
        let frame = inner.capture(monitor);
        if frame.is_err() {
            // It may have been unplugged and come back, so start over next time.
            inner.state.outputs.clear();
        }
        frame
    }

    /// Block until the picture stops changing, or `limit` passes. Returns the last frame.
    pub fn settle(&self, quiet: Duration, limit: Duration) -> Result<Frame> {
        let started = Instant::now();
        let mut frame = self.look()?;
        let mut tiles = frame.tiles();
        let mut since = Instant::now();
        while since.elapsed() < quiet && started.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(12));
            frame = self.look()?;
            let now = frame.tiles();
            if difference(&tiles, &now) > 1 {
                since = Instant::now();
            }
            tiles = now;
        }
        Ok(frame)
    }
}

fn bind_outputs(conn: &Connection, globals: &wayland_client::globals::GlobalList, qh: &QueueHandle<State>) {
    let _ = conn;
    for g in globals.contents().clone_list() {
        if g.interface == WlOutput::interface().name && g.version >= 4 {
            globals.registry().bind::<WlOutput, _, _>(g.name, 4, qh, ());
        }
    }
}

impl Inner {
    fn connect() -> Result<Self> {
        let conn = Connection::connect_to_env().context("connecting to Wayland")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let shm: WlShm = globals.bind(&qh, 1..=1, ())?;
        let manager: ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ()).context("compositor has no screencopy")?;
        let mut state = State::default();
        bind_outputs(&conn, &globals, &qh);
        queue.roundtrip(&mut state)?;
        Ok(Self { queue, state, shm, manager, buffer: None, resizer: fast_image_resize::Resizer::new() })
    }

    /// Wait for news from the compositor, but not forever: a screen that is
    /// off may never give a picture.
    fn dispatch(&mut self, until: Instant) -> Result<()> {
        if self.queue.dispatch_pending(&mut self.state)? > 0 {
            return Ok(());
        }
        self.queue.flush()?;
        if let Some(read) = self.queue.prepare_read() {
            let left = until.saturating_duration_since(Instant::now()).as_millis() as i32;
            let mut poll = libc::pollfd { fd: read.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // Safe: one valid descriptor, for as long as the call takes.
            if unsafe { libc::poll(&mut poll, 1, left) } == 0 {
                bail!("the screen gave no picture; is it off?");
            }
            read.read()?;
        }
        self.queue.dispatch_pending(&mut self.state)?;
        Ok(())
    }

    fn capture(&mut self, monitor: &Monitor) -> Result<Frame> {
        let until = Instant::now() + Duration::from_secs(2);
        let qh = self.queue.handle();
        let Some((output, _)) = self.state.outputs.iter().find(|(_, n)| *n == monitor.name) else {
            bail!("monitor {} appeared after capture started", monitor.name);
        };
        self.state.shape = None;
        self.state.announced = false;
        self.state.done = None;
        let frame = self.manager.capture_output(0, output, &qh, ());
        while !self.state.announced && self.state.done.is_none() {
            self.dispatch(until).inspect_err(|_| frame.destroy())?;
        }
        let shape = self.state.shape.context("compositor offered no shared-memory capture")?;
        if self.buffer.as_ref().is_none_or(|b| b.shape != shape) {
            if let Some(old) = self.buffer.take() {
                old.buffer.destroy();
            }
            self.buffer = Some(allocate(&self.shm, shape, &qh)?);
        }
        let buffer = self.buffer.as_ref().unwrap();
        frame.copy(&buffer.buffer);
        while self.state.done.is_none() {
            self.dispatch(until).inspect_err(|_| frame.destroy())?;
        }
        frame.destroy();
        if self.state.done == Some(false) {
            bail!("the compositor refused to capture the screen");
        }
        self.reduce(shape, monitor)
    }

    fn reduce(&mut self, (format, w, h, stride): (Format, u32, u32, u32), monitor: &Monitor) -> Result<Frame> {
        use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, images::{Image, ImageRef}};
        let map = &self.buffer.as_ref().unwrap().map;
        let (sw, sh) = if w.max(h) > LONG_EDGE {
            let k = LONG_EDGE as f64 / w.max(h) as f64;
            ((w as f64 * k).round() as u32, (h as f64 * k).round() as u32)
        } else {
            (w, h)
        };
        // Packed rows can be scaled in place; padded ones need a copy first.
        let packed: Vec<u8>;
        let source: &[u8] = if stride == w * 4 {
            &map[..(stride * h) as usize]
        } else {
            packed = map.chunks_exact(stride as usize).take(h as usize).flat_map(|row| &row[..(w * 4) as usize]).copied().collect();
            &packed
        };
        let ten_bit = matches!(format, Format::Xrgb2101010 | Format::Argb2101010 | Format::Xbgr2101010 | Format::Abgr2101010);
        let eight: Vec<u8>;
        let source = if ten_bit {
            eight = source.as_chunks::<4>().0.iter().flat_map(|p| {
                let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                [(v >> 2) as u8, (v >> 12) as u8, (v >> 22) as u8, 255]
            }).collect();
            &eight
        } else {
            source
        };
        let src = ImageRef::new(w, h, source, PixelType::U8x4)?;
        let mut dst = Image::new(sw, sh, PixelType::U8x4);
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Hamming)).use_alpha(false);
        self.resizer.resize(&src, &mut dst, &options)?;
        let mut pixels = dst.into_vec();
        match format {
            Format::Xrgb8888 | Format::Argb8888 | Format::Xrgb2101010 | Format::Argb2101010 => {}
            Format::Xbgr8888 | Format::Abgr8888 | Format::Xbgr2101010 | Format::Abgr2101010 => {
                pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
            }
            other => bail!("unsupported capture format {other:?}"),
        }
        let (width, height, pixels) = rotate(sw, sh, pixels, monitor.transform);
        Ok(Frame { width, height, pixels, monitor: monitor.clone() })
    }
}

/// Screencopy hands over the panel's own orientation; turn it upright.
fn rotate(w: u32, h: u32, src: Vec<u8>, transform: i32) -> (u32, u32, Vec<u8>) {
    if transform == 0 {
        return (w, h, src);
    }
    let (w, h) = (w as usize, h as usize);
    let (nw, nh) = if transform % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; src.len()];
    for y in 0..nh {
        for x in 0..nw {
            let fx = if transform >= 4 { nw - 1 - x } else { x };
            let (sx, sy) = match transform % 4 {
                1 => (w - 1 - y, fx),
                2 => (w - 1 - fx, h - 1 - y),
                3 => (y, h - 1 - fx),
                _ => (fx, y),
            };
            let (d, s) = ((y * nw + x) * 4, (sy * w + sx) * 4);
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (nw as u32, nh as u32, out)
}

fn allocate(shm: &WlShm, shape: (Format, u32, u32, u32), qh: &QueueHandle<State>) -> Result<Buffer> {
    let (format, w, h, stride) = shape;
    let file = crate::hands::memfd("handsfree-capture")?;
    file.set_len((stride * h) as u64)?;
    let map = unsafe { MmapMut::map_mut(&file)? };
    let pool = shm.create_pool(file.as_fd(), (stride * h) as i32, qh, ());
    let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, qh, ());
    pool.destroy();
    Ok(Buffer { shape, map, buffer })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_every_pixel() {
        // 3x2 picture whose first byte is its index.
        let src: Vec<u8> = (0..6u8).flat_map(|n| [n, 0, 0, 0]).collect();
        for t in 0..8 {
            let (w, h, out) = rotate(3, 2, src.clone(), t);
            assert_eq!((w, h), if t % 2 == 1 { (2, 3) } else { (3, 2) });
            let mut seen: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
            seen.sort_unstable();
            assert_eq!(seen, [0, 1, 2, 3, 4, 5], "transform {t}");
        }
    }

    #[test]
    fn small_flicker_is_not_change() {
        assert_eq!(difference(&[10, 10, 10], &[11, 12, 10]), 0);
        assert_eq!(difference(&[10, 10, 10], &[90, 10, 10]), 1);
    }
}
