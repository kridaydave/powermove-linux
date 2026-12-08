//! The build version shown in Settings and written into project posters.

#[cfg(target_os = "macos")]
use objc2::Message;
#[cfg(target_os = "macos")]
use objc2_foundation::{NSBundle, NSString};

#[cfg(target_os = "macos")]
pub fn current_version() -> String {
    info_string("CFBundleShortVersionString").unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
}
#[cfg(not(target_os = "macos"))]
pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").into()
}
#[cfg(target_os = "macos")]
pub(crate) fn info_string(key: &str) -> Option<String> {
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str(key))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|v| v.to_string())
}
