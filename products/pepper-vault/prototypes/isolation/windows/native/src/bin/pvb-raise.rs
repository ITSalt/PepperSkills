//! The privileged helper. It raises the token for the approval window to a high integrity level.
//!
//! Windows lets a program control the windows of another one only if its own integrity level is
//! not lower. So the ordinary programs of the owner cannot press the buttons of this window.
//! Raising the level needs the right to act as the system, which only this service has.
//!
//! An administrator starts it with its PID and the handle of a copy of the owner's token there:
//! `pvb-raise` PID TOKEN, given as arguments of the service. The helper changes that copy only and
//! starts nothing, because Windows does not pass handles on from one session to another.
#[cfg(windows)]
mod raise {
    use pvb_windows::sys::{self, Handle, check, last, pointer, wide};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Services::*;
    use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
    use windows_sys::Win32::System::Threading::*;

    const HIGH: &str = "S-1-16-12288";

    fn raise(token: &Handle) -> sys::Result<()> {
        let mut level = null_mut();
        check(unsafe { ConvertStringSidToSidW(wide(HIGH).as_ptr(), &mut level) })?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: level,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        let size = size_of_val(&label) as u32 + unsafe { GetLengthSid(level) };
        let done = check(unsafe {
            SetTokenInformation(token.0, TokenIntegrityLevel, pointer(&label), size)
        });
        unsafe { LocalFree(level) };
        done
    }

    fn start(words: &[String]) -> sys::Result<()> {
        let [_, pid, token] = words else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let pid = pid.parse().map_err(|_| ERROR_INVALID_PARAMETER)?;
        let token: usize = token.parse().map_err(|_| ERROR_INVALID_PARAMETER)?;
        let source = Handle::new(unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) })?;
        let mut found = null_mut();
        check(unsafe {
            DuplicateHandle(
                source.0,
                token as HANDLE,
                GetCurrentProcess(),
                &mut found,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        raise(&Handle::new(found)?)
    }

    unsafe extern "system" fn control(_code: u32) {}

    unsafe extern "system" fn begin(count: u32, arguments: *mut windows_sys::core::PWSTR) {
        let words: Vec<String> = (0..count as usize)
            .map(|index| unsafe {
                let text = *arguments.add(index);
                let length = (0..).take_while(|&place| *text.add(place) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
            })
            .collect();
        let name = [0u16];
        let handle = unsafe { RegisterServiceCtrlHandlerW(name.as_ptr(), Some(control)) };
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: SERVICE_STOPPED,
            dwWin32ExitCode: start(&words).err().unwrap_or(0),
            ..Default::default()
        };
        unsafe { SetServiceStatus(handle, &status) };
    }

    pub fn main() {
        let mut name = [0u16];
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name.as_mut_ptr(),
                lpServiceProc: Some(begin),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            eprintln!("Windows starts this program as a service, error {}", last());
            std::process::exit(2);
        }
    }
}

fn main() {
    #[cfg(windows)]
    raise::main();
}
