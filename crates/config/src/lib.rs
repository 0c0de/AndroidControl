//! Hotkey configuration: `action=Modifier+Key` lines in `ac-hotkeys.conf`.
//! Loaded by the mirror window; edited/saved by the GUI panel.

use std::collections::BTreeMap;
use std::path::PathBuf;

pub const MOD_SHIFT: u8 = 1;
pub const MOD_CTRL: u8 = 2;
pub const MOD_ALT: u8 = 4;
pub const MOD_SUPER: u8 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub mods: u8,
    /// normalized lowercase: single char ("h") or named key ("arrowup", "f11")
    pub key: String,
}

pub fn mods_mask(shift: bool, ctrl: bool, alt: bool, super_: bool) -> u8 {
    (shift as u8 * MOD_SHIFT)
        | (ctrl as u8 * MOD_CTRL)
        | (alt as u8 * MOD_ALT)
        | (super_ as u8 * MOD_SUPER)
}

/// (action id, label, default binding)
pub const ACTIONS: &[(&str, &str, &str)] = &[
    ("home", "Inicio (HOME)", "Alt+h"),
    ("back", "Atrás (BACK)", "Alt+b"),
    ("recents", "Recientes", "Alt+s"),
    ("notifications", "Notificaciones", "Alt+n"),
    ("power", "Encendido/Apagado", "Alt+p"),
    ("volume_up", "Subir volumen", "Alt+ArrowUp"),
    ("volume_down", "Bajar volumen", "Alt+ArrowDown"),
    ("paste", "Pegar portapapeles del PC", "Ctrl+v"),
    ("fullscreen", "Pantalla completa", "F11"),
    ("quit", "Salir", "Ctrl+q"),
];

pub fn parse_binding(s: &str) -> Result<Binding, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("binding vacío".into());
    }
    let parts: Vec<&str> = s.split('+').collect();
    let (key_part, mod_parts) = parts.split_last().unwrap();
    let mut mods = 0u8;
    for m in mod_parts {
        match m.trim().to_ascii_lowercase().as_str() {
            "shift" => mods |= MOD_SHIFT,
            "ctrl" | "control" => mods |= MOD_CTRL,
            "alt" => mods |= MOD_ALT,
            "super" | "meta" | "cmd" | "command" | "win" => mods |= MOD_SUPER,
            other => return Err(format!("modificador desconocido: {other}")),
        }
    }
    let key_raw = key_part.trim();
    if key_raw.is_empty() {
        return Err("falta la tecla".into());
    }
    let key = if key_raw.chars().count() == 1 {
        key_raw.to_lowercase()
    } else {
        let k = key_raw.to_ascii_lowercase();
        if !k.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(format!("nombre de tecla inválido: {key_raw}"));
        }
        k
    };
    Ok(Binding { mods, key })
}

pub fn format_binding(b: &Binding) -> String {
    let mut out = String::new();
    if b.mods & MOD_CTRL != 0 {
        out.push_str("Ctrl+");
    }
    if b.mods & MOD_ALT != 0 {
        out.push_str("Alt+");
    }
    if b.mods & MOD_SHIFT != 0 {
        out.push_str("Shift+");
    }
    if b.mods & MOD_SUPER != 0 {
        out.push_str("Super+");
    }
    // Named keys in canonical Capitalized form for display (e.g. ArrowUp, F11)
    let display = match b.key.as_str() {
        "arrowup" => "ArrowUp".to_string(),
        "arrowdown" => "ArrowDown".to_string(),
        "arrowleft" => "ArrowLeft".to_string(),
        "arrowright" => "ArrowRight".to_string(),
        "escape" => "Escape".to_string(),
        "enter" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "backspace" => "Backspace".to_string(),
        "tab" => "Tab".to_string(),
        other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
            other.to_uppercase()
        }
        other => other.to_string(),
    };
    out.push_str(&display);
    out
}

#[derive(Debug, Clone)]
pub struct HotkeyConfig {
    /// action id -> binding string (as in file)
    pub bindings: BTreeMap<String, String>,
    pub warnings: Vec<String>,
}

impl HotkeyConfig {
    pub fn defaults() -> Self {
        Self {
            bindings: ACTIONS
                .iter()
                .map(|(id, _, b)| (id.to_string(), b.to_string()))
                .collect(),
            warnings: Vec::new(),
        }
    }

    pub fn load(path: &std::path::Path) -> Self {
        let mut cfg = Self::defaults();
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => return cfg,
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((action, binding)) = line.split_once('=') else {
                cfg.warnings
                    .push(format!("línea ignorada (sin '='): {line}"));
                continue;
            };
            let action = action.trim();
            let binding = binding.trim();
            if !ACTIONS.iter().any(|(id, _, _)| *id == action) {
                cfg.warnings
                    .push(format!("acción desconocida ignorada: {action}"));
                continue;
            }
            match parse_binding(binding) {
                Ok(_) => {
                    cfg.bindings.insert(action.to_string(), binding.to_string());
                }
                Err(e) => cfg
                    .warnings
                    .push(format!("binding inválido para {action}: {e}")),
            }
        }
        cfg
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        let mut out = String::from("# Android Control — atajos de teclado (editado desde el panel GUI)\n# formato: accion=Modificador+Tecla\n");
        for (id, _, _) in ACTIONS {
            if let Some(b) = self.bindings.get(*id) {
                out.push_str(&format!("{id}={b}\n"));
            }
        }
        std::fs::write(path, out).map_err(|e| format!("guardar {}: {e}", path.display()))
    }

    /// Find action id bound to (mods, key).
    pub fn action_for(&self, mods: u8, key: &str) -> Option<String> {
        for (id, bstr) in &self.bindings {
            if let Ok(b) = parse_binding(bstr) {
                if b.mods == mods && b.key == key {
                    return Some(id.clone());
                }
            }
        }
        None
    }
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("AC_HOTKEYS") {
        return PathBuf::from(p);
    }
    beside_exe("ac-hotkeys.conf")
}

fn beside_exe(name: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join(name);
        }
    }
    PathBuf::from(name)
}

/// Live colour-grading settings, shared between ac-gui (sliders) and the
/// mirror window (polls the file while running).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorSettings {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
    pub sharpen: f32,
}

impl Default for ColorSettings {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            gamma: 1.0,
            sharpen: 0.35,
        }
    }
}

impl ColorSettings {
    pub fn clamped(&self) -> Self {
        Self {
            brightness: self.brightness.clamp(-0.5, 0.5),
            contrast: self.contrast.clamp(0.5, 1.5),
            saturation: self.saturation.clamp(0.0, 2.0),
            gamma: self.gamma.clamp(0.4, 2.2),
            sharpen: self.sharpen.clamp(0.0, 2.0),
        }
    }

    pub fn load(path: &std::path::Path) -> Self {
        let mut c = Self::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return c;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let Ok(val) = v.trim().parse::<f32>() else {
                continue;
            };
            match k.trim() {
                "brightness" => c.brightness = val,
                "contrast" => c.contrast = val,
                "saturation" => c.saturation = val,
                "gamma" => c.gamma = val,
                "sharpen" => c.sharpen = val,
                _ => {}
            }
        }
        c.clamped()
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        let c = self.clamped();
        let out = format!(
            "# Android Control — color en tiempo real (editado desde el panel)\nbrightness={}\ncontrast={}\nsaturation={}\ngamma={}\nsharpen={}\n",
            c.brightness, c.contrast, c.saturation, c.gamma, c.sharpen
        );
        std::fs::write(path, out).map_err(|e| format!("guardar {}: {e}", path.display()))
    }
}

pub fn color_config_path() -> PathBuf {
    if let Ok(p) = std::env::var("AC_COLOR") {
        return PathBuf::from(p);
    }
    beside_exe("ac-color.conf")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format() {
        let b = parse_binding("Alt+ArrowUp").unwrap();
        assert_eq!(b.mods, MOD_ALT);
        assert_eq!(b.key, "arrowup");
        assert_eq!(format_binding(&b), "Alt+ArrowUp");
        let b = parse_binding("ctrl+shift+F11").unwrap();
        assert_eq!(b.mods, MOD_CTRL | MOD_SHIFT);
        assert_eq!(format_binding(&b), "Ctrl+Shift+F11");
        assert!(parse_binding("Alt+").is_err());
        assert!(parse_binding("").is_err());
        assert!(parse_binding("Foo+h").is_err());
    }

    #[test]
    fn defaults_match_actions() {
        let cfg = HotkeyConfig::defaults();
        assert_eq!(cfg.action_for(MOD_ALT, "h").as_deref(), Some("home"));
        assert_eq!(cfg.action_for(MOD_CTRL, "v").as_deref(), Some("paste"));
        assert_eq!(cfg.action_for(0, "f11").as_deref(), Some("fullscreen"));
    }

    #[test]
    fn color_roundtrip_and_clamp() {
        let dir = std::env::temp_dir().join("ac-test-color.conf");
        let c = ColorSettings {
            brightness: 9.0,
            contrast: 1.2,
            saturation: 1.5,
            gamma: 0.8,
            sharpen: 0.5,
        };
        c.save(&dir).unwrap();
        let loaded = ColorSettings::load(&dir);
        assert_eq!(loaded.brightness, 0.5); // clamped
        assert_eq!(loaded.contrast, 1.2);
        assert_eq!(loaded.saturation, 1.5);
        assert_eq!(loaded.gamma, 0.8);
        let _ = std::fs::remove_file(&dir);
        // Missing file -> defaults
        assert_eq!(ColorSettings::load(&dir), ColorSettings::default());
    }

    #[test]
    fn load_save_roundtrip() {
        let dir = std::env::temp_dir().join("ac-test-hotkeys.conf");
        let mut cfg = HotkeyConfig::defaults();
        cfg.bindings.insert("home".into(), "Ctrl+Home".into());
        cfg.save(&dir).unwrap();
        let loaded = HotkeyConfig::load(&dir);
        assert_eq!(
            loaded.bindings.get("home").map(|s| s.as_str()),
            Some("Ctrl+Home")
        );
        let _ = std::fs::remove_file(&dir);
    }
}
