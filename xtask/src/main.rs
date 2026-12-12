//! Launcher task: compila el programa y genera el instalador de Windows.
//!
//! Uso (desde la raíz del proyecto):
//!   cargo build-installer            # alias en .cargo/config.toml
//!   cargo run -p xtask -- dist       # equivalente
//!   cargo build-installer -Version 0.2.0 -SkipBuild
//!
//! Toda la lógica vive en `scripts/build-installer.ps1` (compila binarios y
//! dex, incluye adb —con descarga oficial si no está— y empaqueta con Inno
//! Setup); este binario solo lo lanza con la ruta absoluta y propaga el
//! código de salida, para que `cargo build-installer` funcione desde
//! cualquier subdirectorio sin depender del PATH.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask/ debe estar en la raíz del workspace")
        .to_path_buf();
    let script = root.join("scripts").join("build-installer.ps1");

    // Reenvía los argumentos al script; descarta el subcomando `dist` y un
    // posible `--` separador si llegaron hasta aquí.
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "dist") {
        args.remove(0);
    }
    if args.first().is_some_and(|a| a == "--") {
        args.remove(0);
    }

    let status = Command::new("powershell")
        .args(["-ExecutionPolicy", "Bypass", "-NoProfile", "-File"])
        .arg(&script)
        .args(&args)
        .status();
    match status {
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("xtask: no se pudo ejecutar powershell: {e}");
            std::process::exit(1);
        }
    }
}
