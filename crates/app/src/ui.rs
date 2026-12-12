//! Window, rendering loop and input translation (winit ApplicationHandler).

use crate::cli::Opts;
use crate::gpu::Gpu;
use crate::pipeline::Pipeline;
use ac_input::{android_keycode_for_char, android_keycode_for_name, window_to_device};
use ac_protocol::{android_key, ControlMsg, ServerMsg, TouchAction};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState};
use winit::window::{Fullscreen, Window, WindowAttributes, WindowId};

pub struct App {
    pipeline: Arc<Pipeline>,
    gpu: Option<Gpu>,
    window: Option<Arc<Window>>,
    server_rx: std::sync::mpsc::Receiver<ServerMsg>,
    left_pressed: bool,
    cursor: (f64, f64),
    win_size: (f64, f64),
    modifiers: ModifiersState,
    serial: Option<String>,
    fullscreen: bool,
    last_stats: Instant,
    hotkeys: ac_config::HotkeyConfig,
    last_frame_dims: (u32, u32),
    sharpen: f32,
    stats_in_title: bool,
    last_title: Instant,
    color_path: std::path::PathBuf,
    color: ac_config::ColorSettings,
    color_mtime: Option<std::time::SystemTime>,
    last_color_poll: Instant,
}

pub fn run(opts: &Opts) -> Result<(), String> {
    let pipeline = Pipeline::new();
    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<ServerMsg>();
    let mut serial: Option<String> = None;
    if opts.demo {
        crate::pipeline::connect_demo(opts, &pipeline)?;
    } else {
        match crate::pipeline::connect_device(opts, &pipeline, ui_tx.clone()) {
            Ok(s) => {
                eprintln!("ac: connected to {s}");
                serial = Some(s);
            }
            Err(e) => {
                if !opts.reconnect {
                    return Err(format!("connect failed: {e}"));
                }
                eprintln!("ac: initial connect failed ({e}); will retry in background");
            }
        }
        if opts.reconnect {
            spawn_reconnect(opts.clone(), pipeline.clone(), ui_tx);
        }
    }

    let hotkeys = ac_config::HotkeyConfig::load(&ac_config::config_path());
    for w in &hotkeys.warnings {
        eprintln!("ac: hotkeys: {w}");
    }
    // Live colour settings: file (written by ac-gui sliders) wins when it
    // exists; otherwise the CLI values for this session.
    let color_path = opts
        .color_file
        .clone()
        .unwrap_or_else(ac_config::color_config_path);
    let color = if color_path.exists() {
        ac_config::ColorSettings::load(&color_path)
    } else {
        ac_config::ColorSettings {
            brightness: opts.brightness,
            contrast: opts.contrast,
            saturation: opts.saturation,
            gamma: opts.gamma,
            sharpen: opts.sharpen,
        }
        .clamped()
    };
    let color_mtime = std::fs::metadata(&color_path)
        .and_then(|m| m.modified())
        .ok();
    let event_loop = EventLoop::new().map_err(|e| e.to_string())?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App {
        pipeline,
        gpu: None,
        window: None,
        server_rx: ui_rx,
        left_pressed: false,
        cursor: (0.0, 0.0),
        win_size: (400.0, 800.0),
        modifiers: ModifiersState::empty(),
        serial,
        fullscreen: false,
        last_stats: Instant::now(),
        hotkeys,
        last_frame_dims: (0, 0),
        sharpen: color.sharpen,
        stats_in_title: opts.stats,
        last_title: Instant::now(),
        color_path,
        color,
        color_mtime,
        last_color_poll: Instant::now(),
    };
    let result = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    app.pipeline.shutdown();
    result
}

fn spawn_reconnect(opts: Opts, pipeline: Arc<Pipeline>, ui_tx: std::sync::mpsc::Sender<ServerMsg>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        if pipeline.disconnected.swap(false, Ordering::Relaxed) {
            eprintln!("ac: reconnecting...");
            match crate::pipeline::connect_device(&opts, &pipeline, ui_tx.clone()) {
                Ok(s) => eprintln!("ac: reconnected to {s}"),
                Err(e) => eprintln!("ac: reconnect failed: {e}"),
            }
        }
    });
}

impl App {
    fn frame_pos(&self, x: f64, y: f64) -> (u32, u32, u32, u32) {
        let (fw, fh) = *self.pipeline.dims.lock().unwrap();
        let (fw, fh) = if fw == 0 { (1080, 2400) } else { (fw, fh) };
        let (dx, dy) = window_to_device(x, y, self.win_size.0, self.win_size.1, fw, fh);
        (dx, dy, fw, fh)
    }

    fn touch(&self, action: TouchAction, pos: (f64, f64), pressure: u16) {
        let (x, y, fw, fh) = self.frame_pos(pos.0, pos.1);
        self.pipeline
            .send_control(ac_input::touch(action, x, y, fw, fh, pressure));
    }

    fn handle_keyboard(&mut self, event: &winit::event::KeyEvent, target: &ActiveEventLoop) {
        let ctrl = self.modifiers.contains(ModifiersState::CONTROL)
            || self.modifiers.contains(ModifiersState::SUPER);
        let alt = self.modifiers.contains(ModifiersState::ALT);
        let pressed = event.state == ElementState::Pressed;

        // Configurable hotkeys (ac-hotkeys.conf, editable from the ac-gui panel)
        let mask = ac_config::mods_mask(
            self.modifiers.contains(ModifiersState::SHIFT),
            self.modifiers.contains(ModifiersState::CONTROL),
            self.modifiers.contains(ModifiersState::ALT),
            self.modifiers.contains(ModifiersState::SUPER),
        );
        let key_name = match &event.logical_key {
            Key::Character(s) => s
                .chars()
                .next()
                .map(|c| c.to_lowercase().to_string())
                .unwrap_or_default(),
            Key::Named(n) => format!("{n:?}").to_lowercase(),
            _ => String::new(),
        };
        if pressed && !key_name.is_empty() {
            if let Some(action) = self.hotkeys.action_for(mask, &key_name) {
                match action.as_str() {
                    "home" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::HOME)),
                    "back" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::BACK)),
                    "recents" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::APP_SWITCH)),
                    "notifications" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::NOTIFICATION)),
                    "power" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::POWER)),
                    "volume_up" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::VOLUME_UP)),
                    "volume_down" => self
                        .pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::VOLUME_DOWN)),
                    "paste" => {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            if let Ok(text) = cb.get_text() {
                                if !text.is_empty() {
                                    self.pipeline.send_control(ControlMsg::ClipboardSet(text));
                                }
                            }
                        }
                    }
                    "fullscreen" => {
                        if let Some(w) = &self.window {
                            self.fullscreen = !self.fullscreen;
                            w.set_fullscreen(if self.fullscreen {
                                Some(Fullscreen::Borderless(None))
                            } else {
                                None
                            });
                        }
                    }
                    "quit" => target.exit(),
                    _ => {}
                }
                return;
            }
        }

        // Character keys with modifiers (not bound above): forward as keys
        if let Key::Character(s) = &event.logical_key {
            let c = s.chars().next().unwrap_or('\0');
            if ctrl || alt || self.modifiers.contains(ModifiersState::SUPER) {
                if let Some(code) = android_keycode_for_char(c) {
                    self.pipeline.send_control(ControlMsg::Key {
                        android_keycode: code,
                        down: pressed,
                        meta_state: meta_bits(&self.modifiers),
                    });
                    return;
                }
            }
        }

        // Named special keys
        if let Key::Named(n) = &event.logical_key {
            let name = format!("{n:?}").to_lowercase();
            // Plain text (incl. space) goes via Text below; only forward keys.
            if event.text.is_none() {
                if let Some(code) = android_keycode_for_name(&name) {
                    self.pipeline.send_control(ControlMsg::Key {
                        android_keycode: code,
                        down: pressed,
                        meta_state: meta_bits(&self.modifiers),
                    });
                    return;
                }
            }
        }
        // Plain typed text (incl. Unicode) via IME/text events.
        if pressed {
            if let Some(text) = &event.text {
                if !text.is_empty() && !ctrl && !alt {
                    self.pipeline
                        .send_control(ControlMsg::Text(text.to_string()));
                }
            }
        }
    }

    fn handle_drop(&self, path: std::path::PathBuf) {
        let serial = match &self.serial {
            Some(s) => s.clone(),
            None => {
                eprintln!("ac: drop ignored (no device serial)");
                return;
            }
        };
        std::thread::spawn(move || {
            let adb = match ac_adb::Adb::new() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("ac: drop: {e}");
                    return;
                }
            };
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            let remote = format!("/sdcard/Download/{name}");
            eprintln!("ac: pushing {} -> {remote}", path.display());
            if let Err(e) = adb.push(&serial, &path.to_string_lossy(), &remote) {
                eprintln!("ac: push failed: {e}");
                return;
            }
            if path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("apk"))
                .unwrap_or(false)
            {
                eprintln!("ac: installing APK...");
                match adb.install(&serial, &path.to_string_lossy()) {
                    Ok(_) => eprintln!("ac: APK installed"),
                    Err(e) => eprintln!("ac: APK install failed: {e}"),
                }
            }
        });
    }
}

fn meta_bits(m: &ModifiersState) -> u32 {
    // Android KeyEvent META_* bits (subset)
    let mut v = 0u32;
    if m.contains(ModifiersState::SHIFT) {
        v |= 0x01;
    }
    if m.contains(ModifiersState::CONTROL) {
        v |= 0x1000;
    }
    if m.contains(ModifiersState::ALT) {
        v |= 0x02;
    }
    if m.contains(ModifiersState::SUPER) {
        v |= 0x10000;
    }
    v
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("Android Control")
            .with_inner_size(winit::dpi::Size::Logical(winit::dpi::LogicalSize::new(
                400.0, 800.0,
            )));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("ac: create_window failed: {e}");
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        self.win_size = (size.width as f64, size.height as f64);
        match Gpu::new(window.clone()) {
            Ok(mut g) => {
                g.set_sharpen(self.sharpen);
                g.set_color(
                    self.color.brightness,
                    self.color.contrast,
                    self.color.saturation,
                    self.color.gamma,
                );
                self.gpu = Some(g);
            }
            Err(e) => {
                eprintln!("ac: GPU init failed: {e}");
                event_loop.exit();
                return;
            }
        }
        self.window = Some(window);
    }

    fn window_event(&mut self, target: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => target.exit(),
            WindowEvent::Resized(size) => {
                self.win_size = (size.width as f64, size.height as f64);
                if let Some(g) = &mut self.gpu {
                    g.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let frame = self.pipeline.slot.take();
                // On a new frame aspect (connect / rotation), resize the
                // window to match it (within reason) so bars are minimal;
                // the shader letterbox handles any remaining mismatch.
                if let Some(f) = &frame {
                    if (f.width, f.height) != self.last_frame_dims && f.width > 0 && f.height > 0 {
                        self.last_frame_dims = (f.width, f.height);
                        if let Some(w) = &self.window {
                            let cur = w.inner_size();
                            let fa = f.width as f64 / f.height as f64;
                            let (nw, nh) = if f.height >= f.width {
                                (cur.height as f64 * fa, cur.height as f64)
                            } else {
                                (cur.width as f64, cur.width as f64 / fa)
                            };
                            if (nw as i64 - cur.width as i64).abs() > 4
                                || (nh as i64 - cur.height as i64).abs() > 4
                            {
                                let _ = w.request_inner_size(winit::dpi::PhysicalSize::new(
                                    nw.round().max(1.0) as u32,
                                    nh.round().max(1.0) as u32,
                                ));
                            }
                        }
                    }
                }
                if let Some(gpu) = &mut self.gpu {
                    match &frame {
                        Some(f) => {
                            let _ = gpu.draw(Some(f));
                            self.pipeline.note_present(f);
                        }
                        None => {
                            let _ = gpu.draw(None);
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x, position.y);
                if self.left_pressed {
                    self.touch(TouchAction::Move, self.cursor, 600);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match button {
                MouseButton::Left => {
                    if state == ElementState::Pressed {
                        self.left_pressed = true;
                        self.touch(TouchAction::Down, self.cursor, 800);
                        // NOTE: no forced keyframe on click — a keyframe at
                        // high quality sizes spikes encode+transport latency
                        // exactly when the user is interacting.
                    } else {
                        self.left_pressed = false;
                        self.touch(TouchAction::Up, self.cursor, 0);
                    }
                }
                MouseButton::Right => {
                    if state == ElementState::Pressed {
                        self.pipeline
                            .send_control(ControlMsg::AndroidKey(android_key::BACK));
                    }
                }
                MouseButton::Middle if state == ElementState::Pressed => {
                    self.pipeline
                        .send_control(ControlMsg::AndroidKey(android_key::HOME));
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ((x * 1000.0) as i32, (y * 1000.0) as i32),
                    MouseScrollDelta::PixelDelta(p) => {
                        ((p.x * 1000.0 / 120.0) as i32, (p.y * 1000.0 / 120.0) as i32)
                    }
                };
                let (x, y, fw, fh) = self.frame_pos(self.cursor.0, self.cursor.1);
                self.pipeline.send_control(ControlMsg::Scroll {
                    x,
                    y,
                    display_w: fw,
                    display_h: fh,
                    delta_x_milli: dx,
                    delta_y_milli: dy,
                });
            }
            WindowEvent::KeyboardInput { event, .. } => self.handle_keyboard(&event, target),
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
            }
            WindowEvent::DroppedFile(path) => self.handle_drop(path),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _target: &ActiveEventLoop) {
        // Device -> PC clipboard & info
        while let Ok(msg) = self.server_rx.try_recv() {
            match msg {
                ServerMsg::Clipboard(text) => {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(text);
                    }
                }
                ServerMsg::DeviceInfo {
                    model,
                    api,
                    width,
                    height,
                } => {
                    eprintln!("ac: device {model} (API {api}) {width}x{height}");
                }
                ServerMsg::Pong { .. } => {}
            }
        }
        if let Some(w) = &self.window {
            if self.pipeline.slot.has() {
                w.request_redraw();
            }
        }
        // Live colour updates written by ac-gui (polled by mtime).
        if self.last_color_poll.elapsed() >= Duration::from_millis(200) {
            self.last_color_poll = Instant::now();
            if let Ok(m) = std::fs::metadata(&self.color_path) {
                if let Ok(mtime) = m.modified() {
                    if self.color_mtime != Some(mtime) {
                        self.color_mtime = Some(mtime);
                        let c = ac_config::ColorSettings::load(&self.color_path);
                        self.color = c;
                        self.sharpen = c.sharpen;
                        if let Some(g) = &mut self.gpu {
                            g.set_sharpen(c.sharpen);
                            g.set_color(c.brightness, c.contrast, c.saturation, c.gamma);
                        }
                    }
                }
            }
        }
        if self.stats_in_title
            && self.last_title.elapsed() >= Duration::from_millis(500)
            && self.pipeline.frames_presented.load(Ordering::Relaxed) > 0
        {
            self.last_title = Instant::now();
            let st = self.pipeline.stats_snapshot();
            if let Some(w) = &self.window {
                w.set_title(&format!(
                    "Android Control — captura→pantalla p50 {:.0}ms · toque→imagen p50 {:.0}ms · {}",
                    st.end_to_end_ms.p50(),
                    st.input_lag_ms.p50(),
                    self.pipeline.backend_name.lock().unwrap()
                ));
            }
        }
        if self.last_stats.elapsed() >= Duration::from_secs(15)
            && self.pipeline.frames_presented.load(Ordering::Relaxed) > 0
        {
            self.last_stats = Instant::now();
            eprintln!(
                "ac stats: {}",
                self.pipeline.stats_snapshot().report().replace('\n', " | ")
            );
        }
    }
}
