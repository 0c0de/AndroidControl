//! Thin, testable wrapper around the `adb` executable.
//! No ADB wire protocol reimplementation: the platform tool is authoritative.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    pub state: String,
    pub model: Option<String>,
}

#[derive(Debug)]
pub enum AdbError {
    NotFound(String),
    Command {
        args: Vec<String>,
        stderr: String,
        code: Option<i32>,
    },
    Io(std::io::Error),
    Parse(String),
}
impl std::fmt::Display for AdbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdbError::NotFound(p) => write!(f, "adb not found (looked in: {p})"),
            AdbError::Command { args, stderr, code } => {
                write!(
                    f,
                    "adb {:?} failed (code={code:?}): {}",
                    args,
                    stderr.trim()
                )
            }
            AdbError::Io(e) => write!(f, "io: {e}"),
            AdbError::Parse(m) => write!(f, "parse: {m}"),
        }
    }
}
impl std::error::Error for AdbError {}
impl From<std::io::Error> for AdbError {
    fn from(e: std::io::Error) -> Self {
        AdbError::Io(e)
    }
}

/// Keep console-subsystem children (`adb.exe`, `ffmpeg.exe`) from flashing a
/// console window when spawned by the GUI-subsystem apps (which have no
/// console of their own): Windows would otherwise allocate one per child.
/// Redirected stdio (pipes) still works with CREATE_NO_WINDOW.
pub fn no_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

pub fn find_adb() -> Result<PathBuf, AdbError> {
    let exe = if cfg!(windows) { "adb.exe" } else { "adb" };
    let mut searched = Vec::new();
    if let Ok(p) = std::env::var("ADB") {
        searched.push(p.clone());
        if PathBuf::from(&p).exists() {
            return Ok(PathBuf::from(p));
        }
    }
    // PATH lookup (spawn probe is cheap and correct on all platforms)
    let mut probe = Command::new(exe);
    no_console_window(&mut probe);
    if probe
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return Ok(PathBuf::from(exe));
    }
    searched.push(exe.to_string());
    for var in ["ANDROID_SDK_ROOT", "ANDROID_HOME"] {
        if let Ok(root) = std::env::var(var) {
            let p = PathBuf::from(root).join("platform-tools").join(exe);
            searched.push(p.display().to_string());
            if p.exists() {
                return Ok(p);
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("Android")
            .join("Sdk")
            .join("platform-tools")
            .join(exe);
        searched.push(p.display().to_string());
        if p.exists() {
            return Ok(p);
        }
    }
    Err(AdbError::NotFound(searched.join(", ")))
}

pub struct Adb {
    pub exe: PathBuf,
}

impl Adb {
    pub fn new() -> Result<Self, AdbError> {
        Ok(Self { exe: find_adb()? })
    }

    pub fn run(&self, args: &[&str]) -> Result<String, AdbError> {
        let mut cmd = Command::new(&self.exe);
        no_console_window(&mut cmd);
        let out: Output = cmd.args(args).output()?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(AdbError::Command {
                args: args.iter().map(|s| s.to_string()).collect(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                code: out.status.code(),
            })
        }
    }

    pub fn run_timeout(&self, args: &[&str], _timeout: Duration) -> Result<String, AdbError> {
        // std::process has no wait-timeout; adb commands here are short, and
        // long-running ones (app_process) are spawned detached instead.
        self.run(args)
    }

    pub fn devices(&self) -> Result<Vec<Device>, AdbError> {
        parse_devices(&self.run(&["devices", "-l"])?)
    }

    pub fn pick_device(&self, serial: Option<&str>) -> Result<Device, AdbError> {
        let devs = self.devices()?;
        if let Some(s) = serial {
            return devs
                .into_iter()
                .find(|d| d.serial == s)
                .ok_or_else(|| AdbError::Parse(format!("device {s} not found / not authorized")));
        }
        let ready: Vec<_> = devs.into_iter().filter(|d| d.state == "device").collect();
        match ready.len() {
            1 => Ok(ready.into_iter().next().unwrap()),
            0 => Err(AdbError::Parse(
                "no authorized device (check `adb devices`, USB debugging)".into(),
            )),
            _ => Err(AdbError::Parse("multiple devices; pass -s SERIAL".into())),
        }
    }

    pub fn shell(&self, serial: &str, cmd: &str) -> Result<String, AdbError> {
        self.run(&["-s", serial, "shell", cmd])
    }

    pub fn forward(&self, serial: &str, local_port: u16, remote: &str) -> Result<(), AdbError> {
        let spec = format!("tcp:{local_port}");
        self.run(&["-s", serial, "forward", &spec, remote])?;
        Ok(())
    }

    pub fn forward_remove(&self, serial: &str, local_port: u16) -> Result<(), AdbError> {
        let _ = self.run(&[
            "-s",
            serial,
            "forward",
            "--remove",
            &format!("tcp:{local_port}"),
        ]);
        Ok(())
    }

    pub fn push(&self, serial: &str, local: &str, remote: &str) -> Result<(), AdbError> {
        self.run(&["-s", serial, "push", local, remote])?;
        Ok(())
    }

    pub fn install(&self, serial: &str, apk: &str) -> Result<(), AdbError> {
        self.run(&["-s", serial, "install", "-r", apk])?;
        Ok(())
    }

    /// Switch device to TCP/IP mode (USB must be attached). Returns port.
    pub fn tcpip(&self, serial: &str, port: u16) -> Result<u16, AdbError> {
        let p = port.to_string();
        self.run(&["-s", serial, "tcpip", &p])?;
        Ok(port)
    }

    pub fn connect(&self, host_port: &str) -> Result<String, AdbError> {
        self.run(&["connect", host_port])
    }

    pub fn getprop(&self, serial: &str, prop: &str) -> Result<String, AdbError> {
        Ok(self
            .shell(serial, &format!("getprop {prop}"))?
            .trim()
            .to_string())
    }

    pub fn device_ip(&self, serial: &str) -> Result<Option<String>, AdbError> {
        let out = self.shell(
            serial,
            "ip -4 addr show wlan0 2>/dev/null || ip route get 8.8.8.8",
        )?;
        Ok(parse_first_ipv4(&out))
    }

    /// Kill any previous server instance and stale forwards for our ports.
    pub fn cleanup(&self, serial: &str, local_port: u16) {
        let _ = self.shell(serial, "pkill -f com.acserver.Main 2>/dev/null; true");
        let _ = self.forward_remove(serial, local_port);
        let _ = self.forward_remove(serial, local_port + 1);
    }
}

pub fn parse_devices(out: &str) -> Result<Vec<Device>, AdbError> {
    let mut v = Vec::new();
    for line in out.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('*') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let serial = match parts.next() {
            Some(s) => s.to_string(),
            None => continue,
        };
        let state = parts.next().unwrap_or("unknown").to_string();
        let mut model = None;
        for p in parts {
            if let Some(m) = p.strip_prefix("model:") {
                model = Some(m.replace('_', " "));
            }
        }
        v.push(Device {
            serial,
            state,
            model,
        });
    }
    Ok(v)
}

pub fn parse_first_ipv4(s: &str) -> Option<String> {
    for tok in s.split(|c: char| c.is_whitespace() || c == '/') {
        let parts: Vec<&str> = tok.split('.').collect();
        if parts.len() == 4
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.parse::<u8>().is_ok())
            && tok != "127.0.0.1"
        {
            return Some(tok.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_devices_states() {
        let out = "List of devices attached\n\
                   emulator-5554\tdevice product:sdk model:Medium_Phone device:emu64a\n\
                   9a1b2c\toffline\n\n";
        let d = parse_devices(out).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].serial, "emulator-5554");
        assert_eq!(d[0].state, "device");
        assert_eq!(d[0].model.as_deref(), Some("Medium Phone"));
        assert_eq!(d[1].state, "offline");
    }

    #[test]
    fn parse_ip() {
        assert_eq!(
            parse_first_ipv4("2: wlan0 inet 192.168.1.42/24 brd x").as_deref(),
            Some("192.168.1.42")
        );
        assert_eq!(parse_first_ipv4("127.0.0.1"), None);
    }
}
