#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(not(target_os = "android"))]
mod web_ui;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod windows_clipboard;

#[cfg(not(target_os = "android"))]
fn main() -> anyhow::Result<()> {
    desktop::run()
}

#[cfg(target_os = "android")]
fn main() {}
