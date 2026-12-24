//! GPUI enlaza con `libxkbcommon-x11.so`, que solo trae el paquete `-dev`. Si falta pero está
//! la biblioteca de ejecución, se enlaza con ella para no exigir permisos de administrador.

use std::{env, fs, os::unix::fs::symlink, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let dirs = ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"].map(Path::new);
    if dirs.iter().any(|d| d.join("libxkbcommon-x11.so").exists()) {
        return;
    }
    let Some(lib) = dirs.iter().map(|d| d.join("libxkbcommon-x11.so.0")).find(|p| p.exists())
    else {
        return;
    };
    let out = env::var("OUT_DIR").expect("cargo define OUT_DIR");
    let link = Path::new(&out).join("libxkbcommon-x11.so");
    let _ = fs::remove_file(&link);
    symlink(lib, link).expect("no se pudo enlazar libxkbcommon-x11");
    println!("cargo:rustc-link-search=native={out}");
}
