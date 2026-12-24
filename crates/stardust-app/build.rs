//! Genera las constantes de diseño y resuelve el enlace con `libxkbcommon-x11`.

use std::{env, fmt::Write, fs, os::unix::fs::symlink, path::Path};

use serde_json::Value;

const TOKENS: &str = "../../docs/prototype/stardust.tokens.json";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={TOKENS}");
    let out = env::var("OUT_DIR").expect("cargo define OUT_DIR");
    let json = fs::read_to_string(TOKENS).expect("no se pueden leer los tokens");
    let json: Value = serde_json::from_str(&json).expect("los tokens no son JSON válido");
    let mut code = String::new();
    for group in ["color", "typography", "radius", "layout"] {
        constants(&mut code, group, &json[group]);
    }
    fs::write(Path::new(&out).join("tokens.rs"), code).expect("no se pueden escribir los tokens");
    link_xkbcommon(&out);
}

/// Una constante por hoja: `color.surface.void` pasa a ser `COLOR_SURFACE_VOID`.
fn constants(code: &mut String, path: &str, value: &Value) {
    let name = || {
        let mut name = String::new();
        for c in path.chars() {
            if c.is_uppercase() {
                name.push('_');
            }
            name.push(if c == '.' { '_' } else { c.to_ascii_uppercase() });
        }
        name
    };
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                constants(code, &format!("{path}.{key}"), value);
            }
        }
        Value::Number(n) => {
            let n = n.as_f64().expect("número finito");
            writeln!(code, "pub const {}: f32 = {n:?};", name()).unwrap();
        }
        Value::String(s) if path.starts_with("color.") => {
            let [r, g, b, a] = color(s).unwrap_or_else(|| panic!("color no válido en {path}: {s}"));
            writeln!(
                code,
                "pub const {}: Rgba = Rgba {{ r: {r:?}, g: {g:?}, b: {b:?}, a: {a:?} }};",
                name()
            )
            .unwrap();
        }
        Value::String(s) => match s.strip_suffix("px").and_then(|n| n.parse::<f32>().ok()) {
            Some(n) => writeln!(code, "pub const {}: f32 = {n:?};", name()).unwrap(),
            None => writeln!(code, "pub const {}: &str = {s:?};", name()).unwrap(),
        },
        _ => panic!("token no admitido en {path}"),
    }
}

/// Acepta `#rrggbb` y `rgba(r, g, b, a)`.
fn color(s: &str) -> Option<[f32; 4]> {
    if let Some(hex) = s.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6)?;
        let channel = |shift: u32| ((n >> shift) & 0xff) as f32 / 255.;
        return Some([channel(16), channel(8), channel(0), 1.]);
    }
    let parts = s.strip_prefix("rgba(")?.strip_suffix(')')?.split(',');
    let parts: Vec<f32> = parts.map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    let [r, g, b, a] = parts[..] else { return None };
    Some([r / 255., g / 255., b / 255., a])
}

/// GPUI enlaza con `libxkbcommon-x11.so`, que solo trae el paquete `-dev`. Si falta pero está
/// la biblioteca de ejecución, se enlaza con ella para no exigir permisos de administrador.
fn link_xkbcommon(out: &str) {
    let dirs = ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"].map(Path::new);
    if dirs.iter().any(|d| d.join("libxkbcommon-x11.so").exists()) {
        return;
    }
    let Some(lib) = dirs.iter().map(|d| d.join("libxkbcommon-x11.so.0")).find(|p| p.exists())
    else {
        return;
    };
    let link = Path::new(out).join("libxkbcommon-x11.so");
    let _ = fs::remove_file(&link);
    symlink(lib, link).expect("no se pudo enlazar libxkbcommon-x11");
    println!("cargo:rustc-link-search=native={out}");
}
