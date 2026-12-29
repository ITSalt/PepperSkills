//! The trusted service. It runs under a virtual account and has no window.
//!
//! Two channels: the agent may ask for the synthetic operation and read its state, the window of
//! the owner may decide. The token of the sender is checked for every message.
//!
//! `pvb-service` is started by Windows. `pvb-service run` serves as an ordinary program, which
//! only the open stand uses.
#![cfg_attr(windows, windows_subsystem = "windows")] // No console on any desktop.
#[cfg(windows)]
mod service {
    use pvb_windows::requests::{Desk, Peer};
    use pvb_windows::settings::{Sessions, Settings};
    use pvb_windows::sys::{self, Handle};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use windows_sys::Win32::Security::Cryptography::*;
    use windows_sys::Win32::System::Services::*;
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;

    static STATUS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

    fn random() -> String {
        let mut data = [0u8; 16];
        let code = unsafe {
            BCryptGenRandom(
                null_mut(),
                data.as_mut_ptr(),
                16,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        assert_eq!(code, 0, "no random numbers");
        data.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
        desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Seconds since the computer was started. They run on during sleep.
    fn now() -> u64 {
        unsafe { GetTickCount64() / 1000 }
    }

    fn converse(known: &Settings, desk: &Mutex<Desk>, pipe: &Handle, peer: Peer) {
        while let Ok(message) = sys::receive(pipe) {
            let caller = sys::pipe_caller(pipe).ok();
            let sessions = Sessions::load();
            if let Some(reason) = known.refusal(peer.approval, caller.as_ref(), sessions.as_ref()) {
                let _ = sys::send(pipe, reason);
                let _ = sys::receive(pipe); // Until the client has read it and leaves.
                return;
            }
            let answer = lock(desk).answer(peer, &message, now(), random);
            if answer.is_none_or(|text| sys::send(pipe, &text).is_err()) {
                return;
            }
        }
    }

    fn serve(known: Arc<Settings>, desk: Arc<Mutex<Desk>>, approval: bool, first: Handle) {
        let mut pipe = first;
        let mut number = 0;
        loop {
            number += 1;
            let accepted = sys::pipe_accept(&pipe);
            // The next one is there before this one is served, so the name never becomes free.
            let next = sys::pipe_create(&known, approval, false).unwrap_or_else(|code| {
                eprintln!("the channel cannot be served, error {code}");
                std::process::exit(1)
            });
            let current = std::mem::replace(&mut pipe, next);
            if accepted.is_err() {
                continue; // This client has already gone.
            }
            let (known, desk) = (known.clone(), desk.clone());
            std::thread::spawn(move || {
                let peer = Peer {
                    approval,
                    number,
                    born: lock(&desk).gone(),
                };
                converse(&known, &desk, &current, peer);
                lock(&desk).left(peer, now());
            });
        }
    }

    fn start() -> sys::Result<()> {
        let (known, desk) = (
            Arc::new(Settings::load()),
            Arc::new(Mutex::new(Desk::default())),
        );
        let channels = [
            (false, sys::pipe_create(&known, false, true)?),
            (true, sys::pipe_create(&known, true, true)?),
        ];
        for (approval, pipe) in channels {
            let (known, desk) = (known.clone(), desk.clone());
            std::thread::spawn(move || serve(known, desk, approval, pipe));
        }
        Ok(())
    }

    fn tell(state: SERVICE_STATUS_CURRENT_STATE, code: u32) {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if state == SERVICE_RUNNING {
                SERVICE_ACCEPT_STOP
            } else {
                0
            },
            dwWin32ExitCode: code,
            ..Default::default()
        };
        unsafe { SetServiceStatus(STATUS.load(Ordering::Relaxed), &status) };
    }

    unsafe extern "system" fn control(code: u32) {
        if code == SERVICE_CONTROL_STOP {
            // The main thread ends the program then. Ending it here would cut off the answer.
            tell(SERVICE_STOPPED, 0);
        }
    }

    unsafe extern "system" fn begin(_count: u32, _arguments: *mut windows_sys::core::PWSTR) {
        let name = [0u16]; // Ignored for a program with a single service.
        let handle = unsafe { RegisterServiceCtrlHandlerW(name.as_ptr(), Some(control)) };
        STATUS.store(handle, Ordering::Relaxed);
        match start() {
            Ok(()) => tell(SERVICE_RUNNING, 0),
            Err(code) => tell(SERVICE_STOPPED, code),
        }
    }

    pub fn main() {
        if std::env::args().nth(1).as_deref() == Some("run") {
            if let Err(code) = start() {
                eprintln!("the channels cannot be created, error {code}");
                std::process::exit(1);
            }
            sys::end_with_input();
            loop {
                std::thread::park();
            }
        }
        let mut name = [0u16];
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name.as_mut_ptr(),
                lpServiceProc: Some(begin),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            eprintln!("Windows starts this program as a service");
            std::process::exit(2);
        }
    }
}

fn main() {
    #[cfg(windows)]
    service::main();
}
