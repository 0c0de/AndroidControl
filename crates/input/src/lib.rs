//! Pure input mapping helpers (no windowing dependency, fully tested).

use ac_protocol::{ControlMsg, TouchAction};

/// Map a window-space point (given window content size and the actual
/// encoded frame size) into device coordinates. The rendered frame is
/// letterboxed to preserve aspect; clicks in the bars clamp to the edge.
pub fn window_to_device(
    px: f64,
    py: f64,
    win_w: f64,
    win_h: f64,
    frame_w: u32,
    frame_h: u32,
) -> (u32, u32) {
    if win_w <= 0.0 || win_h <= 0.0 || frame_w == 0 || frame_h == 0 {
        return (0, 0);
    }
    let scale = (win_w / frame_w as f64).min(win_h / frame_h as f64);
    let shown_w = frame_w as f64 * scale;
    let shown_h = frame_h as f64 * scale;
    let ox = (win_w - shown_w) / 2.0;
    let oy = (win_h - shown_h) / 2.0;
    let dx = ((px - ox) / scale).clamp(0.0, (frame_w - 1) as f64);
    let dy = ((py - oy) / scale).clamp(0.0, (frame_h - 1) as f64);
    (dx.round() as u32, dy.round() as u32)
}

pub fn touch(
    action: TouchAction,
    x: u32,
    y: u32,
    frame_w: u32,
    frame_h: u32,
    pressure_permille: u16,
) -> ControlMsg {
    ControlMsg::Touch {
        action,
        pointer_id: 0,
        x,
        y,
        display_w: frame_w,
        display_h: frame_h,
        pressure_permille,
    }
}

/// Android KEYCODE for a printable ASCII character (US layout), used for
/// Ctrl+<key> combos. Returns None for non-mapped characters; full Unicode
/// text goes through ControlMsg::Text instead.
pub fn android_keycode_for_char(c: char) -> Option<i32> {
    Some(match c {
        'a'..='z' | 'A'..='Z' => 29 + (c.to_ascii_lowercase() as i32 - 'a' as i32),
        '1'..='9' => 8 + (c as i32 - '1' as i32),
        '0' => 7,
        ' ' => 62,
        ',' => 55,
        '.' => 56,
        '-' => 69,
        '=' => 70,
        '[' => 71,
        ']' => 72,
        '\\' => 73,
        ';' => 74,
        '\'' => 75,
        '/' => 76,
        '`' => 68,
        _ => return None,
    })
}

/// Android keycodes for named special keys (by lowercase name).
pub fn android_keycode_for_name(name: &str) -> Option<i32> {
    Some(match name {
        "enter" | "numpadenter" => 66,
        "backspace" => 67,
        "tab" => 61,
        "escape" => 111,
        "delete" => 112,
        "space" => 62,
        "arrowleft" => 21,
        "arrowright" => 22,
        "arrowup" => 19,
        "arrowdown" => 20,
        "home" => 122,
        "end" => 123,
        "pageup" => 92,
        "pagedown" => 93,
        "shiftleft" => 59,
        "shiftright" => 60,
        "altleft" => 57,
        "altright" => 58,
        "controlleft" => 113,
        "controlright" => 114,
        "metaleft" => 117,
        "metaright" => 118,
        "capslock" => 115,
        "f1" => 131,
        "f2" => 132,
        "f3" => 133,
        "f4" => 134,
        "f5" => 135,
        "f6" => 136,
        "f7" => 137,
        "f8" => 138,
        "f9" => 139,
        "f10" => 140,
        "f11" => 141,
        "f12" => 142,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterboxed_mapping() {
        // 1000x1000 window, 1920x1080 frame: scale=1000/1920, shown_h=562.5, oy=218.75
        let (x, y) = window_to_device(500.0, 500.0, 1000.0, 1000.0, 1920, 1080);
        assert_eq!((x, y), (960, 540));
        // click in top bar clamps to y=0
        let (_, y0) = window_to_device(500.0, 10.0, 1000.0, 1000.0, 1920, 1080);
        assert_eq!(y0, 0);
        // exact fit
        let (x, y) = window_to_device(33.0, 44.0, 1080.0, 2400.0, 1080, 2400);
        assert_eq!((x, y), (33, 44));
        // degenerate sizes don't panic/divide by zero
        assert_eq!(window_to_device(1.0, 1.0, 0.0, 0.0, 0, 0), (0, 0));
    }

    #[test]
    fn keycodes() {
        assert_eq!(android_keycode_for_char('a'), Some(29));
        assert_eq!(android_keycode_for_char('z'), Some(54));
        assert_eq!(android_keycode_for_char('A'), Some(29));
        assert_eq!(android_keycode_for_char('0'), Some(7));
        assert_eq!(android_keycode_for_char('9'), Some(16));
        assert_eq!(android_keycode_for_char('🚀'), None);
        assert_eq!(android_keycode_for_name("arrowleft"), Some(21));
        assert_eq!(android_keycode_for_name("escape"), Some(111));
        assert_eq!(android_keycode_for_name("bogus"), None);
    }
}
