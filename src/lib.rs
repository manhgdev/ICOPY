#[cfg(feature = "cloud")]
pub mod cloud;
#[cfg(feature = "continuity-experimental")]
pub mod continuity;
pub mod i18n;
pub mod lan;
pub mod direct_hotspot;
pub mod localsend;
pub mod protocol;
pub mod state;
pub mod web_share;

#[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
pub mod macos_continuity;

#[cfg(any(target_os = "ios", target_os = "macos"))]
pub mod apple_ffi;

#[cfg(target_os = "android")]
mod android;
