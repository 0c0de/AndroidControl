//! Headless benchmark: run the real pipeline (device or synthetic source)
//! without a window, then print stage latencies and counters.

use crate::cli::Opts;
use ac_protocol::ServerMsg;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub fn run(opts: &Opts) -> ExitCode {
    let pipeline = crate::pipeline::Pipeline::new();
    let (ui_tx, _ui_rx) = std::sync::mpsc::channel::<ServerMsg>();
    let started = Instant::now();
    if opts.demo {
        if let Err(e) = crate::pipeline::connect_demo(opts, &pipeline) {
            eprintln!("ac-bench: demo connect failed: {e}");
            return ExitCode::FAILURE;
        }
    } else {
        match crate::pipeline::connect_device(opts, &pipeline, ui_tx) {
            Ok(s) => eprintln!("ac-bench: connected to {s}"),
            Err(e) => {
                eprintln!("ac-bench: connect failed: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    // Keep the screen changing so the encoder emits frames: swipe through
    // our own control channel every 800 ms (also exercises input injection).
    // Encoders that honour repeat-previous-frame-after don't need this, but
    // the emulator's software encoder ignores that hint on static screens.
    if !opts.demo {
        let p = pipeline.clone();
        std::thread::spawn(move || {
            let mut down = true;
            loop {
                std::thread::sleep(Duration::from_millis(800));
                let (fw, fh) = *p.dims.lock().unwrap();
                if fw == 0 {
                    continue;
                }
                let (cx, cy) = (fw / 2, fh / 2);
                let (y1, y2) = if down {
                    (cy, cy + fh / 6)
                } else {
                    (cy, cy - fh / 6)
                };
                down = !down;
                use ac_protocol::TouchAction;
                p.send_control(ac_input::touch(TouchAction::Down, cx, y1, fw, fh, 800));
                for i in 1..=4 {
                    let y = (y1 as i64 + (y2 as i64 - y1 as i64) * i as i64 / 4) as u32;
                    p.send_control(ac_input::touch(TouchAction::Move, cx, y, fw, fh, 600));
                    std::thread::sleep(Duration::from_millis(30));
                }
                p.send_control(ac_input::touch(TouchAction::Up, cx, y2, fw, fh, 0));
            }
        });
    }
    let total = Duration::from_secs(opts.bench_seconds.max(1));
    while started.elapsed() < total {
        if let Some(frame) = pipeline.slot.take() {
            pipeline.note_present(&frame);
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    pipeline.shutdown();
    let secs = started.elapsed().as_secs_f64();
    let presented = pipeline.frames_presented.load(Ordering::Relaxed);
    let received = pipeline.frames_received.load(Ordering::Relaxed);
    let dropped = pipeline.slot.dropped_decoded.load(Ordering::Relaxed);
    eprintln!("=== ac bench ({secs:.1}s, demo={}) ===", opts.demo);
    println!("hw_decode={}", pipeline.hw_used.load(Ordering::Relaxed));
    println!("frames_received={received}");
    println!("frames_presented={presented}");
    println!("frames_dropped_decoded={dropped}");
    println!("presented_fps={:.2}", presented as f64 / secs);
    println!("config={:?}", pipeline.config.lock().unwrap());
    println!("{}", pipeline.stats_snapshot().report());
    if presented == 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
