//! ffmpeg-subprocess decoder (fallback path, and the only one on
//! non-Windows platforms). Frames are delivered as NV12 through a pipe,
//! converted from the decoder's native format by ffmpeg's filter graph.

use crate::{find_ffmpeg, probe_hwaccel, FrameSink, Packet, PacketDecoder, PixelFormat};
use ac_protocol::VideoConfig;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

pub struct FfmpegDecoder {
    input_tx: Option<mpsc::SyncSender<(Vec<u8>, i64)>>,
    child: Arc<Mutex<Option<Child>>>,
    stop: Arc<AtomicBool>,
}

impl FfmpegDecoder {
    pub fn new(
        cfg: &VideoConfig,
        try_hw: bool,
        sink: Arc<dyn FrameSink>,
    ) -> Result<(Self, String, bool), String> {
        let hw = if try_hw {
            probe_hwaccel(cfg.codec)
        } else {
            None
        };
        let mut cmd = Command::new(find_ffmpeg());
        crate::no_console_window(&mut cmd);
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
        if hw.is_some() {
            // Frame-based multithreading delays every decoded frame by
            // (threads - 1) frames; a hardware decoder doesn't need it.
            // The software fallback keeps ffmpeg's default threading,
            // because a single thread cannot sustain large resolutions.
            cmd.args(["-threads", "1"]);
        }
        if let Some((h, _)) = hw {
            cmd.args(["-hwaccel", h]);
        }
        // The filter must match the backend (probed): GPU surfaces either
        // convert directly (dxva2/videotoolbox) or need hwdownload first
        // (vaapi). A mismatched graph silently emits nothing.
        let vf = hw.map(|(_, vf)| vf).unwrap_or("format=nv12");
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

        let pts_queue: Arc<Mutex<VecDeque<i64>>> = Arc::new(Mutex::new(VecDeque::new()));
        let pts_w = pts_queue.clone();
        let stop_w = stop.clone();
        std::thread::spawn(move || {
            while let Ok((data, capture_ns)) = rx.recv() {
                // 0 = no picture (codec config): produces no frame.
                if capture_ns != 0 {
                    pts_w.lock().unwrap().push_back(capture_ns);
                }
                if stdin.write_all(&data).is_err() || stop_w.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
        let stop_r = stop.clone();
        let (fw, fh) = (cfg.width as u32, cfg.height as u32);
        let frame_size = PixelFormat::Nv12.frame_size(fw, fh);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; frame_size];
            while !stop_r.load(Ordering::Relaxed) {
                if stdout.read_exact(&mut buf).is_err() {
                    break;
                }
                // The decoder emits frames in packet order, so the oldest
                // queued capture time belongs to this frame.
                let capture_ns = pts_queue.lock().unwrap().pop_front().unwrap_or(0);
                sink.on_frame(crate::DecodedFrame {
                    data: std::mem::replace(&mut buf, vec![0u8; frame_size]),
                    width: fw,
                    height: fh,
                    format: PixelFormat::Nv12,
                    capture_ns,
                    decoded_local_ns: crate::local_now_ns(),
                });
            }
        });
        let child = Arc::new(Mutex::new(Some(child)));
        let name = match hw {
            Some((h, _)) => format!("ffmpeg {h} (hardware)"),
            None => "ffmpeg (software)".to_string(),
        };
        Ok((
            Self {
                input_tx: Some(tx),
                child,
                stop,
            },
            name,
            hw.is_some(),
        ))
    }
}

impl PacketDecoder for FfmpegDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<(), String> {
        self.input_tx
            .as_ref()
            .ok_or("decoder closed")?
            .send((
                packet.data.to_vec(),
                if packet.config { 0 } else { packet.capture_ns },
            ))
            .map_err(|e| e.to_string())
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        drop(self.input_tx.take());
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
