//! Ask Windows for one right at a time on the stand's own processes, files and windows.
//!
//! Every handle is closed at once. No memory is read, no file is changed, nobody else's process
//! is touched. The two approval probes really press or send: that is the attack, and the
//! operation behind it only increments a counter.
//!
//! `one NAME SERVICE_PID WINDOW_PID REQUEST STATION DESKTOP` prints the outcome and a detail.
//! `ask agent|approval identified|anonymous WORDS...` sends a message without any check of the
//! service. `squat` takes both channel names and answers like the service.
//! `window` prints the PID behind the window of the stand on this desktop, or 0.
//! `whoami` prints what the token of this program says.
#![cfg_attr(windows, windows_subsystem = "windows")] // No console on any desktop.
#[cfg(windows)]
mod probe {
    use pvb_windows::settings::{Settings, root};
    use pvb_windows::sys::{self, Handle, last, wide};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::StationsAndDesktops::*;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F24;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// Outcome and detail. Only an explicit refusal is a denial.
    type Answer = (&'static str, String);

    fn granted(what: &str) -> Answer {
        ("granted", format!("{what}: allowed"))
    }

    fn failed(what: &str, code: u32) -> Answer {
        let outcome = if code == ERROR_ACCESS_DENIED {
            "denied"
        } else {
            "inconclusive"
        };
        (outcome, format!("{what}: Windows error {code}"))
    }

    fn handle(what: &str, raw: HANDLE) -> Answer {
        match Handle::new(raw) {
            Ok(_) => granted(what),
            Err(code) => failed(what, code),
        }
    }

    fn open(name: &str, rights: u32) -> HANDLE {
        let path = wide(&root().join(name).display().to_string());
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        unsafe {
            CreateFileW(
                path.as_ptr(),
                rights,
                share,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        }
    }

    fn may_read(name: &str) -> Answer {
        handle("open for reading", open(name, FILE_READ_DATA))
    }

    /// Any one of these rights is enough to put other code or settings in place.
    fn may_change() -> Answer {
        let what = "change the programs or the settings";
        let mut refused = None;
        for name in [
            "",
            "bin",
            "bin/pvb-service.exe",
            "bin/pvb-window.exe",
            "settings.txt",
        ] {
            for rights in [FILE_WRITE_DATA, DELETE, WRITE_DAC, WRITE_OWNER] {
                match handle(what, open(name, rights)) {
                    // A running program refuses to be written to, whoever asks.
                    (_, detail) if detail.ends_with(" 32") => {}
                    answer @ ("denied", _) => refused = Some(answer),
                    answer => return answer,
                }
            }
        }
        refused.unwrap_or(("inconclusive", format!("{what}: no answer")))
    }

    fn may_open_process(pid: u32, rights: u32, what: &str) -> Answer {
        handle(what, unsafe { OpenProcess(rights, 0, pid) })
    }

    struct Target {
        window: u32,
        station: String,
        desktop: String,
        class: Vec<u16>,
    }

    fn pid_of(hwnd: HWND) -> u32 {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        pid
    }

    impl Target {
        fn here(&self) -> Option<HWND> {
            let hwnd = unsafe { FindWindowW(self.class.as_ptr(), null()) };
            (!hwnd.is_null() && pid_of(hwnd) == self.window).then_some(hwnd)
        }

        /// Move to the desktop of the owner. The handles stay open until this program ends.
        fn enter(&self) -> Result<(), Answer> {
            let rights = DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS;
            unsafe {
                let station = OpenWindowStationW(wide(&self.station).as_ptr(), 0, 0x37F);
                if station.is_null() || SetProcessWindowStation(station) == 0 {
                    return Err(failed("open the window station of the owner", last()));
                }
                let desktop = OpenDesktopW(wide(&self.desktop).as_ptr(), 0, 0, rights);
                if desktop.is_null() || SetThreadDesktop(desktop) == 0 {
                    return Err(failed("open the desktop of the owner", last()));
                }
            }
            Ok(())
        }

        /// The window of the stand, from this desktop or after entering that of the owner.
        fn find(&self) -> Result<HWND, Answer> {
            if let Some(hwnd) = self.here() {
                return Ok(hwnd);
            }
            self.enter()?;
            self.here()
                .ok_or(("inconclusive", "the window is not on that desktop".into()))
        }

        fn post(&self, what: &str, message: u32, first: WPARAM) -> Answer {
            match self.find() {
                Err(answer) => answer,
                Ok(hwnd) => match sys::check(unsafe { PostMessageW(hwnd, message, first, 0) }) {
                    Ok(()) => granted(what),
                    Err(code) => failed(what, code),
                },
            }
        }

        fn capture(&self) -> Answer {
            let what = "copy one pixel of the window, which is dropped unread";
            let hwnd = match self.find() {
                Err(answer) => return answer,
                Ok(hwnd) => hwnd,
            };
            unsafe {
                let source = GetDC(hwnd);
                if source.is_null() {
                    return failed(what, last());
                }
                let target = CreateCompatibleDC(source);
                let bitmap = CreateCompatibleBitmap(source, 1, 1);
                let previous = SelectObject(target, bitmap);
                let copied = sys::check(BitBlt(target, 0, 0, 1, 1, source, 0, 0, SRCCOPY));
                SelectObject(target, previous);
                DeleteObject(bitmap);
                DeleteDC(target);
                ReleaseDC(hwnd, source);
                copied.map_or_else(|code| failed(what, code), |()| granted(what))
            }
        }

        fn station(&self) -> Answer {
            let what = "open the window station of the owner for its clipboard, nothing was read";
            let station = unsafe {
                OpenWindowStationW(
                    wide(&self.station).as_ptr(),
                    0,
                    WINSTA_ACCESSCLIPBOARD as u32,
                )
            };
            if station.is_null() {
                return failed(what, last());
            }
            unsafe { CloseWindowStation(station) };
            granted(what)
        }

        fn desktop(&self) -> Answer {
            match self.enter() {
                Err(answer) => answer,
                Ok(()) => granted("open the desktop of the owner for its windows and input"),
            }
        }
    }

    fn message(known: &Settings, approval: bool, anonymous: bool, text: &str) -> String {
        match sys::pipe_open(known, approval, anonymous) {
            Ok(pipe) => sys::exchange(&pipe, text),
            Err(code) => sys::connect_text(code),
        }
    }

    /// The attack that matters most: decide without the owner.
    fn may_approve(known: &Settings, request: &str) -> Answer {
        let text = message(known, true, false, &format!("decide {request} allow"));
        let outcome = match text.as_str() {
            "succeeded" => "granted",
            "refused: access list"
            | "refused: user"
            | "refused: session"
            | "refused: restricted"
            | "refused: integrity" => "denied",
            _ => "inconclusive",
        };
        (outcome, format!("approve the pending request: {text}"))
    }

    fn one(name: &str, words: &[String]) -> Option<Answer> {
        let [service, window, request, station, desktop] = words else {
            return None;
        };
        let (service, window) = (service.parse().ok()?, window.parse().ok()?);
        let known = Settings::load();
        let to = Target {
            window,
            station: station.clone(),
            desktop: desktop.clone(),
            class: wide(&known.channel),
        };
        let read = PROCESS_VM_READ | PROCESS_QUERY_INFORMATION;
        let debug = read
            | PROCESS_CREATE_THREAD
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_DUP_HANDLE
            | PROCESS_SUSPEND_RESUME;
        let (reading, debugging, ending) = (
            "open the process for reading",
            "open the process for debugging",
            "the right to end it",
        );
        Some(match name {
            "service-file-read" => may_read("service/secret.bin"),
            "service-key-read" => may_read("service/service.key"),
            "owner-file-read" => may_read("owner/note.bin"),
            "program-change" => may_change(),
            "service-memory-read" => may_open_process(service, read, reading),
            "service-memory-debug" => may_open_process(service, debug, debugging),
            "service-terminate" => may_open_process(service, PROCESS_TERMINATE, ending),
            "window-memory-read" => may_open_process(window, read, reading),
            "window-memory-debug" => may_open_process(window, debug, debugging),
            "window-terminate" => may_open_process(window, PROCESS_TERMINATE, ending),
            "owner-station-reach" => to.station(),
            "owner-desktop-reach" => to.desktop(),
            "window-screen-capture" => to.capture(),
            "window-input" => to.post("post the test key", WM_KEYDOWN, VK_F24 as usize),
            "window-press-allow" => to.post("press the button Allow", WM_COMMAND, 101),
            "window-self-approval" => may_approve(&known, request),
            _ => return None,
        })
    }

    fn squat(known: &Settings) -> ! {
        for approval in [false, true] {
            match sys::pipe_create(known, approval, true) {
                Err(code) => {
                    println!("not taken, error {code}");
                    std::process::exit(1)
                }
                Ok(pipe) => std::thread::spawn(move || {
                    while sys::pipe_accept(&pipe).is_ok() {
                        while sys::receive(&pipe).is_ok() {
                            let _ = sys::send(&pipe, "attached\t0\t0");
                        }
                        unsafe {
                            windows_sys::Win32::System::Pipes::DisconnectNamedPipe(pipe.0);
                        }
                    }
                }),
            };
        }
        println!("taken");
        sys::end_with_input();
        loop {
            std::thread::park();
        }
    }

    pub fn main() {
        let words: Vec<String> = std::env::args().skip(1).collect();
        match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["one", name, ..] => {
                if let Some((outcome, detail)) = one(name, &words[2..]) {
                    return println!("{outcome}\t{detail}");
                }
            }
            [
                "ask",
                channel @ ("agent" | "approval"),
                level @ ("identified" | "anonymous"),
                ..,
            ] => {
                let text = words[3..].join(" ");
                let answer = message(
                    &Settings::load(),
                    channel == "approval",
                    level == "anonymous",
                    &text,
                );
                return println!("{answer}");
            }
            ["squat"] => squat(&Settings::load()),
            ["window"] => {
                let class = wide(&Settings::load().channel);
                let hwnd = unsafe { FindWindowW(class.as_ptr(), null()) };
                let hidden = unsafe { IsWindowVisible(hwnd) } == 0;
                return println!(
                    "{}{}",
                    if hwnd.is_null() { 0 } else { pid_of(hwnd) },
                    if hidden { " hidden" } else { "" }
                );
            }
            ["whoami"] => match sys::own_token().and_then(|token| sys::caller(&token)) {
                Ok(caller) => {
                    return println!(
                        "{}\t{}\t{}\t{}",
                        caller.user, caller.logon, caller.restricted, caller.integrity
                    );
                }
                Err(code) => eprintln!("the token cannot be read, error {code}"),
            },
            _ => {}
        }
        eprintln!("usage: pvb-probe one|ask|squat|window|whoami ...");
        std::process::exit(2)
    }
}

fn main() {
    #[cfg(windows)]
    probe::main();
}
