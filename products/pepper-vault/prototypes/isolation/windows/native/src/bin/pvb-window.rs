//! The approval window. It runs on the desktop of the owner and shows only what the service says.
//! One JSON line per event goes to standard output.
//!
//! The build with the feature `robot` carries out the action from its command line once a request
//! is shown: approve, deny, suspend, quit or leave. The normal build has no such code and waits
//! for a person.
#![cfg_attr(windows, windows_subsystem = "windows")] // No console on any desktop.
#[cfg(windows)]
mod window {
    use pvb_windows::settings::Settings;
    use pvb_windows::sys::{self, Handle, wide};
    use std::cell::RefCell;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::RemoteDesktop::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_F24};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const ALLOW: usize = 101;
    pub const DENY: usize = 102;
    const LOCKED: u8 = 1;
    const ASLEEP: u8 = 2;
    const SWITCHED: u8 = 4;

    struct Approval {
        pipe: Handle,
        text: HWND,
        buttons: [HWND; 2],
        shown: Option<String>,
        away: u8,
    }

    thread_local! {
        static APPROVAL: RefCell<Option<Approval>> = const { RefCell::new(None) };
    }

    fn say(event: &str, value: &str) {
        println!("{{\"event\": \"{event}\", \"value\": \"{value}\"}}");
    }

    fn reject(answer: &str) -> ! {
        say("rejected", answer);
        std::process::exit(3)
    }

    /// Before anything is drawn: without the genuine service there is no window at all.
    fn attach(pipe: &Handle) {
        let answer = sys::exchange(pipe, "attach");
        let parts: Vec<&str> = answer.split('\t').collect();
        let ["attached", pid, effects] = parts[..] else {
            reject(&answer)
        };
        say("service", pid);
        say("effects", effects);
    }

    impl Approval {
        fn show(&mut self, request: Option<&str>) {
            let text = request.map_or("No request".into(), |id| {
                format!("Run the synthetic operation once?\r\nRequest {id}")
            });
            unsafe {
                SetWindowTextW(self.text, wide(&text).as_ptr());
                for button in self.buttons {
                    EnableWindow(button, request.is_some().into());
                }
            }
            self.shown = request.map(String::from);
        }

        // A decision needs a person in front of this screen. When that may no longer be so, the
        // service drops what is pending and closes the channels of the agent.

        fn leave(&mut self, reason: u8) {
            if self.away == 0 {
                sys::exchange(&self.pipe, "suspend");
                self.show(None);
            }
            self.away |= reason;
            say("suspended", &reason.to_string());
        }

        fn back(&mut self, reason: u8) {
            let before = self.away;
            self.away &= !reason;
            if before != 0 && self.away == 0 {
                attach(&self.pipe); // Not while it is awake again but still locked.
            }
        }

        fn poll(&mut self) {
            if self.away != 0 {
                return;
            }
            let answer = sys::exchange(&self.pipe, "next");
            match answer.split_once('\t') {
                Some(("pending", id)) if self.shown.as_deref() != Some(id) => {
                    self.show(Some(id));
                    say("shown", id);
                    #[cfg(feature = "robot")]
                    self.act();
                }
                Some(("pending", _)) => {}
                None if answer == "none" => {
                    if self.shown.is_some() {
                        self.show(None);
                    }
                }
                _ => reject(&answer),
            }
        }

        fn decide(&mut self, choice: &str) {
            if let Some(id) = self.shown.clone() {
                say(
                    "decided",
                    &sys::exchange(&self.pipe, &format!("decide {id} {choice}")),
                );
                self.show(None);
            }
        }

        #[cfg(feature = "robot")]
        fn act(&mut self) {
            let action = std::env::args().nth(1).unwrap_or_default();
            say("robot-presses-by-itself", &action);
            match action.as_str() {
                // Posted, so that the press takes the same way as that of a person.
                "approve" => unsafe { PostMessageW(self.buttons[0], BM_CLICK, 0, 0) },
                "deny" => unsafe { PostMessageW(self.buttons[1], BM_CLICK, 0, 0) },
                "suspend" => {
                    self.leave(LOCKED);
                    0
                }
                "quit" => std::process::exit(0),
                _ => 0,
            };
        }
    }

    fn with(action: impl FnOnce(&mut Approval)) {
        APPROVAL.with(|cell| {
            // A message that arrives while another one is handled is left out.
            if let Ok(mut place) = cell.try_borrow_mut()
                && let Some(approval) = place.as_mut()
            {
                action(approval);
            }
        });
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        first: WPARAM,
        second: LPARAM,
    ) -> LRESULT {
        match message {
            WM_TIMER => with(Approval::poll),
            WM_COMMAND if first == ALLOW => with(|approval| approval.decide("allow")),
            WM_COMMAND if first == DENY => with(|approval| approval.decide("deny")),
            WM_KEYDOWN if first == VK_F24 as usize => say("key", "F24"),
            WM_WTSSESSION_CHANGE => match first as u32 {
                WTS_SESSION_LOCK => with(|approval| approval.leave(LOCKED)),
                WTS_SESSION_UNLOCK => with(|approval| approval.back(LOCKED)),
                WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => {
                    with(|approval| approval.leave(SWITCHED))
                }
                WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                    with(|approval| approval.back(SWITCHED))
                }
                _ => {}
            },
            WM_POWERBROADCAST => {
                match first as u32 {
                    PBT_APMSUSPEND => with(|approval| approval.leave(ASLEEP)),
                    PBT_APMRESUMEAUTOMATIC => with(|approval| approval.back(ASLEEP)),
                    _ => {}
                }
                return 1;
            }
            WM_DESTROY => std::process::exit(0),
            _ => return unsafe { DefWindowProcW(hwnd, message, first, second) },
        }
        0
    }

    fn child(parent: HWND, class: &str, text: &str, id: usize, place: [i32; 4]) -> HWND {
        let [left, top, width, height] = place;
        unsafe {
            CreateWindowExW(
                0,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE,
                left,
                top,
                width,
                height,
                parent,
                id as HMENU,
                null_mut(),
                null(),
            )
        }
    }

    pub fn main() {
        let known = Settings::load();
        let pipe = sys::dial(&known, true).unwrap_or_else(|text| reject(&text));
        attach(&pipe);
        // The name tells several stands apart. The probe looks for it as well.
        let (class, title) = (wide(&known.channel), wide("Pepper Vault boundary stand"));
        unsafe {
            let instance = GetModuleHandleW(null());
            let kind = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                ..Default::default()
            };
            RegisterClassW(&kind);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                class.as_ptr(),
                title.as_ptr(),
                WS_CAPTION | WS_SYSMENU,
                200,
                200,
                460,
                200,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                reject(&format!("no window, error {}", sys::last()));
            }
            let text = child(hwnd, "STATIC", "No request", 100, [20, 20, 400, 60]);
            let buttons = [
                child(hwnd, "BUTTON", "Allow", ALLOW, [300, 100, 120, 32]),
                child(hwnd, "BUTTON", "Deny", DENY, [160, 100, 120, 32]),
            ];
            let mut approval = Approval {
                pipe,
                text,
                buttons,
                shown: None,
                away: 0,
            };
            approval.show(None);
            APPROVAL.with(|cell| cell.replace(Some(approval)));
            // Without it a locked screen goes unnoticed. A desktop without a session has none.
            if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
                say("no-session-events", &sys::last().to_string());
            }
            // ShowWindow would follow whoever started this program, and that one hides consoles.
            let flags = SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE;
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            SetTimer(hwnd, 1, 300, None);
            say("ready", &std::process::id().to_string());
            sys::end_with_input();
            let mut message = MSG::default();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

fn main() {
    #[cfg(windows)]
    window::main();
}
