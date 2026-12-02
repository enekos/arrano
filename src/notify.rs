use std::process::{Command, Stdio};
use std::thread;

pub fn desktop(title: String, body: String) {
    if std::env::var("ARRANO_NOTIFY")
        .map(|v| v == "0")
        .unwrap_or(false)
    {
        return;
    }
    thread::spawn(move || {
        let status = if cfg!(target_os = "macos") {
            Command::new("osascript")
                .args([
                    "-e",
                    "on run argv",
                    "-e",
                    "display notification (item 2 of argv) with title (item 1 of argv)",
                    "-e",
                    "end run",
                    "--",
                    &title,
                    &body,
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
        } else {
            Command::new("notify-send")
                .args([&title, &body])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
        };
        drop(status);
    });
}
