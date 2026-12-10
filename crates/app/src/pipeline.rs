//! Networking + threading pipeline: sockets -> decoder -> latest-frame slot.

use crate::cli::Opts;
use ac_adb::Adb;
use ac_protocol::*;
use ac_video::{local_now_ns, DecodedFrame, Decoder, LatencyStats, LatestFrame, Recorder};
use std::collections::HashMap;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

pub struct Pipeline {
    pub slot: Arc<LatestFrame<DecodedFrame>>,
    pub control_tx: Mutex<Option<mpsc::Sender<ControlMsg>>>,
    pub dims: Mutex<(u32, u32)>,
    pub config: Mutex<Option<VideoConfig>>,
    pub stats: Arc<Mutex<LatencyStats>>,
    pub clock_offset_ns: Mutex<Option<i64>>,
    pub disconnected: AtomicBool,
    pub hw_used: AtomicBool,
    pub frames_received: AtomicU64,
    pub frames_presented: AtomicU64,
    pub decoder: Mutex<Option<Decoder>>,
    pub server_child: Mutex<Option<std::process::Child>>,
    pub recorder: Mutex<Option<Recorder>>,
    recv_times: Mutex<HashMap<i64, u64>>,
    offset_samples: Mutex<Vec<i64>>,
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
            frames_received: AtomicU64::new(0),
            frames_presented: AtomicU64::new(0),
            decoder: Mutex::new(None),
            server_child: Mutex::new(None),
            recorder: Mutex::new(None),
            recv_times: Mutex::new(HashMap::new()),
            offset_samples: Mutex::new(Vec::new()),
        })
    }

    pub fn send_control(&self, msg: ControlMsg) {
        if let Some(tx) = self.control_tx.lock().unwrap().as_ref() {
            let _ = tx.send(msg);
        }
    }

    fn note_recv(&self, pts_ns: i64, recv_local_ns: u64) {
        // Lock ordering rule: never hold recv_times while locking stats
        // (note_present takes them in the opposite order — AB-BA deadlock
        // verified on a real device at 60 fps).
        {
            let mut m = self.recv_times.lock().unwrap();
            if m.len() > 4096 {
                m.clear();
            }
            m.insert(pts_ns, recv_local_ns);
        }
        if let Some(off) = *self.clock_offset_ns.lock().unwrap() {
            let ms = ((recv_local_ns as i64 + off) - pts_ns) as f64 / 1e6;
            self.stats.lock().unwrap().capture_to_recv_ms.push(ms);
        }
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
        let recv = self.recv_times.lock().unwrap().get(&frame.pts_ns).copied();
        let off = *self.clock_offset_ns.lock().unwrap();
        let mut st = self.stats.lock().unwrap();
        st.decoded_to_present_ms
            .push((now - frame.decoded_local_ns) as f64 / 1e6);
        if let (Some(recv_ns), Some(off)) = (recv, off) {
            st.recv_to_decoded_ms
                .push((frame.decoded_local_ns - recv_ns) as f64 / 1e6);
            st.end_to_end_ms
                .push(((now as i64 + off) - frame.pts_ns) as f64 / 1e6);
        }
        self.frames_presented.fetch_add(1, Ordering::Relaxed);
    }

    /// Kill the adb-shell server child so it cannot outlive this process
    /// (it would keep the abstract sockets bound and hold inherited pipes).
    pub fn shutdown(&self) {
        if let Some(mut c) = self.server_child.lock().unwrap().take() {
            let _ = c.kill();
            // No wait(): if the child ignores termination we must not hang
            // shutdown (verified hang on a real device). Dropping the
            // handle reaps it eventually; adb shell death ends the server.
        }
    }

    pub fn stats_snapshot(&self) -> LatencyStats {
        self.stats.lock().unwrap().clone()
    }
}

/// Install a decoder and a forwarder thread (decoder slot -> pipeline slot).
fn install_decoder_real(p: &Arc<Pipeline>, cfg: &VideoConfig, try_hw: bool) -> Result<(), String> {
    let (dec, dec_slot) = Decoder::spawn(cfg, try_hw)?;
    p.hw_used.store(dec.hw_used, Ordering::Relaxed);
    {
        let mut g = p.decoder.lock().unwrap();
        *g = Some(dec);
    }
    *p.dims.lock().unwrap() = (cfg.width as u32, cfg.height as u32);
    *p.config.lock().unwrap() = Some(cfg.clone());
    let pipe = p.clone();
    std::thread::spawn(move || loop {
        if let Some(f) = dec_slot.take() {
            pipe.slot.put(f);
        } else {
            if pipe.disconnected.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    Ok(())
}

fn video_thread(p: Arc<Pipeline>, mut stream: TcpStream, try_hw: bool, record: Option<PathBuf>) {
    // Recorder lives for the whole connection; replaced on reconnect by caller.
    if let Some(path) = &record {
        if let Ok(rec) = Recorder::spawn(path.clone()) {
            *p.recorder.lock().unwrap() = Some(rec);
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
                    if let Err(e) = install_decoder_real(&p, &cfg, try_hw) {
                        eprintln!("ac: decoder install failed: {e}");
                    }
                }
                Err(e) => eprintln!("ac: bad config packet: {e}"),
            },
            Ok(Some((KIND_VIDEO_FRAME, payload))) => match decode_video_frame(&payload) {
                Ok(frame) => {
                    let recv_ns = local_now_ns();
                    p.frames_received.fetch_add(1, Ordering::Relaxed);
                    p.note_recv(frame.pts_ns, recv_ns);
                    if let Some(rec) = p.recorder.lock().unwrap().as_ref() {
                        rec.send(frame.data.clone());
                    }
                    let g = p.decoder.lock().unwrap();
                    if let Some(dec) = g.as_ref() {
                        if let Err(e) = dec.send(frame.data.clone(), frame.pts_ns) {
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
        // Non-blocking-ish polling via short read timeout.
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

fn tcp_connect_retry(addr: &str, tries: u32) -> Result<TcpStream, String> {
    let mut last = String::new();
    for i in 0..tries {
        match TcpStream::connect(addr) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => {
                last = e.to_string();
                if i + 1 < tries {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    Err(format!("connect {addr}: {last}"))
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

    let control = tcp_connect_retry(&format!("127.0.0.1:{}", opts.port + 1), 40)?;
    let pipe_c = p.clone();
    std::thread::spawn(move || control_threads(pipe_c, control, ui_tx));

    let video = tcp_connect_retry(&format!("127.0.0.1:{}", opts.port), 40)?;
    let pipe_v = p.clone();
    let try_hw = !opts.no_hw_decode;
    let record = opts.record.clone();
    p.disconnected.store(false, Ordering::Relaxed);
    std::thread::spawn(move || video_thread(pipe_v, video, try_hw, record));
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

/// Synthetic demo source -> decoder (no device / sockets).
pub fn connect_demo(opts: &Opts, p: &Arc<Pipeline>) -> Result<(), String> {
    let cfg = VideoConfig {
        version: PROTOCOL_VERSION,
        codec: Codec::H264,
        width: opts.demo_width,
        height: opts.demo_height,
        fps: opts.fps,
        bitrate: opts.bitrate,
    };
    install_decoder_real(p, &cfg, !opts.no_hw_decode)?;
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
        while let Ok((data, pts)) = rx.recv() {
            pipe.frames_received.fetch_add(1, Ordering::Relaxed);
            let recv_ns = local_now_ns();
            pipe.note_recv(pts, recv_ns);
            let g = pipe.decoder.lock().unwrap();
            if let Some(dec) = g.as_ref() {
                let _ = dec.send(data, pts);
            }
        }
        pipe.disconnected.store(true, Ordering::Relaxed);
    });
    Ok(())
}
