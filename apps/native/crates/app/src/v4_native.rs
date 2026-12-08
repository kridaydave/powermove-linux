//! System menus for native surface controls. Tracking runs on a deferred main
//! turn; its result is enqueued back to the worker, never a synchronous JS call.
use gpui::{App, Window};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::{NSMenu, NSMenuItem, NSView};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use serde_json::Value;
use std::cell::Cell;
#[derive(Default)]
struct MenuState {
    selected: Cell<Option<usize>>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind=MainThreadOnly]
    #[name="PMV4MenuTarget"]
    #[ivars=MenuState]
    struct MenuTarget;
    unsafe impl NSObjectProtocol for MenuTarget {}
    impl MenuTarget{
        #[unsafe(method(choose:))]
        fn choose(&self,sender:&NSMenuItem){self.ivars().selected.set(Some(sender.tag() as usize));}
    }
);
#[cfg(test)]
thread_local! {
    static SHOWN: std::cell::RefCell<Vec<Value>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Tests: the items of the last system menu asked for in a headless window,
/// each its label ("" a separator) and whether it is checked.
#[cfg(test)]
pub fn last_menu() -> Vec<(String, bool)> {
    SHOWN.with(|shown| {
        shown
            .borrow()
            .iter()
            .map(|o| {
                let label = o.get("label").and_then(Value::as_str).unwrap_or_default();
                (
                    label.to_owned(),
                    o.get("checked") == Some(&Value::Bool(true)),
                )
            })
            .collect()
    })
}
pub(crate) use crate::v4_menu::children;
pub use crate::v4_menu::{Place, effect_options, menu_item};
pub fn menu(
    window: &mut Window,
    options: &[Value],
    cx: &mut App,
    choose: impl FnOnce(Option<usize>, &mut App) + 'static,
) {
    menu_at(window, options, Place::Pointer, cx, choose);
}
/// A system menu (NSMenu, Liquid Glass on macOS 26) at `place`; `choose`
/// gets the chosen item's preorder index, or None when it closed.
pub fn menu_at(
    window: &mut Window,
    options: &[Value],
    place: Place,
    cx: &mut App,
    choose: impl FnOnce(Option<usize>, &mut App) + 'static,
) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // A window with no AppKit view (a headless test's) shows no menu: it
    // closes unchosen.
    let Some(RawWindowHandle::AppKit(handle)) = HasWindowHandle::window_handle(window)
        .ok()
        .map(|h| h.as_raw())
    else {
        #[cfg(test)]
        SHOWN.with(|shown| *shown.borrow_mut() = options.to_vec());
        cx.defer(move |cx| choose(None, cx));
        return;
    };
    let view: Retained<NSView> =
        unsafe { Retained::retain(handle.ns_view.as_ptr().cast()).unwrap() };
    // An agent's panel action never leaves a menu on screen: its item is
    // chosen by label, or the menu closes and the agent gets its items.
    if let Some(ns_window) = view.window()
        && let Some(choice) =
            pm_shell::agent_menu::claim(&pm_shell::agent_menu_windows(&ns_window), options)
    {
        // After the caller's update returns, as a chosen row arrives.
        cx.defer(move |cx| choose(choice, cx));
        return;
    }
    let mtm = MainThreadMarker::new().unwrap();
    let target: Retained<MenuTarget> = unsafe {
        msg_send![
            super(MenuTarget::alloc(mtm).set_ivars(MenuState::default())),
            init
        ]
    };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    append_menu(&menu, options, &target, mtm, &mut 0);
    let point = match place {
        Place::Pointer => view.convertPoint_fromView(
            view.window()
                .map(|w| w.mouseLocationOutsideOfEventStream())
                .unwrap_or_default(),
            None,
        ),
        Place::Below(control) | Place::Above(control) => {
            let edge = |p: gpui::Pixels| f32::from(p) as f64;
            menu.setMinimumWidth(edge(control.size.width));
            // The system pull-down's distance from its control.
            let gap = pm_shell::scale().space.xs as f64;
            // The menu's top, from the window's top.
            let top = match place {
                Place::Above(_) => edge(control.top()) - gap - menu.size().height,
                _ => edge(control.bottom()) + gap,
            };
            let y = if view.isFlipped() {
                top
            } else {
                view.bounds().size.height - top
            };
            objc2_foundation::NSPoint::new(edge(control.left()), y)
        }
    };
    // Development builds: an on-screen review's menu (opened with
    // `review/pointer`, captured in the background) closes itself after
    // `PM_REVIEW_MENU_SECONDS`, so it never stays up over the owner's screen.
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("PM_REVIEW_MENU_SECONDS")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
    {
        let modes = objc2_foundation::NSArray::from_slice(&[unsafe {
            objc2_foundation::NSRunLoopCommonModes
        }]);
        let _: () = unsafe {
            msg_send![&menu, performSelector: sel!(cancelTracking), withObject: std::ptr::null::<AnyObject>(), afterDelay: seconds, inModes: &*modes]
        };
    }
    // Menu tracking runs a nested run loop that keeps draining the main queue.
    // A deferred effect would hold the app borrowed through it, and the first
    // task that touches the app would panic; a task holds no borrow.
    cx.spawn(async move |cx| {
        menu.popUpMenuPositioningItem_atLocation_inView(None, point, Some(&view));
        let selected = target.ivars().selected.get();
        cx.update(|cx| choose(selected, cx));
    })
    .detach();
}

fn append_menu(
    menu: &NSMenu,
    options: &[Value],
    target: &MenuTarget,
    mtm: MainThreadMarker,
    next: &mut usize,
) {
    use objc2_app_kit::{NSControlStateValueOff, NSControlStateValueOn};
    for option in options {
        let index = *next;
        *next += 1;
        if option.is_null() || option.get("separator") == Some(&Value::Bool(true)) {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        }
        // A section's title (the keyframe menu's "Keyframe"): no action.
        if option.get("header") == Some(&Value::Bool(true)) {
            let title =
                NSString::from_str(option.get("label").and_then(Value::as_str).unwrap_or(""));
            let item: Retained<NSMenuItem> =
                unsafe { msg_send![objc2::class!(NSMenuItem), sectionHeaderWithTitle: &*title] };
            menu.addItem(&item);
            continue;
        }
        let label = option
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| option.as_str())
            .unwrap_or("");
        let descendants = children(option);
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(label),
                if descendants.is_empty() {
                    Some(sel!(choose:))
                } else {
                    None
                },
                &NSString::new(),
            )
        };
        item.setTag(index as isize);
        item.setEnabled(
            option.get("disabled") != Some(&Value::Bool(true))
                && option.get("enabled") != Some(&Value::Bool(false)),
        );
        item.setState(if option.get("checked") == Some(&Value::Bool(true)) {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        if let Some(tooltip) = option.get("tooltip").and_then(Value::as_str) {
            item.setToolTip(Some(&NSString::from_str(tooltip)));
        }
        // The key the menu bar shows for the row's command.
        if let Some((key, flags)) = option
            .get("id")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .and_then(pm_shell::menu::chord_for)
            .map(|chord| pm_shell::menu::accelerator(&chord))
        {
            item.setKeyEquivalent(&NSString::from_str(&key));
            item.setKeyEquivalentModifierMask(objc2_app_kit::NSEventModifierFlags(flags as _));
        }
        unsafe {
            item.setTarget(Some(target));
        }
        if !descendants.is_empty() {
            let submenu = NSMenu::new(mtm);
            submenu.setAutoenablesItems(false);
            append_menu(&submenu, descendants, target, mtm, next);
            item.setSubmenu(Some(&submenu));
        }
        menu.addItem(&item);
    }
}
pub fn announce(window: &objc2_app_kit::NSWindow, message: &str) {
    announce_priority(window, message, false);
}

/// `high` is the system's high announcement priority, for feedback the user
/// must not miss; medium is the existing behavior.
pub fn announce_priority(window: &objc2_app_kit::NSWindow, message: &str, high: bool) {
    use objc2_app_kit::{
        NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification,
        NSAccessibilityPostNotificationWithUserInfo, NSAccessibilityPriorityKey,
        NSAccessibilityPriorityLevel,
    };
    use objc2_foundation::{NSDictionary, NSNumber};
    let text = NSString::from_str(message);
    let level = if high {
        NSAccessibilityPriorityLevel::High
    } else {
        NSAccessibilityPriorityLevel::Medium
    };
    let priority = NSNumber::new_isize(level.0);
    let values: [&AnyObject; 2] = [text.as_ref(), priority.as_ref()];
    unsafe {
        let info = NSDictionary::from_slices(
            &[NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey],
            &values,
        );
        NSAccessibilityPostNotificationWithUserInfo(
            window.as_ref(),
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        );
    }
}
