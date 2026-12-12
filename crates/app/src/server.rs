//! Deployment of the on-device server via adb (push dex + app_process).

use ac_adb::Adb;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Candidate dex locations: `server/build/ac-server.dex` under each base
/// directory and every ancestor of it. This makes the lookup work whether
/// the binary runs from `target/debug`, `target/release`, the project root,
/// or as a copied child of ac-gui from any working directory.
pub fn dex_candidates(bases: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in bases {
        for anc in base.ancestors() {
            out.push(anc.join("server").join("build").join("ac-server.dex"));
        }
    }
    out
}

pub fn find_server_dex(explicit: Option<&Path>) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Ok(p) = std::env::var("AC_SERVER_DEX") {
        candidates.push(PathBuf::from(p));
    }
    candidates.push(PathBuf::from("server/build/ac-server.dex"));
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bases.push(dir.to_path_buf());
        }
    }
    candidates.extend(dex_candidates(&bases));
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
         --max-size={} --fps={} --bitrate={} --video-codec={} \
         --keyframe-interval={} \
         --enc-variant={}",
        opts.max_size, opts.fps, opts.bitrate, codec, opts.keyframe_interval, opts.enc_variant
    );
    let mut adb_cmd = Command::new(&adb.exe);
    ac_adb::no_console_window(&mut adb_cmd);
    let child = adb_cmd
        .args(["-s", serial, "shell", &cmd])
        // stdin must stay OPEN (piped, held by the Child): with Stdio::null
        // some adbd versions (verified: ColorOS/Android 16) terminate the
        // shell session — and the server with it — as soon as stdin EOFs.
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("spawn adb server: {e}"))?;
    std::thread::sleep(std::time::Duration::from_millis(400));
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_walk_ancestors() {
        let bases = vec![PathBuf::from("/proj/target/debug")];
        let c = dex_candidates(&bases);
        assert!(c.contains(&PathBuf::from("/proj/server/build/ac-server.dex")));
        assert!(c.contains(&PathBuf::from("/proj/target/server/build/ac-server.dex")));
        assert!(c.contains(&PathBuf::from(
            "/proj/target/debug/server/build/ac-server.dex"
        )));
    }
}
