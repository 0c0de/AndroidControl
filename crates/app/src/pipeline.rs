//! Networking + threading pipeline: sockets -> decoder -> latest-frame slot.
//!
//! The decoder is fed synchronously on the video receive thread and hands
//! decoded frames straight to the slot (via the FrameSink), so there is no
//! intermediate queue between the network and the decoder.

use crate::cli::Opts;
use ac_adb::Adb;
use ac_protocol::*;
use ac_video::{
    local_now_ns, AnnexBSplitter, DecodedFrame, Decoder, DecoderPreference, FrameSink,
    LatencyStats, LatestFrame, Packet, Recorder,
};
use std::collections::{HashMap, VecDeque};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// An input event awaiting its visible effect on screen.
struct PendingInput {
    sent_local_ns: u64,
    base_signature: Option<Vec<u16>>,
}

pub struct Pipeline {
    pub slot: Arc<LatestFrame<DecodedFrame>>,
    pub control_tx: Mutex<Option<mpsc::Sender<ControlMsg>>>,
    pub dims: Mutex<(u32, u32)>,
    pub config: Mutex<Option<VideoConfig>>,
    pub stats: Arc<Mutex<LatencyStats>>,
    pub clock_offset_ns: Mutex<Option<i64>>,
    pub disconnected: AtomicBool,
    pub hw_used: AtomicBool,
    pub backend_name: Mutex<String>,
    pub frames_received: AtomicU64,
    pub frames_presented: AtomicU64,
    pub decoder: Mutex<Option<Decoder>>,
    pub server_child: Mutex<Option<std::process::Child>>,
    pub recorder: Mutex<Option<Recorder>>,
    recv_times: Mutex<HashMap<i64, u64>>,
    offset_samples: Mutex<Vec<i64>>,
    last_signature: Mutex<Option<Vec<u16>>>,
    pending_inputs: Mutex<VecDeque<PendingInput>>,
}

struct PipeSink {
    pipe: Arc<Pipeline>,
}

impl FrameSink for PipeSink {
    fn on_frame(&self, frame: DecodedFrame) {
        self.pipe.note_decoded(&frame);
        self.pipe.slot.put(frame);
    }
}

impl Pipeline {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slot: Arc::new(LatestFrame::default()),
            control_tx: Mutex::new(None),
            dims: Mutex::new((0, 0)),
            config: Mutex::new(None),
            stats: Arc::new(Mutex::new(LatencyStats::default())),
            clock_offset_ns: Mutex::new(None),
            disconnected: AtomicBool::new(false),
            hw_used: AtomicBool::new(false),
            backend_name: Mutex::new(String::new()),
            frames_received: AtomicU64::new(0),
            frames_presented: AtomicU64::new(0),
            decoder: Mutex::new(None),
            server_child: Mutex::new(None),
            recorder: Mutex::new(None),
            recv_times: Mutex::new(HashMap::new()),
            offset_samples: Mutex::new(Vec::new()),
            last_signature: Mutex::new(None),
            pending_inputs: Mutex::new(VecDeque::new()),
        })
    }

    fn mark_input_sent(&self) {
        let base = self.last_signature.lock().unwrap().clone();
        let mut q = self.pending_inputs.lock().unwrap();
        q.push_back(PendingInput {
            sent_local_ns: local_now_ns(),
            base_signature: base,
        });
        if q.len() > 64 {
            q.pop_front();
        }
    }

    pub fn send_control(&self, msg: ControlMsg) {
        // Measure PC-input -> visible-change lag for real input events
        // (touches, keys, text, scroll); pings and internal requests don't
        // change the picture by themselves.
        let is_input = matches!(
            msg,
            ControlMsg::Touch { .. }
                | ControlMsg::Key { .. }
                | ControlMsg::AndroidKey(_)
                | ControlMsg::Text(_)
                | ControlMsg::Scroll { .. }
        );
        if is_input {
            self.mark_input_sent();
        }
        if let Some(tx) = self.control_tx.lock().unwrap().as_ref() {
            let _ = tx.send(msg);
        }
    }

    fn note_recv(&self, capture_ns: i64, encoded_ns: i64, recv_local_ns: u64) {
        // Lock ordering rule: never hold recv_times while locking stats
        // (an AB-BA deadlock was verified on a real device at 60 fps).
        if capture_ns != 0 {
            let mut m = self.recv_times.lock().unwrap();
            if m.len() > 4096 {
                m.clear();
            }
            m.insert(capture_ns, recv_local_ns);
        }
        let off = *self.clock_offset_ns.lock().unwrap();
        let mut st = self.stats.lock().unwrap();
        if capture_ns != 0 && encoded_ns > capture_ns {
            st.encode_ms.push((encoded_ns - capture_ns) as f32 / 1e6);
        }
        if let Some(off) = off {
            if encoded_ns != 0 {
                let ms = ((recv_local_ns as i64 + off) - encoded_ns) as f32 / 1e6;
                st.transport_ms.push(ms);
            }
        }
    }

    fn note_decoded(&self, frame: &DecodedFrame) {
        let recv = if frame.capture_ns != 0 {
            self.recv_times
                .lock()
                .unwrap()
                .get(&frame.capture_ns)
                .copied()
        } else {
            None
        };
        if let Some(recv_ns) = recv {
            self.stats
                .lock()
                .unwrap()
                .recv_to_decoded_ms
                .push((frame.decoded_local_ns.saturating_sub(recv_ns)) as f32 / 1e6);
        }
        // Signature refresh for input-lag detection (cheap: 48x96 samples).
        *self.last_signature.lock().unwrap() = Some(frame.signature());
    }

    fn note_pong(&self, client_ns: u64, server_ns: u64, recv_local_ns: u64) {
        let mid = ((client_ns as i64) + (recv_local_ns as i64)) / 2;
        let sample = server_ns as i64 - mid;
        let mut v = self.offset_samples.lock().unwrap();
        v.push(sample);
        if v.len() > 64 {
            v.drain(..32);
        }
        let mut sorted = v.clone();
        sorted.sort();
        *self.clock_offset_ns.lock().unwrap() = Some(sorted[sorted.len() / 2]);
    }

    /// Called by the UI when a decoded frame is presented.
    pub fn note_present(&self, frame: &DecodedFrame) {
        let now = local_now_ns();
        // Take recv_times BEFORE stats (see note_recv lock-order rule).
        let recv = self
            .recv_times
            .lock()
            .unwrap()
            .get(&frame.capture_ns)
            .copied();
        let off = *self.clock_offset_ns.lock().unwrap();
        {
            let mut st = self.stats.lock().unwrap();
            st.decoded_to_present_ms
                .push((now - frame.decoded_local_ns) as f32 / 1e6);
            if let (Some(recv_ns), Some(off)) = (recv, off) {
                let _ = recv_ns;
                if frame.capture_ns != 0 {
                    st.end_to_end_ms
                        .push(((now as i64 + off) - frame.capture_ns) as f32 / 1e6);
                }
            }
        }
        // Input lag: first presented frame whose picture actually changed
        // compared with what was on screen when the input was sent.
        {
            let mut q = self.pending_inputs.lock().unwrap();
            let mut lag_sample: Option<f32> = None;
            while let Some(front) = q.front() {
                let changed = match &front.base_signature {
                    Some(base) => ac_video::signature_diff(base, &frame.signature()) > 1.5,
                    None => false,
                };
                if changed {
                    let p = q.pop_front().unwrap();
                    lag_sample = Some((now - p.sent_local_ns) as f32 / 1e6);
                } else {
                    break;
                }
            }
            if let Some(ms) = lag_sample {
                self.stats.lock().unwrap().input_lag_ms.push(ms);
            }
        }
        self.frames_presented.fetch_add(1, Ordering::Relaxed);
    }

    /// Kill the adb-shell server child so it cannot outlive this process
    /// (it would keep the abstract sockets bound and hold inherited pipes).
    pub fn shutdown(&self) {
        if let Some(mut c) = self.server_child.lock().unwrap().take() {
            let _ = c.kill();
            // No wait(): if the child ignores termination we must not hang
            // shutdown (verified hang on a real device).
        }
    }

    pub fn stats_snapshot(&self) -> LatencyStats {
        self.stats.lock().unwrap().clone()
    }

    pub fn pref(opts: &Opts) -> DecoderPreference {
        if opts.decoder_ffmpeg {
            DecoderPreference::FfmpegCli
        } else {
            DecoderPreference::Auto
        }
    }
}

/// Install a decoder feeding this pipeline's slot directly (no forwarder).
fn install_decoder_real(p: &Arc<Pipeline>, cfg: &VideoConfig, opts: &Opts) -> Result<(), String> {
    let sink: Arc<dyn FrameSink> = Arc::new(PipeSink { pipe: p.clone() });
    let dec = Decoder::spawn(cfg, !opts.no_hw_decode, Pipeline::pref(opts), sink)?;
    p.hw_used.store(dec.hardware, Ordering::Relaxed);
    *p.backend_name.lock().unwrap() = dec.backend.clone();
    eprintln!("ac: decoder backend: {}", dec.backend);
    let mut g = p.decoder.lock().unwrap();
    *g = Some(dec);
    *p.dims.lock().unwrap() = (cfg.width as u32, cfg.height as u32);
    *p.config.lock().unwrap() = Some(cfg.clone());
    Ok(())
}

fn video_thread(
    p: Arc<Pipeline>,
    mut stream: TcpStream,
    opts: Opts,
    first_config: Option<Vec<u8>>,
) {
    if let Some(path) = &opts.record {
        if let Ok(rec) = Recorder::spawn(path.clone()) {
            *p.recorder.lock().unwrap() = Some(rec);
        }
    }
    // Config packet already read during connect retry (see connect_device).
    if let Some(payload) = first_config {
        if let Ok(cfg) = decode_video_config(&payload) {
            eprintln!(
                "ac: config codec={:?} {}x{} @{}fps {}bps",
                cfg.codec, cfg.width, cfg.height, cfg.fps, cfg.bitrate
            );
            if let Err(e) = install_decoder_real(&p, &cfg, &opts) {
                eprintln!("ac: decoder install failed: {e}");
            }
        }
    }
    loop {
        let rd = read_frame(&mut stream);
        match rd {
            Ok(Some((KIND_VIDEO_CONFIG, payload))) => match decode_video_config(&payload) {
                Ok(cfg) => {
                    eprintln!(
                        "ac: config codec={:?} {}x{} @{}fps {}bps",
                        cfg.codec, cfg.width, cfg.height, cfg.fps, cfg.bitrate
                    );
                    if let Err(e) = install_decoder_real(&p, &cfg, &opts) {
                        eprintln!("ac: decoder install failed: {e}");
                    }
                }
                Err(e) => eprintln!("ac: bad config packet: {e}"),
            },
            Ok(Some((KIND_VIDEO_FRAME, payload))) => match decode_video_frame(&payload) {
                Ok(frame) => {
                    let recv_ns = local_now_ns();
                    if !frame.config {
                        p.frames_received.fetch_add(1, Ordering::Relaxed);
                        p.note_recv(frame.capture_ns, frame.encoded_ns, recv_ns);
                    }
                    if let Some(rec) = p.recorder.lock().unwrap().as_ref() {
                        rec.send(frame.data.clone());
                    }
                    let mut g = p.decoder.lock().unwrap();
                    if let Some(dec) = g.as_mut() {
                        let pkt = Packet {
                            data: &frame.data,
                            capture_ns: frame.capture_ns,
                            encoded_ns: frame.encoded_ns,
                            keyframe: frame.keyframe,
                            config: frame.config,
                        };
                        if let Err(e) = dec.send(&pkt) {
                            eprintln!("ac: decoder send: {e}");
                        }
                    }
                }
                Err(e) => eprintln!("ac: bad video frame: {e}"),
            },
            Ok(Some((kind, _))) => eprintln!("ac: unexpected video kind {kind:#x}"),
            Ok(None) => break,
            Err(e) => {
                eprintln!("ac: video stream error: {e}");
                break;
            }
        }
    }
    p.disconnected.store(true, Ordering::Relaxed);
    eprintln!("ac: video disconnected");
}

fn control_threads(p: Arc<Pipeline>, mut stream: TcpStream, ui_tx: mpsc::Sender<ServerMsg>) {
    let (tx, rx) = mpsc::channel::<ControlMsg>();
    *p.control_tx.lock().unwrap() = Some(tx);
    let mut wstream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            let (kind, payload) = encode_control(&msg);
            if write_frame(&mut wstream, kind, &payload).is_err() {
                break;
            }
        }
    });
    // Reader + ping on this thread.
    let mut last_ping = std::time::Instant::now();
    loop {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        match read_frame(&mut stream) {
            Ok(Some((kind, payload))) => {
                if let Ok(msg) = decode_server_msg(kind, &payload) {
                    match &msg {
                        ServerMsg::Pong {
                            client_ns,
                            server_ns,
                        } => {
                            p.note_pong(*client_ns, *server_ns, local_now_ns());
                        }
                        _ => {
                            let _ = ui_tx.send(msg);
                        }
                    }
                }
                last_ping = check_ping(&p, last_ping);
            }
            Ok(None) => break,
            Err(e) => {
                if matches!(e, ProtocolError::Io(ref io) if io.kind() == std::io::ErrorKind::WouldBlock || io.kind() == std::io::ErrorKind::TimedOut)
                {
                    last_ping = check_ping(&p, last_ping);
                    continue;
                }
                eprintln!("ac: control stream error: {e}");
                break;
            }
        }
    }
    p.disconnected.store(true, Ordering::Relaxed);
    *p.control_tx.lock().unwrap() = None;
    eprintln!("ac: control disconnected");
}

fn check_ping(p: &Arc<Pipeline>, last: std::time::Instant) -> std::time::Instant {
    if last.elapsed() >= Duration::from_secs(2) {
        p.send_control(ControlMsg::Ping(local_now_ns()));
        std::time::Instant::now()
    } else {
        last
    }
}

/// Connect to a real device: deploy server, set forwards, spawn threads.
pub fn connect_device(
    opts: &Opts,
    p: &Arc<Pipeline>,
    ui_tx: mpsc::Sender<ServerMsg>,
) -> Result<String, String> {
    let adb = Adb::new().map_err(|e| e.to_string())?;
    let serial = resolve_serial(&adb, opts)?;
    let dex = crate::server::find_server_dex(opts.server_dex.as_deref())?;
    let child = crate::server::deploy_and_launch(&adb, &serial, &dex, opts)?;
    {
        let mut old = p.server_child.lock().unwrap();
        if let Some(mut c) = old.take() {
            let _ = c.kill();
        }
        *old = Some(child);
    }
    adb.forward(&serial, opts.port, "localabstract:acvideo")
        .map_err(|e| e.to_string())?;
    adb.forward(&serial, opts.port + 1, "localabstract:accontrol")
        .map_err(|e| e.to_string())?;

    // Connect both streams, retrying until the server actually answers
    // with its config packet. (The adb forward accepts the PC connection
    // instantly even while the on-device JVM is still starting; without
    // this retry the first attempt races the server startup, notably on
    // slower devices — verified failures on Android 16 hardware.)
    let mut last_err = String::new();
    let mut established: Option<(TcpStream, TcpStream, Vec<u8>)> = None;
    for attempt in 0..40 {
        let attempt_result: Result<(TcpStream, TcpStream, Vec<u8>), String> = (|| {
            let control = TcpStream::connect(format!("127.0.0.1:{}", opts.port + 1))
                .map_err(|e| e.to_string())?;
            let _ = control.set_nodelay(true);
            let mut video = TcpStream::connect(format!("127.0.0.1:{}", opts.port))
                .map_err(|e| e.to_string())?;
            let _ = video.set_nodelay(true);
            video
                .set_read_timeout(Some(Duration::from_millis(1500)))
                .map_err(|e| e.to_string())?;
            match read_frame(&mut video) {
                Ok(Some((KIND_VIDEO_CONFIG, payload))) => Ok((control, video, payload)),
                Ok(Some((kind, _))) => Err(format!("unexpected first video kind {kind:#x}")),
                Ok(None) => Err("video stream closed before config".into()),
                Err(e) => Err(format!("no config packet: {e}")),
            }
        })();
        match attempt_result {
            Ok(streams) => {
                established = Some(streams);
                break;
            }
            Err(e) => {
                last_err = e;
                if attempt + 1 < 40 {
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
        }
    }
    let (control, video, first_config) =
        established.ok_or_else(|| format!("connect streams failed: {last_err}"))?;
    let _ = video.set_read_timeout(None);

    let pipe_c = p.clone();
    std::thread::spawn(move || control_threads(pipe_c, control, ui_tx));

    let pipe_v = p.clone();
    p.disconnected.store(false, Ordering::Relaxed);
    let vopts = opts.clone();
    std::thread::spawn(move || video_thread(pipe_v, video, vopts, Some(first_config)));
    p.send_control(ControlMsg::Ping(local_now_ns()));
    Ok(serial)
}

pub fn resolve_serial(adb: &Adb, opts: &Opts) -> Result<String, String> {
    if let Some(h) = &opts.host {
        let target = if h.contains(':') {
            h.clone()
        } else {
            format!("{h}:5555")
        };
        let _ = adb.connect(&target);
        return Ok(target);
    }
    let dev = adb
        .pick_device(opts.serial.as_deref())
        .map_err(|e| e.to_string())?;
    if opts.wifi {
        adb.tcpip(&dev.serial, 5555).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(800));
        if let Ok(Some(ip)) = adb.device_ip(&dev.serial) {
            let target = format!("{ip}:5555");
            let _ = adb.connect(&target);
            eprintln!("ac: wifi device at {target}");
            return Ok(target);
        }
        eprintln!("ac: could not determine device IP; falling back to USB serial");
    }
    Ok(dev.serial)
}

/// Synthetic demo source -> decoder (no device / sockets). Chunks are split
/// into access units so in-process decoders receive whole pictures.
pub fn connect_demo(opts: &Opts, p: &Arc<Pipeline>) -> Result<(), String> {
    let cfg = VideoConfig {
        version: PROTOCOL_VERSION,
        codec: Codec::H264,
        width: opts.demo_width,
        height: opts.demo_height,
        fps: opts.fps,
        bitrate: opts.bitrate,
    };
    // Install the decoder on a helper thread: on Windows its creation
    // initialises COM (MTA) on the calling thread, and doing that on the
    // main thread makes winit's OleInitialize (STA) fail when the mirror
    // window is created right after.
    let p_install = p.clone();
    let opts_install = opts.clone();
    let cfg_install = cfg.clone();
    std::thread::scope(|scope| {
        let handle =
            scope.spawn(move || install_decoder_real(&p_install, &cfg_install, &opts_install));
        match handle.join() {
            Ok(r) => r,
            Err(_) => Err("decoder install thread panicked".to_string()),
        }
    })?;
    let (rx, _src) = ac_video::SyntheticSource::spawn_reader(
        opts.demo_width,
        opts.demo_height,
        opts.fps,
        opts.bitrate / 1000,
    )?;
    // Keep the source process alive for the pipeline lifetime.
    std::mem::forget(_src);
    let pipe = p.clone();
    std::thread::spawn(move || {
        let mut splitter = AnnexBSplitter::new(Codec::H264);
        while let Ok((data, pts)) = rx.recv() {
            for au in splitter.feed(&data) {
                pipe.frames_received.fetch_add(1, Ordering::Relaxed);
                let recv_ns = local_now_ns();
                // Demo: capture==encoded==arrival (same host clock domain).
                pipe.note_recv(pts, pts, recv_ns);
                let mut g = pipe.decoder.lock().unwrap();
                if let Some(dec) = g.as_mut() {
                    let pkt = Packet {
                        data: &au,
                        capture_ns: pts,
                        encoded_ns: pts,
                        keyframe: false,
                        config: false,
                    };
                    let _ = dec.send(&pkt);
                }
            }
        }
        pipe.disconnected.store(true, Ordering::Relaxed);
    });
    Ok(())
}
