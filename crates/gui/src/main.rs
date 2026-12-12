//! Android Control panel — standalone control panel (egui): devices, video/latency
//! options, quality presets, hotkey editor with key capture,
//! connect/disconnect and live log. It launches the `ac` mirror binary
//! as a child process (found next to this executable, see find_mirror_exe).

// Sin ventana de consola en Windows: solo la ventana del panel.
#![windows_subsystem = "windows"]

use ac_adb::{Adb, Device};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const CODECS: [&str; 3] = ["h264", "h265", "av1"];

// ---- Designer palette (dark, indigo accent) ----
const ACCENT: egui::Color32 = egui::Color32::from_rgb(99, 102, 241);
const BG: egui::Color32 = egui::Color32::from_rgb(17, 19, 24);
const CARD: egui::Color32 = egui::Color32::from_rgb(27, 30, 39);
const CARD_BORDER: egui::Color32 = egui::Color32::from_rgb(52, 58, 74);
const BTN: egui::Color32 = egui::Color32::from_rgb(38, 42, 54);
const BTN_HOVER: egui::Color32 = egui::Color32::from_rgb(50, 56, 72);
const INK: egui::Color32 = egui::Color32::from_rgb(230, 232, 240);
const MUTED: egui::Color32 = egui::Color32::from_rgb(156, 163, 175);

fn apply_theme(ctx: &egui::Context) {
    let mut style = egui::Style::default();
    style.visuals.dark_mode = true;
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = CARD;
    style.visuals.extreme_bg_color = egui::Color32::from_rgb(13, 14, 18);
    style.visuals.selection.bg_fill = ACCENT;
    style.visuals.selection.stroke = egui::Stroke::new(1.0f32, egui::Color32::WHITE);
    let w = &mut style.visuals.widgets;
    w.noninteractive.bg_fill = CARD;
    w.noninteractive.weak_bg_fill = CARD;
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0f32, INK);
    w.inactive.bg_fill = BTN;
    w.inactive.weak_bg_fill = BTN;
    w.inactive.fg_stroke = egui::Stroke::new(1.0f32, INK);
    w.hovered.bg_fill = BTN_HOVER;
    w.hovered.weak_bg_fill = BTN_HOVER;
    w.hovered.fg_stroke = egui::Stroke::new(1.0f32, egui::Color32::WHITE);
    w.active.bg_fill = ACCENT;
    w.active.weak_bg_fill = ACCENT;
    w.active.fg_stroke = egui::Stroke::new(1.0f32, egui::Color32::WHITE);
    w.open.bg_fill = BTN_HOVER;
    w.open.weak_bg_fill = BTN_HOVER;
    for v in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        v.rounding = egui::Rounding::same(10.0);
        v.expansion = 0.0;
    }
    style.spacing.item_spacing = egui::vec2(10.0, 10.0);
    style.spacing.button_padding = egui::vec2(16.0, 10.0);
    // Uniform minimum height for every interactive widget (buttons,
    // combo boxes, text fields) so mixed rows align on one baseline.
    style.spacing.interact_size = egui::vec2(48.0, 42.0);
    style.spacing.window_margin = egui::Margin::same(18.0);
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(16.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(16.0));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(27.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(13.5));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, egui::FontId::monospace(13.0));
    ctx.set_style(style);
}

/// Rounded card surface grouping a section of the panel (full width).
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::none()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0f32, CARD_BORDER))
        .rounding(egui::Rounding::same(14.0))
        .inner_margin(egui::Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Numbered step heading with an accent badge.
fn step_heading(ui: &mut egui::Ui, num: &str, title: &str) {
    ui.horizontal(|ui| {
        egui::Frame::none()
            .fill(ACCENT)
            .rounding(egui::Rounding::same(10.0))
            .inner_margin(egui::Margin::symmetric(10.0, 4.0))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(num)
                        .size(16.0)
                        .strong()
                        .color(egui::Color32::WHITE),
                );
            });
        ui.label(egui::RichText::new(title).size(20.0).strong().color(INK));
    });
    ui.add_space(4.0);
}

/// Large segmented option button (selected = accent filled).
fn seg_button(ui: &mut egui::Ui, selected: bool, text: &str) -> egui::Response {
    let fill = if selected { ACCENT } else { BTN };
    let color = if selected { egui::Color32::WHITE } else { INK };
    ui.add(
        egui::Button::new(egui::RichText::new(text).size(16.0).color(color))
            .fill(fill)
            .rounding(egui::Rounding::same(10.0))
            .min_size(egui::vec2(170.0, 44.0)),
    )
}

fn main() -> ExitCode {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1020.0, 860.0])
            .with_title("Android Control — panel de control"),
        ..Default::default()
    };
    match eframe::run_native(
        "ac-gui panel",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(GuiApp::new()))
        }),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ac-gui: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Locate the `ac` mirror executable: $AC_EXE, alongside this GUI binary,
/// or the usual cargo output locations (dev convenience).
fn find_mirror_exe() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "ac.exe" } else { "ac" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("AC_EXE") {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(exe_name));
            candidates.push(dir.join("..").join(exe_name));
        }
    }
    candidates.push(PathBuf::from("target/release").join(exe_name));
    candidates.push(PathBuf::from("target/debug").join(exe_name));
    candidates.into_iter().find(|c| c.exists())
}

/// Locate ac-server.dex by walking ancestors of the GUI exe dir and cwd
/// (mirrors the client's own search; passed explicitly to the child).
fn find_server_dex() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("AC_SERVER_DEX") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bases.push(dir.to_path_buf());
        }
    }
    for base in &bases {
        for anc in base.ancestors() {
            let c = anc.join("server").join("build").join("ac-server.dex");
            if c.exists() {
                return Some(c);
            }
        }
    }
    None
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
    decoder_ffmpeg: bool,
    sharpen: f32,
    brightness: f32,
    contrast: f32,
    saturation: f32,
    gamma: f32,
    stats_title: bool,
    inject_swipes: bool,
    reconnect: bool,
    wifi: bool,
    demo: bool,
    record_enabled: bool,
    record_path: String,
    show_advanced: bool,
    device_kind: usize, // 0 = phone/tablet (touch), 1 = TV / Firestick
    quality_idx: usize, // 0 fast, 1 balanced, 2 good
    ip_text: String,
    hotkey_texts: Vec<(String, String, String)>, // id, label, binding text
    capturing: Option<String>,
    status: String,
    child: Option<Child>,
    log: Vec<String>,
    log_rx: mpsc::Receiver<String>,
    /// Height of the log panel in px (custom drag handle; egui's built-in
    /// panel resizer kept resetting it to the default).
    log_height: f32,
}

impl GuiApp {
    fn new() -> Self {
        let cfg = ac_config::HotkeyConfig::load(&ac_config::config_path());
        let hotkey_texts = ac_config::ACTIONS
            .iter()
            .map(|(id, label, _)| {
                let text = cfg.bindings.get(*id).cloned().unwrap_or_else(|| {
                    ac_config::ACTIONS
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
            selected: None,
            codec_idx: 0,
            fps: 60,
            bitrate_mbps: 8,
            max_size: 1920,
            original_size: false,
            port: 27183,
            hw_decode: true,
            decoder_ffmpeg: false,
            sharpen: 0.35,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            gamma: 1.0,
            stats_title: false,
            inject_swipes: false,
            reconnect: true,
            wifi: false,
            demo: false,
            record_enabled: false,
            record_path: "captura.h264".into(),
            show_advanced: false,
            device_kind: 0,
            quality_idx: 1,
            ip_text: String::new(),
            hotkey_texts,
            capturing: None,
            status: String::new(),
            child: None,
            log: Vec::new(),
            log_rx,
            log_height: 110.0,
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
        if !self.demo {
            if let Some(dex) = find_server_dex() {
                a.push(format!("--server-dex={}", dex.display()));
            }
        }
        if !self.hw_decode {
            a.push("--no-hw-decode".into());
        }
        if self.decoder_ffmpeg {
            a.push("--ffmpeg-decoder".into());
        }
        if self.inject_swipes {
            a.push("--inject-swipes".into());
        }
        if self.stats_title {
            a.push("--stats".into());
        }
        a.push(format!("--sharpen={}", self.sharpen));
        a.push(format!("--brightness={}", self.brightness));
        a.push(format!("--contrast={}", self.contrast));
        a.push(format!("--saturation={}", self.saturation));
        a.push(format!("--gamma={}", self.gamma));
        a.push(format!(
            "--color-file={}",
            ac_config::color_config_path().display()
        ));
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

    fn save_color_file(&mut self) {
        let c = ac_config::ColorSettings {
            brightness: self.brightness,
            contrast: self.contrast,
            saturation: self.saturation,
            gamma: self.gamma,
            sharpen: self.sharpen,
        };
        if let Err(e) = c.save(&ac_config::color_config_path()) {
            self.status = format!("Color: {e}");
        }
    }

    fn spawn_child(&mut self, bench_seconds: u64) {
        // Persist current colour so the child picks it up live from the start.
        self.save_color_file();
        if self.child.is_some() {
            self.status = "Ya hay una sesión activa (desconecta primero).".into();
            return;
        }
        if !self.demo && self.selected.is_none() {
            self.status = "Selecciona un dispositivo o activa el modo demo.".into();
            return;
        }
        if !self.demo && find_server_dex().is_none() {
            self.status = "No se encuentra ac-server.dex. Constrúyelo con \
                scripts/build-server.ps1 en la raíz del proyecto (o define AC_SERVER_DEX)."
                .into();
            self.push_log("ac-gui: falta ac-server.dex; abortando conexión".into());
            return;
        }
        let exe = match find_mirror_exe() {
            Some(e) => e,
            None => {
                self.status = "No se encuentra el ejecutable `ac` (cliente espejo).                     Compílalo con `cargo build --release -p ac-app` y deja ac.exe junto a ac-gui.exe,                     o define la variable AC_EXE.".into();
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
                // H.264 at 1920 long side: measured capture->present p50
                // ~31 ms. Full-res H.265 falls back to the ffmpeg pipe
                // (no in-process HEVC decoder) at several hundred ms.
                self.codec_idx = 0;
                self.fps = 60;
                self.bitrate_mbps = 16;
                self.max_size = 1920;
                self.original_size = false;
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
        let mut cfg = ac_config::HotkeyConfig::defaults();
        cfg.bindings.clear();
        for (id, _, text) in &self.hotkey_texts {
            match ac_config::parse_binding(text) {
                Ok(_) => {
                    cfg.bindings.insert(id.clone(), text.trim().to_string());
                }
                Err(e) => {
                    self.status = format!("Hotkey inválida para {id}: {e}");
                    return;
                }
            }
        }
        match cfg.save(&ac_config::config_path()) {
            Ok(()) => {
                self.status = format!(
                    "Hotkeys guardadas en {} (se aplican al lanzar una sesión nueva).",
                    ac_config::config_path().display()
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

    fn apply_device_kind(&mut self, kind: usize) {
        self.device_kind = kind;
        self.codec_idx = 0;
        self.fps = 60;
        self.original_size = false;
        match kind {
            1 => {
                self.bitrate_mbps = 12;
                self.max_size = 1920;
                self.status = "Modo TV/Firestick: usa las flechas del teclado y Enter para moverte, y clic derecho o Retroceso para volver atrás.".into();
            }
            _ => {
                self.bitrate_mbps = 8;
                self.max_size = 1920;
                self.status = "Modo móvil/tablet: haz clic para tocar y arrastra para deslizar, como con el dedo.".into();
            }
        }
    }

    fn connect_by_ip(&mut self) {
        let ip = self.ip_text.trim().to_string();
        if ip.is_empty() {
            self.status =
                "Escribe la dirección IP de tu móvil/TV/Firestick (por ejemplo 192.168.1.50)."
                    .into();
            return;
        }
        let target = if ip.contains(':') {
            ip.clone()
        } else {
            format!("{ip}:5555")
        };
        self.status = format!(
            "Conectando a {target} por Wi-Fi… si el televisor/móvil pregunta, acepta la conexión."
        );
        let (tx, rx) = mpsc::channel();
        self.dev_rx = Some(rx);
        std::thread::spawn(move || {
            if let Ok(adb) = Adb::new() {
                let _ = adb.connect(&target);
                std::thread::sleep(Duration::from_millis(600));
                let devs = adb.devices().unwrap_or_default();
                let _ = tx.send(devs);
            }
        });
    }

    fn ui_body(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Android Control — controla tu móvil, tablet o TV desde el PC")
                    .size(24.0)
                    .strong()
                    .color(INK),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.child.is_some() {
                    ui.colored_label(egui::Color32::GREEN, "● EN SESIÓN");
                } else {
                    ui.colored_label(egui::Color32::GRAY, "\u{25cb} detenido");
                }
            });
        });
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        ui.separator();

        // ---- Step 1: pick the device ----
        card(ui, |ui| {
            step_heading(ui, "1", "Elige tu dispositivo");
            ui.horizontal(|ui| {
                ui.set_min_height(42.0);
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("\u{1f504} Buscar dispositivos").size(16.0),
                        )
                        .fill(BTN)
                        .rounding(egui::Rounding::same(10.0))
                        .min_size(egui::vec2(180.0, 42.0)),
                    )
                    .clicked()
                {
                    self.refresh_devices();
                }
                let label = self
                    .selected
                    .clone()
                    .unwrap_or_else(|| "— ninguno todavía —".into());
                egui::ComboBox::from_id_salt("device")
                    .selected_text(label)
                    .width(340.0)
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
            });
            if let Some(sel) = &self.selected {
                let name = self
                    .devices
                    .iter()
                    .find(|d| &d.serial == sel)
                    .and_then(|d| d.model.clone())
                    .unwrap_or_else(|| sel.clone());
                ui.colored_label(
                    egui::Color32::GREEN,
                    format!("\u{2713} {name}: listo para conectar."),
                );
            } else if self.devices.is_empty() {
                ui.label(
                "No veo ningún dispositivo. Conecta el móvil/tablet por cable USB (con la depuración activada), enciende la TV/Firestick, o usa la conexión por IP de abajo.",
            );
            }
            ui.horizontal(|ui| {
                ui.set_min_height(42.0);
                ui.label("Conectar por Wi-Fi (IP):");
                // Fixed-height (42 px) framed field matching the button:
                // a bare TextEdit ignores interact_size minimum height.
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(13, 14, 18))
                    .rounding(egui::Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(12.0, 0.0))
                    .show(ui, |ui| {
                        ui.set_height(42.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(170.0, 42.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.ip_text)
                                        .hint_text("192.168.1.50")
                                        .frame(false)
                                        .desired_width(170.0),
                                );
                            },
                        );
                    });
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Conectar por IP").size(16.0))
                            .fill(BTN)
                            .rounding(egui::Rounding::same(10.0))
                            .min_size(egui::vec2(150.0, 42.0)),
                    )
                    .clicked()
                {
                    self.connect_by_ip();
                }
            });
        });

        // ---- Step 2: what are you controlling? ----
        card(ui, |ui| {
            step_heading(ui, "2", "¿Qué vas a controlar?");
            ui.horizontal(|ui| {
                if seg_button(
                    ui,
                    self.device_kind == 0,
                    "\u{1f4f1} Móvil / tablet (táctil)",
                )
                .clicked()
                {
                    self.apply_device_kind(0);
                }
                if seg_button(
                    ui,
                    self.device_kind == 1,
                    "\u{1f4fa} TV / Firestick (con mando)",
                )
                .clicked()
                {
                    self.apply_device_kind(1);
                }
            });
            ui.label(if self.device_kind == 1 {
            "En la TV no hay pantalla táctil: mu\u{00e9}vete con las flechas del teclado y Enter; clic derecho = Atrás."
        } else {
            "El ratón actúa como tu dedo: clic para tocar, arrastrar para deslizar."
        });
        });

        // ---- Step 3: picture quality ----
        card(ui, |ui| {
            step_heading(ui, "3", "Calidad de imagen");
            ui.horizontal(|ui| {
                if seg_button(ui, self.quality_idx == 0, "⚡ Rápida (menos lag)").clicked() {
                    self.quality_idx = 0;
                    self.preset("latency");
                }
                if seg_button(ui, self.quality_idx == 1, "Equilibrada").clicked() {
                    self.quality_idx = 1;
                    self.preset("balanced");
                }
                if seg_button(ui, self.quality_idx == 2, "✨ Buena (más nítida)").clicked() {
                    self.quality_idx = 2;
                    self.preset("quality");
                }
            });
            // ---- Connect (the one big button, inside step 3 card) ----
            ui.horizontal(|ui| {
                let running = self.child.is_some();
                if ui
                    .add_enabled(
                        !running,
                        egui::Button::new(
                            egui::RichText::new(if self.demo {
                                "\u{25b6} Abrir el modo demo"
                            } else {
                                "\u{25b6} Conectar y ver la pantalla"
                            })
                            .size(20.0),
                        )
                        .fill(ACCENT)
                        .rounding(egui::Rounding::same(12.0))
                        .min_size(egui::vec2(320.0, 56.0)),
                    )
                    .clicked()
                {
                    self.spawn_child(0);
                }
                if ui
                    .add_enabled(
                        running,
                        egui::Button::new(
                            egui::RichText::new("■ Desconectar")
                                .size(20.0)
                                .color(egui::Color32::from_rgb(252, 191, 191)),
                        )
                        .fill(egui::Color32::from_rgb(58, 36, 44))
                        .rounding(egui::Rounding::same(12.0))
                        .min_size(egui::vec2(170.0, 56.0)),
                    )
                    .clicked()
                {
                    self.stop_child();
                }
            });
            ui.label("Al conectar se abrirá una ventana con la pantalla de tu equipo: ahí se usa el ratón y el teclado.");
        });

        // ---- Advanced options (opt-in) ----
        ui.separator();
        ui.checkbox(
            &mut self.show_advanced,
            "⚙ Mostrar opciones avanzadas (códec, fps, puerto, hotkeys, color…)",
        );
        if self.show_advanced {
            card(ui, |ui| {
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
                    ui.checkbox(
                        &mut self.decoder_ffmpeg,
                        "Decodificador ffmpeg (no Media Foundation)",
                    );
                    ui.checkbox(&mut self.stats_title, "Mostrar latencia en el título");
                    ui.checkbox(&mut self.inject_swipes, "Bench: inyectar swipes");
                    ui.label("Nitidez GPU:");
                    if ui
                        .add(egui::Slider::new(&mut self.sharpen, 0.0..=1.0).text("0=off"))
                        .changed()
                    {
                        self.save_color_file();
                    }
                    ui.checkbox(&mut self.reconnect, "Reconexión automática");
                    ui.checkbox(&mut self.wifi, "Wi-Fi (adb tcpip)");
                    ui.checkbox(&mut self.demo, "Modo demo (sin dispositivo)");
                });

                ui.heading("Color (en tiempo real)");
                ui.label("Se aplica al instante a la ventana de espejo (sin reconectar).");
                let mut color_changed = false;
                egui::Grid::new("color_grid").num_columns(2).show(ui, |ui| {
                    ui.label("Brillo");
                    color_changed |= ui
                        .add(egui::Slider::new(&mut self.brightness, -0.5..=0.5))
                        .changed();
                    ui.end_row();
                    ui.label("Contraste");
                    color_changed |= ui
                        .add(egui::Slider::new(&mut self.contrast, 0.5..=1.5))
                        .changed();
                    ui.end_row();
                    ui.label("Saturación");
                    color_changed |= ui
                        .add(egui::Slider::new(&mut self.saturation, 0.0..=2.0))
                        .changed();
                    ui.end_row();
                    ui.label("Gamma");
                    color_changed |= ui
                        .add(egui::Slider::new(&mut self.gamma, 0.4..=2.2))
                        .changed();
                    ui.end_row();
                });
                if ui.button("Restablecer color").clicked() {
                    self.brightness = 0.0;
                    self.contrast = 1.0;
                    self.saturation = 1.0;
                    self.gamma = 1.0;
                    self.sharpen = 0.35;
                    color_changed = true;
                }
                if color_changed {
                    self.save_color_file();
                }
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.record_enabled, "Grabar flujo a");
                    ui.add_enabled(
                        self.record_enabled,
                        egui::TextEdit::singleline(&mut self.record_path).desired_width(220.0),
                    );
                    ui.label("(.h264; remux: ffmpeg -i f -c copy f.mp4)");
                });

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
                            *text = ac_config::ACTIONS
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
                if ui
                    .add_enabled(
                        self.child.is_none(),
                        egui::Button::new("\u{1f4ca} Bench 10 s (medir latencia)"),
                    )
                    .clicked()
                {
                    self.spawn_child(10);
                }
            });
        }

        // ---- Help ----
        card(ui, |ui| {
            egui::CollapsingHeader::new("❓ Ayuda: cómo conectar paso a paso")
            .default_open(false)
            .show(ui, |ui| {
                ui.label("\u{1f4f1} Móvil o tablet por cable USB:");
                ui.label("1. Ajustes > Sistema > Opciones de desarrollador > activa «Depuración USB».");
                ui.label("2. Conecta el cable al PC y pulsa «Buscar dispositivos» aquí.");
                ui.label("3. En el móvil, acepta el aviso «Permitir depuración USB» si aparece.");
                ui.separator();
                ui.label("\u{1f4f1} Móvil o tablet por Wi-Fi:");
                ui.label("1. En Opciones de desarrollador activa «Depuración inalámbrica» (Android 11+).");
                ui.label("2. Asegúrate de que el PC y el móvil están en la misma red Wi-Fi.");
                ui.label("3. Escribe su dirección IP arriba (está en Ajustes > Wi-Fi > los detalles de tu red) y pulsa «Conectar por IP».");
                ui.separator();
                ui.label("\u{1f4fa} Android TV:");
                ui.label("1. Ajustes > Preferencias del dispositivo > Opciones de desarrollador > «Depuración ADB» activada.");
                ui.label("2. Lee su dirección IP en Ajustes > Red y con\u{00e9}ctala arriba con «Conectar por IP».");
                ui.separator();
                ui.label("\u{1f525} Firestick:");
                ui.label("1. Ajustes > Mi Fire TV > Opciones de desarrollador > «Depuración ADB» activada.");
                ui.label("2. Lee su dirección IP en Ajustes > Mi Fire TV > Acerca de > Red y con\u{00e9}ctala arriba.");
                ui.separator();
                ui.label("Controles en la ventana de espejo: clic = tocar, arrastrar = deslizar, rueda = scroll, clic derecho = atrás, clic central = inicio. En TV: flechas + Enter.");
            });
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
                if let Ok(b) = ac_config::parse_binding(&text) {
                    let canon = ac_config::format_binding(&b);
                    for (id, _, t) in &mut self.hotkey_texts {
                        if *id == action {
                            *t = canon.clone();
                        }
                    }
                }
                self.capturing = None;
            }
        }

        // Log panel with a custom drag handle on its top edge (egui's
        // built-in panel resizer kept resetting to the default height).
        egui::TopBottomPanel::bottom("log_panel")
            .resizable(false)
            .exact_height(self.log_height)
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(13, 14, 18))
                    .inner_margin(egui::Margin::same(12.0)),
            )
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("REGISTRO")
                        .size(12.0)
                        .strong()
                        .color(MUTED),
                );
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.monospace(line);
                        }
                    });
            });
        // Drag handle strip sitting on top of the log panel.
        egui::TopBottomPanel::bottom("log_resize_handle")
            .resizable(false)
            .exact_height(10.0)
            .frame(egui::Frame::none())
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let resp = ui.interact(rect, ui.id().with("log_resize"), egui::Sense::drag());
                if resp.hovered() || resp.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if resp.dragged() {
                    self.log_height = (self.log_height - resp.drag_delta().y).clamp(50.0, 600.0);
                }
                // Grip line in the middle of the strip.
                let c = rect.center();
                let w = (rect.width() * 0.12).min(120.0);
                ui.painter().hline(
                    c.x - w / 2.0..=c.x + w / 2.0,
                    c.y,
                    egui::Stroke::new(2.0f32, CARD_BORDER),
                );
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
