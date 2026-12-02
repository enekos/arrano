use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn on_path(binary: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let path = dir.join(binary);
            path.is_file() && Path::new(&path).is_absolute()
        })
    })
}

fn write_to(command: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {command}: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("clipboard stdin unavailable")?
        .write_all(text.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{command}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub fn copy(text: &str) -> Result<(), String> {
    let candidates: Vec<(&str, Vec<&str>)> = if cfg!(target_os = "macos") {
        vec![("pbcopy", Vec::new())]
    } else if cfg!(target_os = "windows") {
        vec![("clip.exe", Vec::new())]
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        vec![
            ("wl-copy", Vec::new()),
            ("xclip", vec!["-selection", "clipboard"]),
            ("xsel", vec!["--clipboard", "--input"]),
        ]
    } else {
        vec![
            ("xclip", vec!["-selection", "clipboard"]),
            ("xsel", vec!["--clipboard", "--input"]),
            ("wl-copy", Vec::new()),
        ]
    };
    for (command, args) in candidates {
        if on_path(command) {
            return write_to(command, &args, text);
        }
    }
    Err("no clipboard tool found (install wl-copy, xclip, or xsel)".into())
}
