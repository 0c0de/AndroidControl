//! Control panel (egui): devices, video/latency options, quality presets,
//! hotkey editor with key capture, connect/disconnect and live log.
//! It launches the mirror/bench modes of this same binary as a child.

use crate::cli::Opts;
use ac_adb::{Adb, Device};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const CODECS: [&str; 3] = ["h264", "h265", "av1"];

pub fn run(opts: &Opts) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 760.0])
            .with_title("ac — panel de control"),
        ..Default::default()
    };
    let initial = opts.clone();
    eframe::run_native(
        "ac panel",
        options,
        Box::new(move |_cc| Ok(Box::new(GuiApp::new(&initial)))),
    )
    .map_err(|e| e.to_string())
}

struct GuiApp {
    devices: Vec<Device>,
    dev_rx: Option<mpsc::Receiver<Vec<Device>>>,
    selected: Option<String>,
    codec_idx: usize,
    fps: u16,
    bitrate_mbps: u32,
    max_size: u16,
    original_size: bool,
    port: u16,
    hw_decode: bool,
    reconnect: bool,
    wifi: bool,
    demo: bool,
    record_enabled: bool,
    record_path: String,
    hotkey_texts: Vec<(String, String, String)>, // id, label, binding text
    capturing: Option<String>,
    status: String,
    child: Option<Child>,
    log: Vec<String>,
    log_rx: mpsc::Receiver<String>,
}

impl GuiApp {
    fn new(opts: &Opts) -> Self {
        let cfg = crate::config::HotkeyConfig::load(&crate::config::config_path());
        let hotkey_texts = crate::config::ACTIONS
            .iter()
            .map(|(id, label, _)| {
                let text = cfg.bindings.get(*id).cloned().unwrap_or_else(|| {
                    crate::config::ACTIONS
                        .iter()
                        .find(|a| a.0 == *id)
                        .unwrap()
                        .2
                        .to_string()
                });
                (id.to_string(), label.to_string(), text)
            })
            .collect();
        let (log_tx, log_rx) = mpsc::channel::<String>();
        let _ = log_tx.send("ac: panel listo. Pulsa «Actualizar» para listar dispositivos.".into());
        let mut app = Self {
            devices: Vec::new(),
            dev_rx: None,
            selected: opts.serial.clone(),
            codec_idx: match opts.codec {
                ac_protocol::Codec::H264 => 0,
                ac_protocol::Codec::H265 => 1,
                ac_protocol::Codec::Av1 => 2,
            },
            fps: opts.fps,
            bitrate_mbps: (opts.bitrate / 1_000_000).max(1),
            max_size: opts.max_size,
            original_size: opts.max_size == 0,
            port: opts.port,
            hw_decode: !opts.no_hw_decode,
            reconnect: opts.reconnect,
            wifi: opts.wifi,
            demo: opts.demo,
            record_enabled: opts.record.is_some(),
            record_path: opts
                .record
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "captura.h264".into()),
            hotkey_texts,
            capturing: None,
            status: String::new(),
            child: None,
            log: Vec::new(),
            log_rx,
        };
        app.refresh_devices();
        app
    }

    fn push_log(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > 600 {
            self.log.drain(..200);
        }
    }

    fn refresh_devices(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.dev_rx = Some(rx);
        std::thread::spawn(move || {
            let devs = match Adb::new() {
                Ok(adb) => adb.devices().unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            let _ = tx.send(devs);
        });
    }

    fn build_args(&self, bench_seconds: u64) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        if self.demo {
            a.push("--demo".into());
        } else if let Some(s) = &self.selected {
            a.push(format!("--serial={s}"));
        }
        if self.wifi && !self.demo {
            a.push("--wifi".into());
        }
        let max_size = if self.original_size { 0 } else { self.max_size };
        a.push(format!("--max-size={max_size}"));
        a.push(format!("--fps={}", self.fps));
        a.push(format!("--bitrate={}", self.bitrate_mbps * 1_000_000));
        a.push(format!("--video-codec={}", CODECS[self.codec_idx]));
        a.push(format!("--port={}", self.port));
        if !self.hw_decode {
            a.push("--no-hw-decode".into());
        }
        if !self.reconnect {
            a.push("--no-reconnect".into());
        }
        if self.record_enabled && !self.record_path.trim().is_empty() && bench_seconds == 0 {
            a.push(format!("--record={}", self.record_path.trim()));
        }
        if bench_seconds > 0 {
            a.push(format!("--bench={bench_seconds}"));
        }
        a
    }

    fn spawn_child(&mut self, bench_seconds: u64) {
        if self.child.is_some() {
            self.status = "Ya hay una sesión activa (desconecta primero).".into();
            return;
        }
        if !self.demo && self.selected.is_none() {
            self.status = "Selecciona un dispositivo o activa el modo demo.".into();
            return;
        }
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                self.status = format!("No se puede localizar el ejecutable: {e}");
                return;
            }
        };
        let args = self.build_args(bench_seconds);
        self.push_log(format!("$ ac {}", args.join(" ")));
        match Command::new(&exe)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                let (tx, rx) = mpsc::channel::<String>();
                self.log_rx = rx;
                fn pump<R: std::io::Read + Send + 'static>(r: R, tx: mpsc::Sender<String>) {
                    std::thread::spawn(move || {
                        let reader = BufReader::new(r);
                        for line in reader.lines() {
                            match line {
                                Ok(l) => {
                                    if tx.send(l).is_err() {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    });
                }
                if let Some(out) = child.stdout.take() {
                    pump(out, tx.clone());
                }
                if let Some(err) = child.stderr.take() {
                    pump(err, tx);
                }
                self.child = Some(child);
                self.status = if bench_seconds > 0 {
                    format!("Benchmark de {bench_seconds} s en curso…")
                } else {
                    "Sesión en curso…".into()
                };
            }
            Err(e) => {
                self.status = format!("Error al lanzar: {e}");
            }
        }
    }

    fn stop_child(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
            self.push_log("ac: sesión detenida por el usuario".into());
        }
        self.status = "Detenido.".into();
    }

    fn preset(&mut self, name: &str) {
        match name {
            "latency" => {
                self.codec_idx = 0;
                self.fps = 60;
                self.bitrate_mbps = 4;
                self.max_size = 1080;
                self.original_size = false;
                self.hw_decode = true;
            }
            "balanced" => {
                self.codec_idx = 0;
                self.fps = 60;
                self.bitrate_mbps = 8;
                self.max_size = 1920;
                self.original_size = false;
                self.hw_decode = true;
            }
            "quality" => {
                self.codec_idx = 1;
                self.fps = 60;
                self.bitrate_mbps = 16;
                self.original_size = true;
                self.hw_decode = true;
            }
            "smooth120" => {
                self.codec_idx = 0;
                self.fps = 120;
                self.bitrate_mbps = 12;
                self.max_size = 1280;
                self.original_size = false;
                self.hw_decode = true;
            }
            _ => {}
        }
        self.status = format!("Preset aplicado: {name}");
    }

    fn save_hotkeys(&mut self) {
        let mut cfg = crate::config::HotkeyConfig::defaults();
        cfg.bindings.clear();
        for (id, _, text) in &self.hotkey_texts {
            match crate::config::parse_binding(text) {
                Ok(_) => {
                    cfg.bindings.insert(id.clone(), text.trim().to_string());
                }
                Err(e) => {
                    self.status = format!("Hotkey inválida para {id}: {e}");
                    return;
                }
            }
        }
        match cfg.save(&crate::config::config_path()) {
            Ok(()) => {
                self.status = format!(
                    "Hotkeys guardadas en {} (se aplican al lanzar una sesión nueva).",
                    crate::config::config_path().display()
                )
            }
            Err(e) => self.status = format!("No se pudo guardar: {e}"),
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.dev_rx {
            if let Ok(devs) = rx.try_recv() {
                if self.selected.is_none() {
                    self.selected = devs
                        .iter()
                        .find(|d| d.state == "device")
                        .map(|d| d.serial.clone());
                }
                self.devices = devs;
                self.dev_rx = None;
            }
        }
        while let Ok(line) = self.log_rx.try_recv() {
            self.push_log(line);
        }
        if let Some(c) = &mut self.child {
            match c.try_wait() {
                Ok(Some(status)) => {
                    let _ = self.child.take();
                    self.push_log(format!("ac: el proceso terminó ({status})"));
                    self.status = "Sesión terminada.".into();
                }
                Ok(None) => {}
                Err(_) => {
                    let _ = self.child.take();
                }
            }
        }
    }

    fn ui_body(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("ac — panel de control");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.child.is_some() {
                    ui.colored_label(egui::Color32::GREEN, "● EN SESIÓN");
                } else {
                    ui.colored_label(egui::Color32::GRAY, "○ detenido");
                }
            });
        });
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        ui.separator();

        ui.heading("Dispositivo");
        ui.horizontal(|ui| {
            if ui.button("Actualizar").clicked() {
                self.refresh_devices();
            }
            let label = self
                .selected
                .clone()
                .unwrap_or_else(|| "— ninguno —".into());
            egui::ComboBox::from_label("Dispositivo")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for d in &self.devices {
                        let text = format!(
                            "{} · {} · {}",
                            d.serial,
                            d.model.clone().unwrap_or_default(),
                            d.state
                        );
                        ui.selectable_value(&mut self.selected, Some(d.serial.clone()), text);
                    }
                });
            if self.devices.is_empty() {
                ui.label(
                    "(sin dispositivos: conecta un móvil con depuración USB o inicia un emulador)",
                );
            }
        });

        ui.separator();
        ui.heading("Calidad / latencia (presets)");
        ui.horizontal(|ui| {
            if ui.button("⚡ Latencia mínima").clicked() {
                self.preset("latency");
            }
            if ui.button("Equilibrado").clicked() {
                self.preset("balanced");
            }
            if ui.button("Calidad máxima").clicked() {
                self.preset("quality");
            }
            if ui.button("Fluido 120 fps").clicked() {
                self.preset("smooth120");
            }
        });
        ui.label(
            "Latencia: H.264 + 60 fps + bitrate/tamaño bajos. Calidad: H.265 + bitrate alto + tamaño original.",
        );

        ui.heading("Vídeo");
        egui::Grid::new("video_grid").num_columns(2).show(ui, |ui| {
            ui.label("Códec");
            egui::ComboBox::from_id_salt("codec")
                .selected_text(CODECS[self.codec_idx])
                .show_ui(ui, |ui| {
                    for (i, c) in CODECS.iter().enumerate() {
                        ui.selectable_value(&mut self.codec_idx, i, *c);
                    }
                });
            ui.end_row();
            ui.label("FPS");
            ui.add(egui::Slider::new(&mut self.fps, 10..=120).text(""));
            ui.end_row();
            ui.label("Bitrate (Mbps)");
            ui.add(egui::Slider::new(&mut self.bitrate_mbps, 1..=50).text(""));
            ui.end_row();
            ui.label("Tamaño máx. (px, 0 = original)");
            ui.horizontal(|ui| {
                ui.add_enabled(
                    !self.original_size,
                    egui::DragValue::new(&mut self.max_size)
                        .range(240..=4320)
                        .speed(10),
                );
                ui.checkbox(&mut self.original_size, "original");
            });
            ui.end_row();
            ui.label("Puerto local");
            ui.add(egui::DragValue::new(&mut self.port).range(1024..=65535));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.hw_decode, "Decodificación HW");
            ui.checkbox(&mut self.reconnect, "Reconexión automática");
            ui.checkbox(&mut self.wifi, "Wi-Fi (adb tcpip)");
            ui.checkbox(&mut self.demo, "Modo demo (sin dispositivo)");
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.record_enabled, "Grabar flujo a");
            ui.add_enabled(
                self.record_enabled,
                egui::TextEdit::singleline(&mut self.record_path).desired_width(220.0),
            );
            ui.label("(.h264; remux: ffmpeg -i f -c copy f.mp4)");
        });

        ui.separator();
        ui.heading("Atajos de teclado (hotkeys)");
        ui.label("Formato: Modificador+Tecla (Ctrl/Alt/Shift/Super). Guarda y la próxima sesión los usará.");
        for (id, label, text) in &mut self.hotkey_texts {
            ui.horizontal(|ui| {
                ui.label(label.clone());
                ui.add(egui::TextEdit::singleline(text).desired_width(130.0));
                let capturing_this = self.capturing.as_deref() == Some(id.as_str());
                let btn = if capturing_this {
                    "▸ pulsa una tecla… (Esc cancela)"
                } else {
                    "⌨ Capturar"
                };
                if ui.button(btn).clicked() {
                    self.capturing = if capturing_this {
                        None
                    } else {
                        Some(id.clone())
                    };
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("Guardar hotkeys").clicked() {
                self.save_hotkeys();
            }
            if ui.button("Restablecer valores por defecto").clicked() {
                for (id, _, text) in &mut self.hotkey_texts {
                    *text = crate::config::ACTIONS
                        .iter()
                        .find(|a| a.0 == *id)
                        .unwrap()
                        .2
                        .to_string();
                }
                self.status =
                    "Valores por defecto cargados (pulsa Guardar para escribirlos).".into();
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            let running = self.child.is_some();
            if ui
                .add_enabled(!running, egui::Button::new("▶ Conectar / ver pantalla"))
                .clicked()
            {
                self.spawn_child(0);
            }
            if ui
                .add_enabled(running, egui::Button::new("■ Desconectar"))
                .clicked()
            {
                self.stop_child();
            }
            if ui
                .add_enabled(!running, egui::Button::new("📊 Bench 10 s"))
                .clicked()
            {
                self.spawn_child(10);
            }
        });
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        // Hotkey capture
        if let Some(action) = self.capturing.clone() {
            let mut captured: Option<String> = None;
            let mut cancel = false;
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == egui::Key::Escape
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.command
                        {
                            cancel = true;
                        } else {
                            captured = Some(binding_string(*key, modifiers));
                        }
                    }
                }
            });
            if cancel {
                self.capturing = None;
            } else if let Some(text) = captured {
                if let Ok(b) = crate::config::parse_binding(&text) {
                    let canon = crate::config::format_binding(&b);
                    for (id, _, t) in &mut self.hotkey_texts {
                        if *id == action {
                            *t = canon.clone();
                        }
                    }
                }
                self.capturing = None;
            }
        }

        egui::TopBottomPanel::bottom("log_panel")
            .default_height(170.0)
            .show(ctx, |ui| {
                ui.heading("Registro");
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.monospace(line);
                        }
                    });
            });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.ui_body(ui);
            });
        });
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

fn binding_string(key: egui::Key, m: &egui::Modifiers) -> String {
    let mut out = String::new();
    if m.ctrl {
        out.push_str("Ctrl+");
    }
    if m.alt {
        out.push_str("Alt+");
    }
    if m.shift {
        out.push_str("Shift+");
    }
    // egui's `command` mirrors Ctrl on Windows/Linux and Cmd on macOS.
    if m.command && !m.ctrl {
        out.push_str("Super+");
    }
    let debug = format!("{key:?}");
    let key_token = if let Some(d) = debug.strip_prefix("Num") {
        d.to_string()
    } else {
        debug
    };
    out.push_str(&key_token);
    out
}

impl Drop for GuiApp {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
