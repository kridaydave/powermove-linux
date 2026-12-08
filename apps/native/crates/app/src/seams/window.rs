//! Window identity and shell-window operations passed across platform seams.
//! The object inside [`WindowRef`] is platform owned; product code compares and
//! passes the reference but never unwraps it.

use gpui::{App, Bounds, Pixels, Point, Size, px};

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
    /// Linux shell windows are identified by their GPUI window id. Tests may
    /// construct this value directly; production receives it from the shell.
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

/// Identity of a modal owned by a shell window.
///
/// The value is intentionally opaque: C07 only reports presence/identity while
/// the modal seam owns reservation and presentation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModalId(pub u64);

/// Frame and mode of a shell window in GPUI pixel geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowGeometry {
    pub frame: Bounds<Pixels>,
    pub fullscreen: bool,
}

impl WindowGeometry {
    pub fn windowed(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            frame: Bounds {
                origin: Point {
                    x: px(x as f32),
                    y: px(y as f32),
                },
                size: Size {
                    width: px(width as f32),
                    height: px(height as f32),
                },
            },
            fullscreen: false,
        }
    }
}

/// OS-level tab capabilities. Linux's `os_tab_groups` is false; product code
/// must not infer or imitate a native tab group there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellWindowCapabilities {
    pub os_tab_groups: bool,
}

/// State of a native tab group when the platform supports one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabGroupState {
    pub window_count: usize,
    pub selected_index: usize,
    pub bar_visible: bool,
    /// Key of the group's leading shell window when this is a non-leading tab.
    pub leader: Option<u64>,
}

/// Product-facing operations available on a shell window.
///
/// Implementations adapt GPUI/AppKit only. They deliberately do not encode
/// project/session close policy: close intents still flow through routing.
pub trait ShellWindow {
    fn window_ref(&self) -> WindowRef;
    fn key(&self) -> u64 {
        self.window_ref().key()
    }
    fn capabilities(&self) -> ShellWindowCapabilities;
    fn geometry(&self) -> WindowGeometry;
    fn frame(&self) -> Bounds<Pixels> {
        self.geometry().frame
    }
    fn title(&self) -> String;
    fn set_title(&mut self, title: &str, subtitle: Option<&str>);
    fn is_key(&self) -> bool;
    fn is_visible(&self) -> bool;
    fn scale_factor(&self) -> f32;
    fn activate(&self, cx: &mut App);
    fn request_close(&self, cx: &mut App);
    /// `None` means the platform has no native tab group. On Linux this is a
    /// capability report, not a claim that the window is a one-item tab group.
    fn tab_group(&self) -> Option<TabGroupState>;
    /// Current top modal identity, when one is attached or reserved.
    fn top_modal(&self) -> Option<ModalId>;
}

#[cfg(target_os = "macos")]
impl ShellWindow for pm_shell::Host {
    fn window_ref(&self) -> WindowRef {
        WindowRef::from_ns_window(&self.window)
    }

    fn capabilities(&self) -> ShellWindowCapabilities {
        ShellWindowCapabilities {
            os_tab_groups: true,
        }
    }

    fn geometry(&self) -> WindowGeometry {
        let frame = self.frame();
        WindowGeometry {
            frame: Bounds {
                origin: Point {
                    x: px(frame[0] as f32),
                    y: px(frame[1] as f32),
                },
                size: Size {
                    width: px(frame[2] as f32),
                    height: px(frame[3] as f32),
                },
            },
            fullscreen: self.is_fullscreen(),
        }
    }

    fn title(&self) -> String {
        self.window.title().to_string()
    }

    fn set_title(&mut self, title: &str, subtitle: Option<&str>) {
        self.window
            .setTitle(&objc2_foundation::NSString::from_str(title));
        if let Some(subtitle) = subtitle {
            self.window
                .setSubtitle(&objc2_foundation::NSString::from_str(subtitle));
        }
    }

    fn is_key(&self) -> bool {
        self.is_key()
    }

    fn is_visible(&self) -> bool {
        pm_shell::window_shown(&self.window)
    }

    fn scale_factor(&self) -> f32 {
        self.window.backingScaleFactor() as f32
    }

    fn activate(&self, _: &mut App) {
        pm_shell::show_in_tab_group(&self.window);
    }

    fn request_close(&self, _: &mut App) {
        pm_shell::request_close(&self.window);
    }

    fn tab_group(&self) -> Option<TabGroupState> {
        let windows = self
            .window
            .tabbedWindows()
            .map(|windows| windows.to_vec())
            .filter(|windows| !windows.is_empty())
            .unwrap_or_else(|| vec![self.window.clone()]);
        let group = self.window.tabGroup();
        let selected_number = group
            .as_ref()
            .and_then(|group| group.selectedWindow())
            .map(|window| window.windowNumber())
            .unwrap_or_else(|| self.window.windowNumber());
        let selected_index = windows
            .iter()
            .position(|window| window.windowNumber() == selected_number)
            .unwrap_or(0);
        let leader = windows.first().and_then(|first| {
            (first.windowNumber() != self.window.windowNumber())
                .then(|| objc2::rc::Retained::as_ptr(first) as usize as u64)
        });
        Some(TabGroupState {
            window_count: windows.len(),
            selected_index,
            bar_visible: group.as_ref().is_some_and(|group| group.isTabBarVisible()),
            leader,
        })
    }

    fn top_modal(&self) -> Option<ModalId> {
        self.window
            .attachedSheet()
            .map(|sheet| ModalId(objc2::rc::Retained::as_ptr(&sheet) as usize as u64))
    }
}

#[cfg(not(target_os = "macos"))]
impl ShellWindow for pm_shell::Host {
    fn window_ref(&self) -> WindowRef {
        WindowRef::new(self.window_id().unwrap_or(0))
    }

    fn capabilities(&self) -> ShellWindowCapabilities {
        ShellWindowCapabilities {
            os_tab_groups: false,
        }
    }

    fn geometry(&self) -> WindowGeometry {
        let frame = self.frame();
        WindowGeometry {
            frame: Bounds {
                origin: Point {
                    x: px(frame[0] as f32),
                    y: px(frame[1] as f32),
                },
                size: Size {
                    width: px(frame[2] as f32),
                    height: px(frame[3] as f32),
                },
            },
            fullscreen: self.is_fullscreen(),
        }
    }

    fn title(&self) -> String {
        self.shown_project_name().unwrap_or_default()
    }

    fn set_title(&mut self, title: &str, subtitle: Option<&str>) {
        self.set_document_metadata(title, subtitle.unwrap_or(""), false, None);
    }

    fn is_key(&self) -> bool {
        self.is_key()
    }

    fn is_visible(&self) -> bool {
        self.window_id().is_some()
    }

    fn scale_factor(&self) -> f32 {
        self.scale_factor()
    }

    fn activate(&self, cx: &mut App) {
        self.activate_window(cx);
    }

    fn request_close(&self, _: &mut App) {
        self.request_close();
    }

    fn tab_group(&self) -> Option<TabGroupState> {
        None
    }

    fn top_modal(&self) -> Option<ModalId> {
        None
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct FakeShellWindow {
        id: u64,
        frame: WindowGeometry,
        title: String,
        activated: std::rc::Rc<std::cell::Cell<bool>>,
        close_requested: std::rc::Rc<std::cell::Cell<bool>>,
    }

    impl ShellWindow for FakeShellWindow {
        fn window_ref(&self) -> WindowRef {
            WindowRef::new(self.id)
        }
        fn capabilities(&self) -> ShellWindowCapabilities {
            ShellWindowCapabilities {
                os_tab_groups: false,
            }
        }
        fn geometry(&self) -> WindowGeometry {
            self.frame
        }
        fn title(&self) -> String {
            self.title.clone()
        }
        fn set_title(&mut self, title: &str, _: Option<&str>) {
            self.title = title.to_owned();
        }
        fn is_key(&self) -> bool {
            true
        }
        fn is_visible(&self) -> bool {
            true
        }
        fn scale_factor(&self) -> f32 {
            1.
        }
        fn activate(&self, _: &mut App) {
            self.activated.set(true);
        }
        fn request_close(&self, _: &mut App) {
            self.close_requested.set(true);
        }
        fn tab_group(&self) -> Option<TabGroupState> {
            None
        }
        fn top_modal(&self) -> Option<ModalId> {
            None
        }
    }

    #[gpui::test]
    fn fake_shell_window_exercises_the_headless_contract(cx: &mut gpui::TestAppContext) {
        let activated = std::rc::Rc::new(std::cell::Cell::new(false));
        let close_requested = std::rc::Rc::new(std::cell::Cell::new(false));
        let window = FakeShellWindow {
            id: 41,
            frame: WindowGeometry::windowed(10., 20., 640., 480.),
            title: "Project".into(),
            activated: activated.clone(),
            close_requested: close_requested.clone(),
        };
        assert_eq!(window.window_ref().key(), 41);
        assert!(!window.capabilities().os_tab_groups);
        assert_eq!(window.tab_group(), None);
        assert_eq!(window.geometry().frame.size.width, px(640.));
        cx.update(|cx| {
            window.activate(cx);
            window.request_close(cx);
        });
        assert!(activated.get());
        assert!(close_requested.get());
    }
}
