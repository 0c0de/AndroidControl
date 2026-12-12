//! Incrusta el icono de Android Control en el .exe (solo Windows).
//! Fuente: img/icons/icon.ico (regenerar con scripts/make-icon.py).

fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../img/icons/icon.ico");
        res.compile()
            .expect("winresource: no se pudo incrustar el icono");
    }
    println!("cargo:rerun-if-changed=../../img/icons/icon.ico");
}
