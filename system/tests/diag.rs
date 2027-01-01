#![cfg(windows)]
use std::{os::windows::process::CommandExt, process::{Command, Stdio}};
const SCRIPT: &str = r#"Add-Type -Name W -Namespace N -MemberDefinition '[DllImport("kernel32.dll")] public static extern IntPtr GetConsoleWindow(); [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);'; $h=[N.W]::GetConsoleWindow(); "console=$h visible=$([N.W]::IsWindowVisible($h))""#;
#[test]
fn windows_of_children() {
    let ask = |quiet: bool| {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", SCRIPT]).stdin(Stdio::null()).stderr(Stdio::piped()).stdout(Stdio::piped());
        if quiet { stardust_system::process::own_group(&mut c); }
        let out = c.output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned() + String::from_utf8_lossy(&out.stderr).trim()
    };
    if let Ok(path) = std::env::var("DIAG_STAGE") {
        std::fs::write(path, format!("plain: {} / own_group: {}", ask(false), ask(true))).unwrap();
        return;
    }
    let file = std::env::temp_dir().join("diag-stage.txt");
    let status = Command::new(std::env::current_exe().unwrap()).arg("windows_of_children").env("DIAG_STAGE", &file)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x8 | 0x200).status().unwrap();
    println!("DIAG console {status} {}", std::fs::read_to_string(file).unwrap());
}
