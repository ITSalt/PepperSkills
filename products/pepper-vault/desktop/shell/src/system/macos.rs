//! What macOS tells about sleep, the locked screen and another user, and what
//! it keeps after a crash.
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationSuspensionBehavior, NSString,
};
use tauri::AppHandle;

/// Apple does not document this name. It is the only word about the lock of
/// the screen, and password managers have used it for many years.
const SCREEN_LOCKED: &str = "com.apple.screenIsLocked";

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one does not
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "PepperVaultWatcher"]
    #[ivars = AppHandle]
    struct Watcher;

    impl Watcher {
        #[unsafe(method(happened:))]
        fn happened(&self, _notification: &NSNotification) {
            crate::lock_now(self.ivars());
        }
    }
);

/// Call this on the main thread. The notifications come there too.
pub fn watch(app: &AppHandle) -> Result<(), String> {
    let watcher = Watcher::alloc().set_ivars(app.clone());
    // SAFETY: the initializer of NSObject has this signature.
    let watcher: Retained<Watcher> = unsafe { msg_send![super(watcher), init] };
    let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: the method takes one notification, and the watcher is never
    // released.
    unsafe {
        for name in [
            NSWorkspaceWillSleepNotification,
            NSWorkspaceSessionDidResignActiveNotification,
        ] {
            workspace.addObserver_selector_name_object(&watcher, sel!(happened:), Some(name), None);
        }
        // By default these wait until the program is in front again.
        NSDistributedNotificationCenter::defaultCenter()
            .addObserver_selector_name_object_suspensionBehavior(
                &watcher,
                sel!(happened:),
                Some(&NSString::from_str(SCREEN_LOCKED)),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
    }
    std::mem::forget(watcher);
    Ok(())
}

/// Sends the notification the way of the system, so a missing subscription
/// is noticed.
pub fn imitate(name: &str) -> Result<(), String> {
    let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: none of them carries an object.
    unsafe {
        match name {
            "sleep" => {
                workspace.postNotificationName_object(NSWorkspaceWillSleepNotification, None);
            }
            "user" => workspace
                .postNotificationName_object(NSWorkspaceSessionDidResignActiveNotification, None),
            "screen" => NSDistributedNotificationCenter::defaultCenter()
                .postNotificationName_object_userInfo_deliverImmediately(
                    &NSString::from_str(SCREEN_LOCKED),
                    None,
                    None,
                    true,
                ),
            _ => return Err("unknown event".into()),
        }
    }
    Ok(())
}

/// No core file. The crash report of the system stays: it holds the stacks of
/// calls and the registers, not the memory.
pub fn no_dumps() {
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: the pointer is valid for the call.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) };
}

pub fn dumps() -> Result<String, String> {
    let mut limit = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    // SAFETY: the pointer is valid for the call.
    let asked = unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) };
    match (asked, limit.rlim_cur, limit.rlim_max) {
        (0, 0, 0) => Ok("no core file".into()),
        found => Err(format!("core files are possible: {found:?}")),
    }
}
