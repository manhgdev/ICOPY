pub mod continuity;
pub mod i18n;
pub mod lan;
pub mod protocol;
pub mod state;

#[cfg(target_os = "macos")]
pub mod macos_continuity;

#[cfg(target_os = "android")]
mod android;
