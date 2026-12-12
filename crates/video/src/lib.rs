//! Video pipeline: compressed packets -> decoder (in-process on Windows via
//! Media Foundation when available, otherwise an ffmpeg subprocess with
//! hardware decode when the platform offers it) -> NV12 frames -> a
//! capacity-1 "latest frame" slot.
//!
//! Invariant: compressed packets are NEVER dropped (later frames may
//! reference them); only fully decoded frames may be superseded in the
//! slot, which is exactly the latency-optimal policy.

use ac_protocol::{Codec, VideoConfig};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

mod annexb;
mod ffmpeg_cli;
#[cfg(windows)]
mod mf;

pub use annexb::{split_access_units, AnnexBSplitter};

pub fn find_ffmpeg() -> PathBuf {
    if let Ok(p) = std::env::var("FFMPEG") {
        return PathBuf::from(p);
    }
    PathBuf::from(if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    })
}

/// Keep console-subsystem children (`ffmpeg.exe`) from flashing a console
/// window when spawned by the GUI-subsystem apps (which have no console of
/// their own): Windows would otherwise allocate one per child. Redirected
/// stdio (pipes) still works with CREATE_NO_WINDOW.
pub(crate) fn no_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Hardware-acceleration candidates for this OS as (hwaccel, video-filter),
/// all producing NV12. Order matters: tried in sequence by a real-decode
/// probe. (On this Windows/ffmpeg build, d3d11va surfaces cannot be
/// downloaded by the filter graph, while dxva2 converts directly —
/// verified empirically.)
pub fn hwaccel_candidates() -> Vec<(&'static str, &'static str)> {
    if cfg!(windows) {
        vec![
            ("dxva2", "format=nv12"),
            ("d3d11va", "hwdownload,format=nv12"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![("videotoolbox", "format=nv12")]
    } else if cfg!(target_os = "linux") {
        vec![("vaapi", "hwdownload,format=nv12")]
    } else {
        Vec::new()
    }
}

/// Real probe: generate a tiny encoded clip, then try to *decode* it with
/// each hwaccel candidate. Returns the first (hwaccel, filter) that yields
/// actual NV12 bytes, or None (caller falls back to software decoding).
pub fn probe_hwaccel(codec: Codec) -> Option<(&'static str, &'static str)> {
    for (hw, vf) in hwaccel_candidates() {
        if probe_one(codec, hw, vf) {
            return Some((hw, vf));
        }
    }
    None
}

fn probe_one(codec: Codec, hw: &str, vf: &str) -> bool {
    let enc_name = match codec {
        Codec::H264 => "libx264",
        Codec::H265 => "libx265",
        Codec::Av1 => "libsvtav1",
    };
    let mut gen_cmd = Command::new(find_ffmpeg());
    no_console_window(&mut gen_cmd);
    let gen = gen_cmd
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x240:r=10",
            "-frames:v",
            "10",
            "-c:v",
            enc_name,
            "-f",
            codec.ffmpeg_name(),
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let Ok(gen) = gen else { return false };
    if !gen.status.success() || gen.stdout.is_empty() {
        return false;
    }
    let mut dec_cmd = Command::new(find_ffmpeg());
    no_console_window(&mut dec_cmd);
    let mut child = match dec_cmd
        .args([
            "-v",
            "error",
            "-hwaccel",
            hw,
            "-f",
            codec.ffmpeg_name(),
            "-i",
            "pipe:0",
            "-vf",
            vf,
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let clip = gen.stdout.clone();
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&clip);
        })
    });
    let mut out = child.stdout.take().unwrap();
    let mut bytes = Vec::new();
    let _ = out.read_to_end(&mut bytes);
    if let Some(w) = writer {
        let _ = w.join();
    }
    child.wait().map(|s| s.success()).unwrap_or(false) && bytes.len() >= 320 * 240 * 3 / 2
}

/// Pixel layout of a decoded frame as delivered on the CPU side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 4 bytes per pixel, tightly packed.
    Rgba,
    /// Y plane (w×h) followed by interleaved UV plane (w/2 × h/2 × 2),
    /// both tightly packed (pitch == row width), 1.5 bytes per pixel.
    Nv12,
}

impl PixelFormat {
    pub fn frame_size(self, width: u32, height: u32) -> usize {
        match self {
            PixelFormat::Rgba => width as usize * height as usize * 4,
            PixelFormat::Nv12 => width as usize * height as usize * 3 / 2,
        }
    }

    /// Luma of the pixel at (x, y) as u8 (BT.601 approximation for RGBA).
    pub fn luma(self, data: &[u8], width: u32, height: u32, x: u32, y: u32) -> u8 {
        let i = y as usize * width as usize + x as usize;
        match self {
            PixelFormat::Rgba => {
                let o = i * 4;
                (data[o] as u32 * 299 + data[o + 1] as u32 * 587 + data[o + 2] as u32 * 114) as u8
            }
            PixelFormat::Nv12 => {
                let _ = height;
                data[i]
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// Real capture time on the device clock (ns); 0 when unknown.
    pub capture_ns: i64,
    /// Local monotonic time (ns) when the frame came out of the decoder.
    pub decoded_local_ns: u64,
}

impl DecodedFrame {
    /// Coarse luma signature on a 48×96 grid, used to detect picture changes
    /// (input-lag measurement) without scanning the whole frame.
    pub fn signature(&self) -> Vec<u16> {
        const GX: u32 = 48;
        const GY: u32 = 96;
        let (w, h) = (self.width, self.height);
        let mut sig = Vec::with_capacity((GX * GY) as usize);
        for gy in 0..GY {
            for gx in 0..GX {
                let x = (gx * 2 + 1) * w / (GX * 2);
                let y = (gy * 2 + 1) * h / (GY * 2);
                sig.push(self.format.luma(&self.data, w, h, x, y) as u16);
            }
        }
        sig
    }
}

/// Mean absolute luma difference (0..255) between two signatures.
pub fn signature_diff(a: &[u16], b: &[u16]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 255.0;
    }
    let sum: u32 = a
        .iter()
        .zip(b)
        .map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs())
        .sum();
    sum as f32 / a.len() as f32
}

/// Consumer of decoded frames, called on the decoder's output thread.
/// Implementations must return quickly (the next frame is not decoded to
/// the sink until they do).
pub trait FrameSink: Send + Sync + 'static {
    fn on_frame(&self, frame: DecodedFrame);
}

/// One compressed packet handed to a decoder.
#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    pub capture_ns: i64,
    pub encoded_ns: i64,
    pub keyframe: bool,
    pub config: bool,
}

pub trait PacketDecoder: Send {
    fn send(&mut self, packet: &Packet<'_>) -> Result<(), String>;
}

/// Which decoder implementation to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderPreference {
    /// In-process decoder when the platform has one, else ffmpeg.
    Auto,
    /// Force the ffmpeg subprocess path (also the non-Windows fallback).
    FfmpegCli,
}

pub struct Decoder {
    inner: Box<dyn PacketDecoder>,
    /// Human-readable backend name, e.g. "media-foundation (hardware)".
    pub backend: String,
    pub hardware: bool,
}

impl Decoder {
    pub fn spawn(
        cfg: &VideoConfig,
        try_hw: bool,
        preference: DecoderPreference,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Self, String> {
        if preference == DecoderPreference::Auto {
            #[cfg(windows)]
            {
                let sink = sink.clone();
                match mf::MfDecoder::new(cfg, try_hw, sink) {
                    Ok((d, name, hardware)) => {
                        return Ok(Self {
                            inner: Box::new(d),
                            backend: name,
                            hardware,
                        });
                    }
                    Err(e) => eprintln!("ac: in-process decoder unavailable ({e}); using ffmpeg"),
                }
            }
            #[cfg(not(windows))]
            let _ = try_hw;
        }
        let (d, name, hardware) = ffmpeg_cli::FfmpegDecoder::new(cfg, try_hw, sink)?;
        Ok(Self {
            inner: Box::new(d),
            backend: name,
            hardware,
        })
    }

    pub fn send(&mut self, packet: &Packet<'_>) -> Result<(), String> {
        self.inner.send(packet)
    }
}

pub fn local_now_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Capacity-1 slot: producers overwrite; consumers take the newest.
pub struct LatestFrame<T> {
    slot: Mutex<Option<T>>,
    pub dropped_decoded: AtomicU64,
    pub produced: AtomicU64,
}
impl<T> Default for LatestFrame<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
            dropped_decoded: AtomicU64::new(0),
            produced: AtomicU64::new(0),
        }
    }
}
impl<T> LatestFrame<T> {
    pub fn put(&self, v: T) {
        self.produced.fetch_add(1, Ordering::Relaxed);
        let mut g = self.slot.lock().unwrap();
        if g.replace(v).is_some() {
            self.dropped_decoded.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn take(&self) -> Option<T> {
        self.slot.lock().unwrap().take()
    }
    pub fn has(&self) -> bool {
        self.slot.lock().unwrap().is_some()
    }
}

/// Percentile statistics for one latency stage (milliseconds).
#[derive(Default, Clone)]
pub struct StageStats {
    samples: Vec<f32>,
    pub count: u64,
}
impl StageStats {
    pub fn push(&mut self, ms: f32) {
        self.count += 1;
        if ms.is_finite() && ms >= 0.0 {
            self.samples.push(ms);
            if self.samples.len() > 16_384 {
                self.samples.drain(..4096);
            }
        }
    }
    fn pct(&self, p: f64) -> f32 {
        if self.samples.is_empty() {
            return f32::NAN;
        }
        let mut v = self.samples.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let idx = ((p / 100.0) * (v.len() - 1) as f64).round() as usize;
        v[idx.min(v.len() - 1)]
    }
    pub fn p50(&self) -> f32 {
        self.pct(50.0)
    }
    pub fn p95(&self) -> f32 {
        self.pct(95.0)
    }
    pub fn p99(&self) -> f32 {
        self.pct(99.0)
    }
    pub fn mean(&self) -> f32 {
        if self.samples.is_empty() {
            f32::NAN
        } else {
            self.samples.iter().sum::<f32>() / self.samples.len() as f32
        }
    }
}

#[derive(Default, Clone)]
pub struct LatencyStats {
    /// Device side: frame drawn -> encoder emitted it.
    pub encode_ms: StageStats,
    /// Device encoder output -> packet received on the PC (transport).
    pub transport_ms: StageStats,
    /// Packet received on the PC -> frame out of the decoder.
    pub recv_to_decoded_ms: StageStats,
    /// Frame out of the decoder -> presented.
    pub decoded_to_present_ms: StageStats,
    /// Frame drawn on the device -> presented on the PC.
    pub end_to_end_ms: StageStats,
    /// Input event sent on the PC -> first presented frame reflecting it.
    pub input_lag_ms: StageStats,
}
impl LatencyStats {
    pub fn report(&self) -> String {
        let f = |s: &StageStats| {
            format!(
                "n={} p50={:.1} p95={:.1} p99={:.1} mean={:.1}ms",
                s.count,
                s.p50(),
                s.p95(),
                s.p99(),
                s.mean()
            )
        };
        format!(
            "encode (device)  {}\ntransport        {}\nrecv->decoded    {}\ndecoded->present {}\ncapture->present {}\ninput->visible   {}",
            f(&self.encode_ms),
            f(&self.transport_ms),
            f(&self.recv_to_decoded_ms),
            f(&self.decoded_to_present_ms),
            f(&self.end_to_end_ms),
            f(&self.input_lag_ms)
        )
    }
}

/// Records Annex-B packets to a file (.h264/.h265 — remux with ffmpeg).
pub struct Recorder {
    tx: Option<mpsc::SyncSender<Vec<u8>>>,
    pub packets: Arc<AtomicU64>,
    pub bytes: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    pub fn spawn(path: PathBuf) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(256);
        let packets = Arc::new(AtomicU64::new(0));
        let bytes = Arc::new(AtomicU64::new(0));
        let (pk, by) = (packets.clone(), bytes.clone());
        let handle = std::thread::spawn(move || {
            if let Ok(mut f) = std::fs::File::create(&path) {
                while let Ok(data) = rx.recv() {
                    pk.fetch_add(1, Ordering::Relaxed);
                    by.fetch_add(data.len() as u64, Ordering::Relaxed);
                    let _ = f.write_all(&data);
                }
            }
        });
        Ok(Self {
            tx: Some(tx),
            packets,
            bytes,
            handle: Some(handle),
        })
    }
    pub fn send(&self, data: Vec<u8>) {
        let _ = self.tx.as_ref().map(|t| t.try_send(data));
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Synthetic test source (lavfi -> encoder) used by --demo / --bench
/// without a device. Yields Annex-B chunks with synthetic timestamps.
pub struct SyntheticSource {
    child: Child,
    pub packets_received: Arc<AtomicU64>,
}

pub type SyntheticRx = mpsc::Receiver<(Vec<u8>, i64)>;

impl SyntheticSource {
    /// Spawn and return a channel of (chunk, approx_capture_ns) throttled by
    /// the encoder's `-re` pacing; plus the child handle holder.
    pub fn spawn_reader(
        width: u16,
        height: u16,
        fps: u16,
        bitrate_kbps: u32,
    ) -> Result<(SyntheticRx, SyntheticSource), String> {
        let mut enc_cmd = Command::new(find_ffmpeg());
        no_console_window(&mut enc_cmd);
        let mut child = enc_cmd
            .args([
                "-v",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size={width}x{height}:rate={fps}"),
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-b:v",
                &format!("{bitrate_kbps}k"),
                "-g",
                "30",
                "-f",
                "h264",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn synthetic source: {e}"))?;
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let start = std::time::Instant::now();
        let interval_ns = 1_000_000_000i64 / fps.max(1) as i64;
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            let mut n: i64 = 0;
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => {
                        let pts = start.elapsed().as_nanos() as i64 + n * interval_ns;
                        n += 1;
                        if tx.send((buf[..k].to_vec(), pts)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok((
            rx,
            SyntheticSource {
                child,
                packets_received: Arc::new(AtomicU64::new(0)),
            },
        ))
    }
}
impl Drop for SyntheticSource {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let mut s = StageStats::default();
        for v in [1.0f32, 2.0, 3.0, 4.0, 100.0] {
            s.push(v);
        }
        assert_eq!(s.p50(), 3.0);
        assert!((s.p95() - 100.0).abs() < 0.01);
        assert_eq!(s.count, 5);
    }

    #[test]
    fn latest_slot_drops_decoded_only() {
        let slot = LatestFrame::<u32>::default();
        slot.put(1);
        slot.put(2);
        slot.put(3);
        assert_eq!(slot.dropped_decoded.load(Ordering::Relaxed), 2);
        assert_eq!(slot.take(), Some(3));
        assert_eq!(slot.take(), None);
    }

    #[test]
    fn nv12_layout_and_signature() {
        let (w, h) = (16u32, 16u32);
        let size = PixelFormat::Nv12.frame_size(w, h);
        assert_eq!(size, 384);
        let mut data = vec![0u8; size];
        data[3 * w as usize + 5] = 200;
        assert_eq!(PixelFormat::Nv12.luma(&data, w, h, 5, 3), 200);
        let a = DecodedFrame {
            data: data.clone(),
            width: w,
            height: h,
            format: PixelFormat::Nv12,
            capture_ns: 0,
            decoded_local_ns: 0,
        };
        let sig = a.signature();
        assert_eq!(sig.len(), 48 * 96);
        data[3 * w as usize + 5] = 0;
        data[10 * w as usize + 2] = 200;
        let b = DecodedFrame {
            data,
            width: w,
            height: h,
            format: PixelFormat::Nv12,
            capture_ns: 0,
            decoded_local_ns: 0,
        };
        assert!(signature_diff(&sig, &b.signature()) > 0.0);
        assert_eq!(signature_diff(&sig, &a.signature()), 0.0);
    }
}
