use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Opts {
    pub serial: Option<String>,
    pub decoder_ffmpeg: bool,
    pub inject_swipes: bool,
    pub stats: bool,
    pub sharpen: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
    pub color_file: Option<PathBuf>,
    pub keyframe_interval: u16,
    pub enc_variant: u16,
    pub max_size: u16,
    pub fps: u16,
    pub bitrate: u32,
    pub codec: ac_protocol::Codec,
    pub port: u16,
    pub demo: bool,
    pub demo_width: u16,
    pub demo_height: u16,
    pub no_hw_decode: bool,
    pub record: Option<PathBuf>,
    pub bench_seconds: u64,
    pub server_dex: Option<PathBuf>,
    pub reconnect: bool,
    pub wifi: bool,
    pub host: Option<String>,
    pub help: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            serial: None,
            decoder_ffmpeg: false,
            inject_swipes: false,
            stats: false,
            sharpen: 0.35,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            gamma: 1.0,
            color_file: None,
            keyframe_interval: 10,
            enc_variant: 2,
            max_size: 1920,
            fps: 60,
            bitrate: 8_000_000,
            codec: ac_protocol::Codec::H264,
            port: 27183,
            demo: false,
            demo_width: 1280,
            demo_height: 720,
            no_hw_decode: false,
            record: None,
            bench_seconds: 0,
            server_dex: None,
            reconnect: true,
            wifi: false,
            host: None,
            help: false,
        }
    }
}

pub fn usage() -> &'static str {
    "Android Control - Android screen mirror & control\n\
     \nUSAGE:\n  ac [OPTIONS]\n\n\
     --serial S/-s S      device serial (default: the only authorized device)\n\
     --max-size N         max capture dimension, 0=source size (default 1920)\n\
     --fps N              capture frame rate (default 60)\n\
     --bitrate N          video bitrate, e.g. 8M, 12000K, 8000000 (default 8M)\n\
     --video-codec C      h264|h265|av1 (default h264)\n\
     --port N             local forwarded TCP port (default 27183)\n\
     --record FILE        record Annex-B stream to FILE while mirroring\n\
     --no-hw-decode       force software decoding\n\
     --ffmpeg-decoder     use the ffmpeg subprocess decoder instead of the in-process one\n\
     --inject-swipes/--stats\n\
         bench: injects swipes (default off); --stats shows latency in the window title\n\
     --sharpen N          GPU sharpening amount 0.0..1.0 (default 0.35)\n\
     --keyframe-interval N encoder keyframe interval in seconds (default 10)\n\
     --no-reconnect       exit on disconnect instead of reconnecting\n\
     --wifi               switch device to TCP/IP (adb tcpip) and connect by IP\n\
     --host IP[:PORT]     connect directly to a device already on TCP/IP\n\
     --server-dex PATH    path to ac-server.dex (default: ./server/build/)\n\
     --demo               synthetic test pattern, no device needed\n\
     --demo-size WxH      demo size (default 1280x720)\n\
     --bench N            headless benchmark for N seconds, then exit\n\
     -h, --help           this help\n\
     \nShortcuts: right-click=Back, middle-click/Home, Alt+H=Home, Alt+B=Back,\n\
     Alt+S=Recents, Alt+N=Notifications, Alt+Up/Down=Volume, F11=fullscreen.\n\
     Drag & drop: files are pushed to /sdcard/Download, APKs are installed."
}

fn parse_num(v: &str) -> Result<u32, String> {
    let v = v.trim();
    if let Some(n) = v.strip_suffix(['M', 'm']) {
        n.parse::<u32>()
            .map(|x| x * 1_000_000)
            .map_err(|_| format!("bad bitrate {v}"))
    } else if let Some(n) = v.strip_suffix(['K', 'k']) {
        n.parse::<u32>()
            .map(|x| x * 1_000)
            .map_err(|_| format!("bad bitrate {v}"))
    } else {
        v.parse::<u32>().map_err(|_| format!("bad number {v}"))
    }
}

pub fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let (key, inline_val): (&str, Option<String>) = match a.split_once('=') {
            Some((k, v)) => (k, Some(v.to_string())),
            None => (a.as_str(), None),
        };
        let take = |i: &mut usize| -> Result<String, String> {
            if let Some(v) = &inline_val {
                Ok(v.clone())
            } else {
                *i += 1;
                args.get(*i)
                    .cloned()
                    .ok_or_else(|| format!("missing value for {a}"))
            }
        };
        match key {
            "-h" | "--help" | "-help" => o.help = true,
            "-s" | "--serial" => o.serial = Some(take(&mut i)?),
            "--max-size" => {
                o.max_size = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --max-size".to_string())?
            }
            "--fps" => o.fps = take(&mut i)?.parse().map_err(|_| "bad --fps".to_string())?,
            "--bitrate" => o.bitrate = parse_num(&take(&mut i)?)?,
            "--video-codec" => {
                o.codec = match take(&mut i)?.to_ascii_lowercase().as_str() {
                    "h264" | "avc" => ac_protocol::Codec::H264,
                    "h265" | "hevc" => ac_protocol::Codec::H265,
                    "av1" => ac_protocol::Codec::Av1,
                    other => return Err(format!("unknown codec {other} (h264|h265|av1)")),
                }
            }
            "--port" => {
                o.port = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --port".to_string())?
            }
            "--record" => o.record = Some(PathBuf::from(take(&mut i)?)),
            "--demo" => o.demo = true,
            "--demo-size" => {
                let s = take(&mut i)?;
                let (w, h) = s.split_once('x').ok_or("bad --demo-size, expected WxH")?;
                o.demo_width = w.parse().map_err(|_| "bad demo width")?;
                o.demo_height = h.parse().map_err(|_| "bad demo height")?;
            }
            "--bench" => {
                o.bench_seconds = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --bench".to_string())?
            }
            "--server-dex" => o.server_dex = Some(PathBuf::from(take(&mut i)?)),
            "--no-hw-decode" => o.no_hw_decode = true,
            "--ffmpeg-decoder" => o.decoder_ffmpeg = true,
            "--inject-swipes" => o.inject_swipes = true,
            "--stats" => o.stats = true,
            "--color-file" => o.color_file = Some(PathBuf::from(take(&mut i)?)),
            "--brightness" => {
                o.brightness = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --brightness".to_string())?
            }
            "--contrast" => {
                o.contrast = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --contrast".to_string())?
            }
            "--saturation" => {
                o.saturation = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --saturation".to_string())?
            }
            "--gamma" => {
                o.gamma = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --gamma".to_string())?
            }
            "--sharpen" => {
                o.sharpen = take(&mut i)?
                    .parse::<f32>()
                    .map_err(|_| "bad --sharpen (0.0..1.0)".to_string())?
                    .clamp(0.0, 1.0)
            }
            "--keyframe-interval" => {
                o.keyframe_interval = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --keyframe-interval".to_string())?
            }
            "--enc-variant" => {
                o.enc_variant = take(&mut i)?
                    .parse()
                    .map_err(|_| "bad --enc-variant".to_string())?
            }
            "--no-reconnect" => o.reconnect = false,
            "--wifi" => o.wifi = true,
            "--host" => o.host = Some(take(&mut i)?),
            other => return Err(format!("unknown option {other}")),
        }
        i += 1;
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_forms() {
        let o = parse(&[
            "--fps=120".into(),
            "--bitrate".into(),
            "16M".into(),
            "-s".into(),
            "abc".into(),
        ])
        .unwrap();
        assert_eq!(o.fps, 120);
        assert_eq!(o.bitrate, 16_000_000);
        assert_eq!(o.serial.as_deref(), Some("abc"));
        assert!(parse(&["--bogus".into()]).is_err());
        assert!(parse(&["--fps".into()]).is_err());
        assert_eq!(parse_num("12000K").unwrap(), 12_000_000);
    }
}
