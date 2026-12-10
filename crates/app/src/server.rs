//! Deployment of the on-device server via adb (push dex + app_process).

use ac_adb::Adb;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub fn find_server_dex(explicit: Option<&Path>) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Ok(p) = std::env::var("AC_SERVER_DEX") {
        candidates.push(PathBuf::from(p));
    }
    candidates.push(PathBuf::from("server/build/ac-server.dex"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("server/build/ac-server.dex"));
            candidates.push(dir.join("../server/build/ac-server.dex"));
        }
    }
    for c in &candidates {
        if c.exists() {
            return Ok(c.clone());
        }
    }
    Err(format!(
        "ac-server.dex not found (looked in {:?}). Build it with scripts/build-server.ps1",
        candidates
    ))
}

/// Push dex and launch the server as a long-lived `adb shell app_process`
/// child (kept attached like scrcpy does: ending the adb session kills the
/// on-device process, so we never background it with `&`).
pub fn deploy_and_launch(
    adb: &Adb,
    serial: &str,
    dex: &Path,
    opts: &crate::cli::Opts,
) -> Result<Child, String> {
    adb.cleanup(serial, opts.port);
    adb.push(
        serial,
        dex.to_str().ok_or("dex path not utf-8")?,
        "/data/local/tmp/ac-server.dex",
    )
    .map_err(|e| e.to_string())?;
    let codec = match opts.codec {
        ac_protocol::Codec::H264 => "h264",
        ac_protocol::Codec::H265 => "h265",
        ac_protocol::Codec::Av1 => "av1",
    };
    let cmd = format!(
        "CLASSPATH=/data/local/tmp/ac-server.dex app_process /system/bin com.acserver.Main \
         --max-size={} --fps={} --bitrate={} --video-codec={}",
        opts.max_size, opts.fps, opts.bitrate, codec
    );
    let child = Command::new(&adb.exe)
        .args(["-s", serial, "shell", &cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("spawn adb server: {e}"))?;
    std::thread::sleep(std::time::Duration::from_millis(400));
    Ok(child)
}
