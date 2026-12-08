//! Window identity passed across platform seams. The object inside is platform
//! owned; product code compares and passes the reference but never unwraps it.

#[cfg(target_os = "macos")]
mod platform {
    use objc2::rc::Retained;
    use objc2_app_kit::NSWindow;
    use std::hash::{Hash, Hasher};

    #[derive(Clone)]
    pub struct WindowRefImpl(pub Retained<NSWindow>);

    impl WindowRefImpl {
        pub fn key(&self) -> u64 {
            Retained::as_ptr(&self.0) as usize as u64
        }
    }
    impl PartialEq for WindowRefImpl {
        fn eq(&self, other: &Self) -> bool {
            Retained::as_ptr(&self.0) == Retained::as_ptr(&other.0)
        }
    }
    impl Eq for WindowRefImpl {}
    impl Hash for WindowRefImpl {
        fn hash<H: Hasher>(&self, state: &mut H) {
            (Retained::as_ptr(&self.0) as usize).hash(state);
        }
    }
    impl std::fmt::Debug for WindowRefImpl {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_tuple("WindowRefImpl").field(&self.key()).finish()
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct WindowRefImpl(pub u64);

    impl WindowRefImpl {
        pub fn key(&self) -> u64 {
            self.0
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WindowRef(platform::WindowRefImpl);

impl WindowRef {
    /// A stable comparison key for logs and tests. It is not a window handle.
    pub fn key(&self) -> u64 {
        self.0.key()
    }
}

#[cfg(not(target_os = "macos"))]
impl WindowRef {
    pub fn new(key: u64) -> Self {
        Self(platform::WindowRefImpl(key))
    }
}

#[cfg(target_os = "macos")]
impl WindowRef {
    pub(crate) fn from_ns_window(window: &objc2_app_kit::NSWindow) -> Self {
        Self(platform::WindowRefImpl(objc2::Message::retain(window)))
    }
    pub(crate) fn ns_window(&self) -> &objc2_app_kit::NSWindow {
        &(self.0).0
    }
}
