//! What Windows tells about sleep, the locked screen and another user, and
//! what it keeps after a crash.
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{OnceLock, mpsc};
use tauri::AppHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Diagnostics::Debug::{
    GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::ErrorReporting::{
    WER_FAULT_REPORTING_FLAG_NOHEAP, WerGetFlags, WerSetFlags,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Power::RegisterSuspendResumeNotification;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GetMessageW,
    MSG, PBT_APMSUSPEND, PostMessageW, RegisterClassW, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
    WNDCLASSW, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK,
};
use windows_sys::w;

static APP: OnceLock<AppHandle> = OnceLock::new();
static WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

unsafe extern "system" fn receive(
    window: HWND,
    message: u32,
    what: WPARAM,
    more: LPARAM,
) -> LRESULT {
    let lock = match message {
        WM_POWERBROADCAST => what as u32 == PBT_APMSUSPEND,
        WM_WTSSESSION_CHANGE => matches!(
            what as u32,
            WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT
        ),
        _ => false,
    };
    if lock && let Some(app) = APP.get() {
        crate::lock_now(app);
    }
    // SAFETY: the arguments are those of the system.
    unsafe { DefWindowProcW(window, message, what, more) }
}

/// A window of its own that is never shown, on a thread of its own: a dialog
/// that is open holds up nothing here.
pub fn watch(app: &AppHandle) -> Result<(), String> {
    let _ = APP.set(app.clone());
    let (send, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(subscribe());
        // SAFETY: the message is valid for each call. The window belongs to
        // this thread.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }
    });
    answer.recv().map_err(|error| error.to_string())?
}

fn subscribe() -> Result<(), String> {
    let failed = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
    let name = w!("PepperVaultWatcher");
    // SAFETY: the texts and the class are valid for the calls, and the window
    // lives as long as the program.
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: name,
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(failed("window class"));
        }
        let window = CreateWindowExW(
            0,
            name,
            name,
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        if window.is_null() {
            return Err(failed("window"));
        }
        WINDOW.store(window, Ordering::Release);
        if WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) == 0 {
            return Err(failed("events of the session"));
        }
        // Computers with modern standby send the sleep only to those who ask.
        if RegisterSuspendResumeNotification(window, DEVICE_NOTIFY_WINDOW_HANDLE) == 0 {
            return Err(failed("events of sleep"));
        }
    }
    Ok(())
}

/// Puts the message of the system into the queue of the window. That the
/// system sends it is the subscription, which `watch` has confirmed.
pub fn imitate(name: &str) -> Result<(), String> {
    let (message, what) = match name {
        "sleep" => (WM_POWERBROADCAST, PBT_APMSUSPEND),
        "screen" => (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK),
        "user" => (WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT),
        _ => return Err("unknown event".into()),
    };
    // SAFETY: the window lives as long as the program.
    match unsafe { PostMessageW(WINDOW.load(Ordering::Acquire), message, what as usize, 0) } {
        0 => Err(std::io::Error::last_os_error().to_string()),
        _ => Ok(()),
    }
}

const SILENT: u32 = SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX;

/// No error report for an ordinary crash, and none with the heap if there is
/// one all the same.
pub fn no_dumps() {
    // SAFETY: both only set flags of this process.
    unsafe {
        SetErrorMode(GetErrorMode() | SILENT);
        WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP);
    }
}

pub fn dumps() -> Result<String, String> {
    let mut flags = 0;
    // SAFETY: the pointer is valid for the call.
    let (mode, asked) = unsafe { (GetErrorMode(), WerGetFlags(GetCurrentProcess(), &mut flags)) };
    let heap = asked != 0 || flags & WER_FAULT_REPORTING_FLAG_NOHEAP == 0;
    match mode & SILENT == SILENT && !heap {
        true => Ok("no error report and no heap in one".into()),
        false => Err(format!(
            "dumps are possible: {mode:#x} {asked:#x} {flags:#x}"
        )),
    }
}
