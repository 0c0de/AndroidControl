//! Video pipeline: Annex-B packets -> ffmpeg (hardware decode when the
//! platform offers it, e.g. d3d11va on Windows) -> RGBA frames -> a
//! capacity-1 "latest frame" slot.
//!
//! Invariant: compressed packets are NEVER dropped (later frames may
//! reference them); only fully decoded frames may be superseded in the
//! slot, which is exactly the latency-optimal policy.

use ac_protocol::{Codec, VideoConfig};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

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

/// Hardware-acceleration candidates for this OS as (hwaccel, video-filter).
/// Order matters: tried in sequence by a real-decode probe. (On this
/// Windows/ffmpeg build, d3d11va surfaces cannot be downloaded by the
/// filter graph, while dxva2 + format=rgba works — verified empirically.)
pub fn hwaccel_candidates() -> Vec<(&'static str, &'static str)> {
    if cfg!(windows) {
        vec![
            ("dxva2", "format=rgba"),
            ("d3d11va", "hwdownload,format=nv12,format=rgba"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![("videotoolbox", "format=rgba")]
    } else if cfg!(target_os = "linux") {
        vec![("vaapi", "hwdownload,format=nv12,format=rgba")]
    } else {
        Vec::new()
    }
}

/// Real probe: generate a tiny encoded clip, then try to *decode* it with
/// each hwaccel candidate. Returns the first (hwaccel, filter) that yields
/// actual RGBA bytes, or None (caller falls back to software decoding).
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
    let gen = Command::new(find_ffmpeg())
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
    let mut child = match Command::new(find_ffmpeg())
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
    child.wait().map(|s| s.success()).unwrap_or(false) && bytes.len() >= 320 * 240 * 4
}

#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Server capture timestamp (ns, server monotonic clock) if known.
    pub pts_ns: i64,
    /// Local monotonic time (ns since process start clock) at decode end.
    pub decoded_local_ns: u64,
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
    samples: Vec<f64>,
    pub count: u64,
}
impl StageStats {
    pub fn push(&mut self, ms: f64) {
        self.count += 1;
        if ms.is_finite() && ms >= 0.0 {
            self.samples.push(ms);
            if self.samples.len() > 16_384 {
                self.samples.drain(..4096);
            }
        }
    }
    fn pct(&self, p: f64) -> f64 {
        if self.samples.is_empty() {
            return f64::NAN;
        }
        let mut v = self.samples.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let idx = ((p / 100.0) * (v.len() - 1) as f64).round() as usize;
        v[idx.min(v.len() - 1)]
    }
    pub fn p50(&self) -> f64 {
        self.pct(50.0)
    }
    pub fn p95(&self) -> f64 {
        self.pct(95.0)
    }
    pub fn p99(&self) -> f64 {
        self.pct(99.0)
    }
    pub fn mean(&self) -> f64 {
        if self.samples.is_empty() {
            f64::NAN
        } else {
            self.samples.iter().sum::<f64>() / self.samples.len() as f64
        }
    }
}

#[derive(Default, Clone)]
pub struct LatencyStats {
    pub capture_to_recv_ms: StageStats,
    pub recv_to_decoded_ms: StageStats,
    pub decoded_to_present_ms: StageStats,
    pub end_to_end_ms: StageStats,
}
impl LatencyStats {
    pub fn report(&self) -> String {
        let f = |s: &StageStats| {
            format!(
                "n={} p50={:.2} p95={:.2} p99={:.2} mean={:.2}ms",
                s.count,
                s.p50(),
                s.p95(),
                s.p99(),
                s.mean()
            )
        };
        format!(
            "capture->recv   {}\nrecv->decoded   {}\ndecoded->present {}\nend-to-end      {}",
            f(&self.capture_to_recv_ms),
            f(&self.recv_to_decoded_ms),
            f(&self.decoded_to_present_ms),
            f(&self.end_to_end_ms)
        )
    }
}

/// ffmpeg-backed decoder. Hardware decode is attempted first (probed);
/// falls back to software transparently. Exposes `hw_used`.
pub struct Decoder {
    input_tx: Option<mpsc::SyncSender<(Vec<u8>, i64)>>,
    child: Arc<Mutex<Option<Child>>>,
    pub hw_used: bool,
    pub frames_decoded: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Decoder {
    pub fn spawn(
        cfg: &VideoConfig,
        try_hw: bool,
    ) -> Result<(Self, Arc<LatestFrame<DecodedFrame>>), String> {
        let hw = if try_hw {
            probe_hwaccel(cfg.codec)
        } else {
            None
        };
        Self::spawn_inner(cfg, hw)
    }

    fn spawn_inner(
        cfg: &VideoConfig,
        hw: Option<(&'static str, &'static str)>,
    ) -> Result<(Self, Arc<LatestFrame<DecodedFrame>>), String> {
        let mut cmd = Command::new(find_ffmpeg());
        // NOTE: no "-fflags nobuffer" — on this ffmpeg build it makes the
        // dxva2 decoder emit zero frames (verified empirically); small
        // probesize keeps startup latency low without that side effect.
        cmd.args([
            "-v",
            "error",
            "-probesize",
            "4096",
            "-analyzeduration",
            "0",
            "-flags",
            "low_delay",
        ]);
        if let Some((h, _)) = hw {
            cmd.args(["-hwaccel", h]);
        }
        // The filter must match the backend (probed): GPU surfaces either
        // convert directly (dxva2/videotoolbox) or need hwdownload first
        // (vaapi). A mismatched graph silently emits nothing.
        let vf = hw.map(|(_, vf)| vf).unwrap_or("format=rgba");
        cmd.args([
            "-f",
            cfg.codec.ffmpeg_name(),
            "-i",
            "pipe:0",
            "-vf",
            vf,
            "-flush_packets",
            "1",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        let mut child = cmd.spawn().map_err(|e| format!("spawn ffmpeg: {e}"))?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel::<(Vec<u8>, i64)>(128);
        let stop = Arc::new(AtomicBool::new(false));
        let frame_size = cfg.width as usize * cfg.height as usize * 4;
        let slot = Arc::new(LatestFrame::<DecodedFrame>::default());
        let decoded = Arc::new(AtomicU64::new(0));

        let pts_queue: Arc<Mutex<VecDeque<i64>>> = Arc::new(Mutex::new(VecDeque::new()));
        let pts_w = pts_queue.clone();
        let stop_w = stop.clone();
        std::thread::spawn(move || {
            while let Ok((data, pts)) = rx.recv() {
                pts_w.lock().unwrap().push_back(pts);
                if stdin.write_all(&data).is_err() || stop_w.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
        let slot_r = slot.clone();
        let decoded_r = decoded.clone();
        let stop_r = stop.clone();
        let (fw, fh) = (cfg.width as u32, cfg.height as u32);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; frame_size];
            while !stop_r.load(Ordering::Relaxed) {
                if stdout.read_exact(&mut buf).is_err() {
                    break;
                }
                let pts_ns = pts_queue.lock().unwrap().pop_front().unwrap_or(0);
                decoded_r.fetch_add(1, Ordering::Relaxed);
                slot_r.put(DecodedFrame {
                    rgba: std::mem::replace(&mut buf, vec![0u8; frame_size]),
                    width: fw,
                    height: fh,
                    pts_ns,
                    decoded_local_ns: local_now_ns(),
                });
            }
        });
        let child = Arc::new(Mutex::new(Some(child)));
        Ok((
            Decoder {
                input_tx: Some(tx),
                child,
                hw_used: hw.is_some(),
                frames_decoded: decoded,
                stop,
            },
            slot,
        ))
    }

    pub fn send(&self, data: Vec<u8>, pts_ns: i64) -> Result<(), String> {
        self.input_tx
            .as_ref()
            .ok_or("decoder closed")?
            .send((data, pts_ns))
            .map_err(|e| e.to_string())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        drop(self.input_tx.take());
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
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
    /// Spawn and return a channel of (chunk, approx_pts_ns) throttled by the
    /// encoder's `-re` pacing; plus the child handle holder.
    pub fn spawn_reader(
        width: u16,
        height: u16,
        fps: u16,
        bitrate_kbps: u32,
    ) -> Result<(SyntheticRx, SyntheticSource), String> {
        let mut child = Command::new(find_ffmpeg())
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
        for v in [1.0f64, 2.0, 3.0, 4.0, 100.0] {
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
}
