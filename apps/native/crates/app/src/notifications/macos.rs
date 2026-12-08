//! macOS notification presenter over UNUserNotificationCenter. Behavior is
//! the desktop implementation moved behind the portable notifications seam.

use crate::session::Controller;
use block2::RcBlock;
use gpui::*;
use objc2::{
    AnyThread, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use pm_services::{
    Result as ServiceResult,
    surface_backing::authorization::{Authorization, CompletionNotice},
};
use std::sync::atomic::{AtomicU8, Ordering};

/// The bundled sound, played by the notification itself so Focus applies.
const SOUND: &str = "little-victory-deep.wav";

/// Last known authorization, written from the center's callbacks.
static STATUS: AtomicU8 = AtomicU8::new(0);

fn encode(a: Authorization) -> u8 {
    match a {
        Authorization::NotDetermined => 0,
        Authorization::Authorized => 1,
        Authorization::Provisional => 2,
        Authorization::Denied => 3,
        _ => 4,
    }
}
fn current_status() -> Authorization {
    match STATUS.load(Ordering::Acquire) {
        0 => Authorization::NotDetermined,
        1 => Authorization::Authorized,
        2 => Authorization::Provisional,
        3 => Authorization::Denied,
        _ => Authorization::Unavailable,
    }
}

pub(super) fn frontmost(_cx: &App) -> bool {
    objc2::MainThreadMarker::new()
        .is_some_and(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).isActive())
}
fn controller(window: u64, cx: &App) -> Option<Entity<Controller>> {
    crate::entry::editor(window, cx)
}
pub(super) fn agent_visible(window: u64, cx: &App) -> bool {
    controller(window, cx).is_some_and(|c| c.read(cx).builtins.windows.contains_key("agent"))
}

pub(super) fn activate_notice_window(notice: &CompletionNotice, cx: &mut App) {
    let Some(window) = notice.window_id.parse::<u64>().ok() else {
        return;
    };
    let Some(editor) = controller(window, cx) else {
        return;
    };
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find(|w| w.window_id().as_u64() == window)
    {
        let _ = handle.update(cx, |_, w, cx| {
            w.activate();
            editor.update(cx, |v, cx| {
                if !v.builtins.windows.contains_key("agent") {
                    v.show_builtin("agent", w, cx);
                }
            });
        });
    }
}

pub(super) struct Center {
    center: Retained<UNUserNotificationCenter>,
    _delegate: Retained<Delegate>,
}
impl Center {
    /// None outside an app bundle, where the center aborts the process.
    pub(super) fn new() -> Option<Self> {
        objc2_foundation::NSBundle::mainBundle().bundleIdentifier()?;
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate = Delegate::new();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some(Self {
            center,
            _delegate: delegate,
        })
    }
    pub(super) fn status(&self) -> Authorization {
        current_status()
    }
    pub(super) fn refresh(&self) {
        let done = RcBlock::new(|settings: std::ptr::NonNull<UNNotificationSettings>| {
            let settings = unsafe { settings.as_ref() };
            let status = match settings.authorizationStatus() {
                UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Ephemeral => {
                    Authorization::Authorized
                }
                UNAuthorizationStatus::Provisional => Authorization::Provisional,
                UNAuthorizationStatus::Denied => Authorization::Denied,
                _ => Authorization::NotDetermined,
            };
            STATUS.store(encode(status), Ordering::Release);
            pm_builtins::set_notification_status(status);
        });
        self.center
            .getNotificationSettingsWithCompletionHandler(&done);
    }
    pub(super) fn request(&self) {
        let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
            let status = if !error.is_null() {
                Authorization::Unavailable
            } else if granted.as_bool() {
                Authorization::Authorized
            } else {
                Authorization::Denied
            };
            STATUS.store(encode(status), Ordering::Release);
            pm_builtins::set_notification_status(status);
        });
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &done,
            );
    }
    /// UNUserNotificationCenter queues the request in-process; there is no
    /// synchronous acknowledgement to wait for in this API.
    pub(super) fn deliver(&self, notice: &CompletionNotice) -> ServiceResult<()> {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.title));
        content.setBody(&NSString::from_str(&notice.body));
        let sound = UNNotificationSound::soundNamed(&NSString::from_str(SOUND));
        content.setSound(Some(&sound));
        // The thread is the identifier: a newer notice replaces the old one.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(notice.identifier()),
            &content,
            None,
        );
        self.center
            .addNotificationRequest_withCompletionHandler(&request, None);
        Ok(())
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PMNativeNotificationDelegate"]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &block2::DynBlock<dyn Fn()>,
        ) {
            let thread = response.notification().request().identifier().to_string();
            super::click(thread);
            completion.call(());
        }
        /// The policy already left out the frontmost-and-visible case; a
        /// notice that got here shows as a banner (the agent is hidden).
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }
    }
);
impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}
