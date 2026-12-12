//! ac wire protocol v1.
//!
//! Framing: `[kind: u8][payload_len: u32 BE][payload]`.
//! Two independent sockets (video / control) so video back-pressure can
//! never delay input. All multi-byte integers are big-endian.

use std::io::{self, Read, Write};

pub const PROTOCOL_VERSION: u8 = 2;
pub const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
/// Bounds for device-announced capture dimensions. The config comes from the
/// *device*, i.e. untrusted input in the threat model: without a cap a rogue
/// server can announce 65535x65535 and force multi-GB frame allocations on
/// the PC (see docs/SECURITY-REVIEW.md, F2). 7680x4320 (8K) is far above any
/// real phone/TV panel, per-dimension cap covers portrait and landscape.
pub const MAX_DIMENSION: u32 = 8192;
pub const MAX_PIXELS: u32 = 7680 * 4320;

pub const KIND_VIDEO_CONFIG: u8 = 0x01;
pub const KIND_VIDEO_FRAME: u8 = 0x02;
pub const KIND_TOUCH: u8 = 0x10;
pub const KIND_KEY: u8 = 0x11;
pub const KIND_SCROLL: u8 = 0x12;
pub const KIND_TEXT: u8 = 0x13;
pub const KIND_ANDROID_KEY: u8 = 0x14;
pub const KIND_CLIPBOARD_SET: u8 = 0x15;
pub const KIND_REQUEST_KEYFRAME: u8 = 0x16;
pub const KIND_PING: u8 = 0x17;
pub const KIND_SET_CAPTURE_SIZE: u8 = 0x18;
pub const KIND_PONG: u8 = 0x20;
pub const KIND_CLIPBOARD: u8 = 0x21;
pub const KIND_DEVICE_INFO: u8 = 0x22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264 = 1,
    H265 = 2,
    Av1 = 3,
}

impl Codec {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            1 => Ok(Codec::H264),
            2 => Ok(Codec::H265),
            3 => Ok(Codec::Av1),
            other => Err(ProtocolError::InvalidCodec(other)),
        }
    }
    /// ffmpeg encoder/decoder codec name.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::H265 => "hevc",
            Codec::Av1 => "av1",
        }
    }
    /// Annex-B start-code stream (what MediaCodec buffer mode emits).
    pub fn is_annexb(self) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConfig {
    pub version: u8,
    pub codec: Codec,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub bitrate: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoFrame {
    /// Real capture time (device monotonic clock, ns): the timestamp of the
    /// surface buffer handed to the encoder, i.e. when the frame was drawn.
    pub capture_ns: i64,
    /// When the encoder finished emitting this frame (device clock, ns).
    /// `capture_ns` -> `encoded_ns` is the device-side encode latency.
    pub encoded_ns: i64,
    pub keyframe: bool,
    /// Codec configuration (SPS/PPS...), not a picture: produces no frame.
    pub config: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchAction {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
}

impl TouchAction {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(TouchAction::Down),
            1 => Ok(TouchAction::Up),
            2 => Ok(TouchAction::Move),
            3 => Ok(TouchAction::Cancel),
            other => Err(ProtocolError::InvalidTouchAction(other)),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlMsg {
    Touch {
        action: TouchAction,
        pointer_id: u32,
        x: u32,
        y: u32,
        display_w: u32,
        display_h: u32,
        pressure_permille: u16,
    },
    Key {
        android_keycode: i32,
        down: bool,
        meta_state: u32,
    },
    Scroll {
        x: u32,
        y: u32,
        display_w: u32,
        display_h: u32,
        /// thousandths of a wheel notch (positive = down/right)
        delta_x_milli: i32,
        delta_y_milli: i32,
    },
    Text(String),
    AndroidKey(i32),
    ClipboardSet(String),
    RequestKeyFrame,
    Ping(u64),
    SetCaptureSize {
        max_size: u16,
        fps: u16,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ServerMsg {
    Pong {
        client_ns: u64,
        server_ns: u64,
    },
    Clipboard(String),
    DeviceInfo {
        model: String,
        api: i32,
        width: u16,
        height: u16,
    },
}

#[derive(Debug)]
pub enum ProtocolError {
    Truncated,
    TooLarge(u32),
    InvalidCodec(u8),
    InvalidDimensions(u16, u16),
    InvalidTouchAction(u8),
    UnknownKind(u8),
    InvalidUtf8,
    VersionMismatch(u8),
    Io(io::Error),
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtocolError::Truncated => write!(f, "truncated packet"),
            ProtocolError::TooLarge(n) => write!(f, "payload too large: {n}"),
            ProtocolError::InvalidCodec(c) => write!(f, "invalid codec id {c}"),
            ProtocolError::InvalidDimensions(w, h) => {
                write!(f, "invalid capture dimensions {w}x{h}")
            }
            ProtocolError::InvalidTouchAction(a) => write!(f, "invalid touch action {a}"),
            ProtocolError::UnknownKind(k) => write!(f, "unknown packet kind {k:#x}"),
            ProtocolError::InvalidUtf8 => write!(f, "invalid utf-8"),
            ProtocolError::VersionMismatch(v) => write!(f, "protocol version mismatch: {v}"),
            ProtocolError::Io(e) => write!(f, "io: {e}"),
        }
    }
}
impl std::error::Error for ProtocolError {}
impl From<io::Error> for ProtocolError {
    fn from(e: io::Error) -> Self {
        ProtocolError::Io(e)
    }
}

fn put_u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn put_i32(b: &mut Vec<u8>, v: i32) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn put_u64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn put_i64(b: &mut Vec<u8>, v: i64) {
    b.extend_from_slice(&v.to_be_bytes());
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.pos + n > self.b.len() {
            return Err(ProtocolError::Truncated);
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ProtocolError> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, ProtocolError> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, ProtocolError> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, ProtocolError> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, ProtocolError> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn rest_str(&mut self) -> Result<String, ProtocolError> {
        let rest = &self.b[self.pos..];
        self.pos = self.b.len();
        String::from_utf8(rest.to_vec()).map_err(|_| ProtocolError::InvalidUtf8)
    }
    fn finish(&self) -> Result<(), ProtocolError> {
        if self.pos == self.b.len() {
            Ok(())
        } else {
            Err(ProtocolError::Truncated)
        }
    }
}

pub fn encode_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn write_frame<W: Write>(w: &mut W, kind: u8, payload: &[u8]) -> Result<(), ProtocolError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(ProtocolError::TooLarge(payload.len() as u32));
    }
    w.write_all(&[kind])?;
    w.write_all(&(payload.len() as u32).to_be_bytes())?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

/// Read one framed packet. Returns Ok(None) on clean EOF at a boundary.
pub fn read_frame<R: Read>(r: &mut R) -> Result<Option<(u8, Vec<u8>)>, ProtocolError> {
    let mut head = [0u8; 5];
    let mut got = 0usize;
    while got < head.len() {
        match r.read(&mut head[got..]) {
            Ok(0) => {
                return if got == 0 {
                    Ok(None)
                } else {
                    Err(ProtocolError::Truncated)
                }
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ProtocolError::Io(e)),
        }
    }
    let len = u32::from_be_bytes(head[1..5].try_into().unwrap());
    if len as usize > MAX_PAYLOAD {
        return Err(ProtocolError::TooLarge(len));
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], payload)))
}

pub fn encode_video_config(cfg: &VideoConfig) -> Vec<u8> {
    let mut p = Vec::with_capacity(15);
    p.push(cfg.version);
    p.push(cfg.codec as u8);
    put_u16(&mut p, cfg.width);
    put_u16(&mut p, cfg.height);
    put_u16(&mut p, cfg.fps);
    put_u32(&mut p, cfg.bitrate);
    p
}

pub fn decode_video_config(payload: &[u8]) -> Result<VideoConfig, ProtocolError> {
    let mut r = Reader { b: payload, pos: 0 };
    let version = r.u8()?;
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::VersionMismatch(version));
    }
    let codec = Codec::from_u8(r.u8()?)?;
    let cfg = VideoConfig {
        version,
        codec,
        width: r.u16()?,
        height: r.u16()?,
        fps: r.u16()?,
        bitrate: r.u32()?,
    };
    let (wp, hp) = (cfg.width as u32, cfg.height as u32);
    if wp == 0 || hp == 0 || wp > MAX_DIMENSION || hp > MAX_DIMENSION || wp * hp > MAX_PIXELS {
        return Err(ProtocolError::InvalidDimensions(cfg.width, cfg.height));
    }
    r.finish()?;
    Ok(cfg)
}

pub fn encode_video_frame(f: &VideoFrame) -> Vec<u8> {
    let mut p = Vec::with_capacity(17 + f.data.len());
    put_i64(&mut p, f.capture_ns);
    put_i64(&mut p, f.encoded_ns);
    p.push((f.keyframe as u8) | ((f.config as u8) << 1));
    p.extend_from_slice(&f.data);
    p
}

pub fn decode_video_frame(payload: &[u8]) -> Result<VideoFrame, ProtocolError> {
    if payload.len() < 17 {
        return Err(ProtocolError::Truncated);
    }
    let mut r = Reader { b: payload, pos: 0 };
    let capture_ns = r.i64()?;
    let encoded_ns = r.i64()?;
    let flags = r.u8()?;
    if flags & 0b1111_1100 != 0 {
        // Unknown flag bits: refuse rather than misinterpret a newer frame.
        return Err(ProtocolError::Truncated);
    }
    Ok(VideoFrame {
        capture_ns,
        encoded_ns,
        keyframe: flags & 1 != 0,
        config: flags & 2 != 0,
        data: payload[17..].to_vec(),
    })
}

pub fn encode_control(m: &ControlMsg) -> (u8, Vec<u8>) {
    match m {
        ControlMsg::Touch {
            action,
            pointer_id,
            x,
            y,
            display_w,
            display_h,
            pressure_permille,
        } => {
            let mut p = Vec::with_capacity(23);
            p.push(*action as u8);
            put_u32(&mut p, *pointer_id);
            put_u32(&mut p, *x);
            put_u32(&mut p, *y);
            put_u32(&mut p, *display_w);
            put_u32(&mut p, *display_h);
            put_u16(&mut p, *pressure_permille);
            (KIND_TOUCH, p)
        }
        ControlMsg::Key {
            android_keycode,
            down,
            meta_state,
        } => {
            let mut p = Vec::with_capacity(9);
            put_i32(&mut p, *android_keycode);
            p.push(if *down { 0 } else { 1 });
            put_u32(&mut p, *meta_state);
            (KIND_KEY, p)
        }
        ControlMsg::Scroll {
            x,
            y,
            display_w,
            display_h,
            delta_x_milli,
            delta_y_milli,
        } => {
            let mut p = Vec::with_capacity(24);
            put_u32(&mut p, *x);
            put_u32(&mut p, *y);
            put_u32(&mut p, *display_w);
            put_u32(&mut p, *display_h);
            put_i32(&mut p, *delta_x_milli);
            put_i32(&mut p, *delta_y_milli);
            (KIND_SCROLL, p)
        }
        ControlMsg::Text(s) => (KIND_TEXT, s.as_bytes().to_vec()),
        ControlMsg::AndroidKey(code) => {
            let mut p = Vec::with_capacity(4);
            put_i32(&mut p, *code);
            (KIND_ANDROID_KEY, p)
        }
        ControlMsg::ClipboardSet(s) => (KIND_CLIPBOARD_SET, s.as_bytes().to_vec()),
        ControlMsg::RequestKeyFrame => (KIND_REQUEST_KEYFRAME, Vec::new()),
        ControlMsg::Ping(ns) => {
            let mut p = Vec::with_capacity(8);
            put_u64(&mut p, *ns);
            (KIND_PING, p)
        }
        ControlMsg::SetCaptureSize { max_size, fps } => {
            let mut p = Vec::with_capacity(4);
            put_u16(&mut p, *max_size);
            put_u16(&mut p, *fps);
            (KIND_SET_CAPTURE_SIZE, p)
        }
    }
}

pub fn decode_control(kind: u8, payload: &[u8]) -> Result<ControlMsg, ProtocolError> {
    let mut r = Reader { b: payload, pos: 0 };
    Ok(match kind {
        KIND_TOUCH => {
            let action = TouchAction::from_u8(r.u8()?)?;
            let pointer_id = r.u32()?;
            let x = r.u32()?;
            let y = r.u32()?;
            let display_w = r.u32()?;
            let display_h = r.u32()?;
            let pressure_permille = r.u16()?;
            r.finish()?;
            ControlMsg::Touch {
                action,
                pointer_id,
                x,
                y,
                display_w,
                display_h,
                pressure_permille,
            }
        }
        KIND_KEY => {
            let android_keycode = r.i32()?;
            let a = r.u8()?;
            if a > 1 {
                return Err(ProtocolError::Truncated);
            }
            let meta_state = r.u32()?;
            r.finish()?;
            ControlMsg::Key {
                android_keycode,
                down: a == 0,
                meta_state,
            }
        }
        KIND_SCROLL => {
            let x = r.u32()?;
            let y = r.u32()?;
            let display_w = r.u32()?;
            let display_h = r.u32()?;
            let delta_x_milli = r.i32()?;
            let delta_y_milli = r.i32()?;
            r.finish()?;
            ControlMsg::Scroll {
                x,
                y,
                display_w,
                display_h,
                delta_x_milli,
                delta_y_milli,
            }
        }
        KIND_TEXT => ControlMsg::Text(r.rest_str()?),
        KIND_ANDROID_KEY => {
            let c = r.i32()?;
            r.finish()?;
            ControlMsg::AndroidKey(c)
        }
        KIND_CLIPBOARD_SET => ControlMsg::ClipboardSet(r.rest_str()?),
        KIND_REQUEST_KEYFRAME => {
            r.finish()?;
            ControlMsg::RequestKeyFrame
        }
        KIND_PING => {
            let n = r.u64()?;
            r.finish()?;
            ControlMsg::Ping(n)
        }
        KIND_SET_CAPTURE_SIZE => {
            let max_size = r.u16()?;
            let fps = r.u16()?;
            r.finish()?;
            ControlMsg::SetCaptureSize { max_size, fps }
        }
        other => return Err(ProtocolError::UnknownKind(other)),
    })
}

pub fn encode_server_msg(m: &ServerMsg) -> (u8, Vec<u8>) {
    match m {
        ServerMsg::Pong {
            client_ns,
            server_ns,
        } => {
            let mut p = Vec::with_capacity(16);
            put_u64(&mut p, *client_ns);
            put_u64(&mut p, *server_ns);
            (KIND_PONG, p)
        }
        ServerMsg::Clipboard(s) => (KIND_CLIPBOARD, s.as_bytes().to_vec()),
        ServerMsg::DeviceInfo {
            model,
            api,
            width,
            height,
        } => {
            let mut p = Vec::new();
            put_u32(&mut p, model.len() as u32);
            p.extend_from_slice(model.as_bytes());
            put_i32(&mut p, *api);
            put_u16(&mut p, *width);
            put_u16(&mut p, *height);
            (KIND_DEVICE_INFO, p)
        }
    }
}

pub fn decode_server_msg(kind: u8, payload: &[u8]) -> Result<ServerMsg, ProtocolError> {
    let mut r = Reader { b: payload, pos: 0 };
    Ok(match kind {
        KIND_PONG => {
            let client_ns = r.u64()?;
            let server_ns = r.u64()?;
            r.finish()?;
            ServerMsg::Pong {
                client_ns,
                server_ns,
            }
        }
        KIND_CLIPBOARD => ServerMsg::Clipboard(r.rest_str()?),
        KIND_DEVICE_INFO => {
            let n = r.u32()? as usize;
            let bytes = r.take(n)?.to_vec();
            let model = String::from_utf8(bytes).map_err(|_| ProtocolError::InvalidUtf8)?;
            let api = r.i32()?;
            let width = r.u16()?;
            let height = r.u16()?;
            r.finish()?;
            ServerMsg::DeviceInfo {
                model,
                api,
                width,
                height,
            }
        }
        other => return Err(ProtocolError::UnknownKind(other)),
    })
}

/// Android keycodes used by shortcuts (android.view.KeyEvent constants).
pub mod android_key {
    pub const HOME: i32 = 3;
    pub const BACK: i32 = 4;
    pub const VOLUME_UP: i32 = 24;
    pub const VOLUME_DOWN: i32 = 25;
    pub const POWER: i32 = 26;
    pub const APP_SWITCH: i32 = 187;
    pub const MENU: i32 = 82;
    pub const NOTIFICATION: i32 = 83;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn config_roundtrip() {
        let cfg = VideoConfig {
            version: PROTOCOL_VERSION,
            codec: Codec::H265,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate: 8_000_000,
        };
        assert_eq!(
            decode_video_config(&encode_video_config(&cfg)).unwrap(),
            cfg
        );
    }

    #[test]
    fn frame_roundtrip() {
        let f = VideoFrame {
            capture_ns: -42,
            encoded_ns: 998_877,
            keyframe: true,
            config: false,
            data: vec![0, 0, 0, 1, 0x67],
        };
        assert_eq!(decode_video_frame(&encode_video_frame(&f)).unwrap(), f);
    }

    #[test]
    fn control_roundtrips() {
        let cases = vec![
            ControlMsg::Touch {
                action: TouchAction::Move,
                pointer_id: 7,
                x: 10,
                y: 20,
                display_w: 1080,
                display_h: 2400,
                pressure_permille: 500,
            },
            ControlMsg::Key {
                android_keycode: 29,
                down: true,
                meta_state: 0x10002,
            },
            ControlMsg::Scroll {
                x: 1,
                y: 2,
                display_w: 3,
                display_h: 4,
                delta_x_milli: -120,
                delta_y_milli: 1000,
            },
            ControlMsg::Text("héllo→🚀".into()),
            ControlMsg::AndroidKey(android_key::HOME),
            ControlMsg::ClipboardSet("clip".into()),
            ControlMsg::RequestKeyFrame,
            ControlMsg::Ping(12345),
            ControlMsg::SetCaptureSize {
                max_size: 1280,
                fps: 30,
            },
        ];
        for c in cases {
            let (k, p) = encode_control(&c);
            assert_eq!(decode_control(k, &p).unwrap(), c);
        }
    }

    #[test]
    fn server_msg_roundtrip() {
        let m = ServerMsg::DeviceInfo {
            model: "Pixel".into(),
            api: 35,
            width: 1080,
            height: 2400,
        };
        let (k, p) = encode_server_msg(&m);
        assert_eq!(decode_server_msg(k, &p).unwrap(), m);
    }

    #[test]
    fn truncated_and_malformed_rejected() {
        assert!(matches!(
            decode_video_config(&[PROTOCOL_VERSION, 1, 0]),
            Err(ProtocolError::Truncated)
        ));
        assert!(matches!(
            decode_video_config(&[9, 1, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1]),
            Err(ProtocolError::VersionMismatch(9))
        ));
        // Device-announced dimensions are untrusted: zero and absurd sizes
        // must be rejected before they drive frame allocations (F2).
        for (w, h) in [(0u16, 1080u16), (1920, 0), (65535, 65535), (8192, 8192)] {
            let bad = encode_video_config(&VideoConfig {
                version: PROTOCOL_VERSION,
                codec: Codec::H264,
                width: w,
                height: h,
                fps: 60,
                bitrate: 8_000_000,
            });
            assert!(matches!(
                decode_video_config(&bad),
                Err(ProtocolError::InvalidDimensions(..))
            ));
        }
        // 8K landscape (and the same total pixels in portrait) still passes.
        for (w, h) in [(7680u16, 4320u16), (4320, 7680), (1920, 1080)] {
            let good = encode_video_config(&VideoConfig {
                version: PROTOCOL_VERSION,
                codec: Codec::H264,
                width: w,
                height: h,
                fps: 60,
                bitrate: 8_000_000,
            });
            assert!(decode_video_config(&good).is_ok());
        }
        assert!(matches!(
            decode_control(KIND_TOUCH, &[9, 0, 0]),
            Err(ProtocolError::InvalidTouchAction(9))
        ));
        assert!(matches!(
            decode_control(0x7f, &[]),
            Err(ProtocolError::UnknownKind(0x7f))
        ));
        assert!(decode_video_frame(&[0u8; 16]).is_err());
        // v1 frames (8-byte header) and unknown flag bits are rejected
        assert!(decode_video_frame(&[0u8; 9]).is_err());
        assert!(decode_video_frame(&[0u8; 16]).is_err());
        let mut bad_flags = encode_video_frame(&VideoFrame {
            capture_ns: 1,
            encoded_ns: 2,
            keyframe: false,
            config: true,
            data: vec![],
        });
        bad_flags[16] = 0x80;
        assert!(decode_video_frame(&bad_flags).is_err());
        // invalid utf8 in text
        assert!(matches!(
            decode_control(KIND_TEXT, &[0xff, 0xfe]),
            Err(ProtocolError::InvalidUtf8)
        ));
        // trailing garbage
        assert!(decode_control(KIND_REQUEST_KEYFRAME, &[1]).is_err());
    }

    #[test]
    fn framing_stream_and_oversize() {
        let mut buf: Vec<u8> = Vec::new();
        write_frame(&mut buf, KIND_PING, &42u64.to_be_bytes()).unwrap();
        write_frame(&mut buf, KIND_TEXT, "hi".as_bytes()).unwrap();
        let mut cur = Cursor::new(buf);
        let (k1, p1) = read_frame(&mut cur).unwrap().unwrap();
        assert_eq!(
            (k1, decode_control(k1, &p1).unwrap()),
            (KIND_PING, ControlMsg::Ping(42))
        );
        let (k2, p2) = read_frame(&mut cur).unwrap().unwrap();
        assert_eq!(
            decode_control(k2, &p2).unwrap(),
            ControlMsg::Text("hi".into())
        );
        assert!(read_frame(&mut cur).unwrap().is_none());

        // oversize length header rejected without allocating payload
        let mut bad = vec![KIND_TEXT];
        bad.extend_from_slice(&(MAX_PAYLOAD as u32 + 1).to_be_bytes());
        let mut cur = Cursor::new(bad);
        assert!(matches!(
            read_frame(&mut cur),
            Err(ProtocolError::TooLarge(_))
        ));
        // truncated header
        let mut cur = Cursor::new(vec![KIND_TEXT, 0, 0]);
        assert!(matches!(
            read_frame(&mut cur),
            Err(ProtocolError::Truncated)
        ));
        // truncated payload
        let mut bad = vec![KIND_TEXT];
        bad.extend_from_slice(&5u32.to_be_bytes());
        bad.extend_from_slice(b"ab");
        let mut cur = Cursor::new(bad);
        assert!(read_frame(&mut cur).is_err());
    }
}
