//! The privileged helper. It starts the approval window at a high integrity level.
//!
//! Windows lets a program control the windows of another one only if its own integrity level is
//! not lower. So the ordinary programs of the owner cannot press the buttons of this window.
//! Raising the level needs the right to act as the system, which only this service has.
//!
//! An administrator starts it with the PID of the stand and three handles in that process: the
//! token of the owner, standard input and standard output. It starts one fixed program.
//! `pvb-launch` PID TOKEN INPUT OUTPUT DESKTOP ACTION, given as arguments of the service.
#[cfg(windows)]
mod launch {
    use pvb_windows::settings::root;
    use pvb_windows::sys::{self, Handle, check, last, pointer, wide};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Services::*;
    use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::core::BOOL;

    const HIGH: &str = "S-1-16-12288";

    fn copy(source: &Handle, value: &str, inherit: BOOL) -> sys::Result<Handle> {
        let raw = value
            .parse::<usize>()
            .map_err(|_| ERROR_INVALID_PARAMETER)? as HANDLE;
        let mut found = null_mut();
        check(unsafe {
            DuplicateHandle(
                source.0,
                raw,
                GetCurrentProcess(),
                &mut found,
                0,
                inherit,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        Handle::new(found)
    }

    fn raise(token: &Handle) -> sys::Result<Handle> {
        let (mut raised, mut level) = (null_mut(), null_mut());
        check(unsafe {
            DuplicateTokenEx(
                token.0,
                TOKEN_ALL_ACCESS,
                null(),
                SecurityAnonymous,
                TokenPrimary,
                &mut raised,
            )
        })?;
        let raised = Handle::new(raised)?;
        check(unsafe { ConvertStringSidToSidW(wide(HIGH).as_ptr(), &mut level) })?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: level,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        let size = size_of_val(&label) as u32 + unsafe { GetLengthSid(level) };
        let done = check(unsafe {
            SetTokenInformation(raised.0, TokenIntegrityLevel, pointer(&label), size)
        });
        unsafe { LocalFree(level) };
        done.map(|()| raised)
    }

    fn start(words: &[String]) -> sys::Result<()> {
        let [_, pid, token, input, output, desktop, action] = words else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        if !action.bytes().all(|byte| byte.is_ascii_lowercase()) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let pid = pid.parse().map_err(|_| ERROR_INVALID_PARAMETER)?;
        let source = Handle::new(unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) })?;
        let token = raise(&copy(&source, token, 0)?)?;
        let (input, output) = (copy(&source, input, 1)?, copy(&source, output, 1)?);
        sys::enable(&["SeAssignPrimaryTokenPrivilege", "SeIncreaseQuotaPrivilege"])?;
        // Not the directory above it. The stand keeps that one open, which Windows does not accept
        // for a current directory.
        let folder = root().join("bin");
        let program = folder.join("pvb-window.exe").display().to_string();
        let (mut line, mut desktop) = (wide(&format!("\"{program}\" {action}")), wide(desktop));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: input.0,
            hStdOutput: output.0,
            hStdError: output.0,
            ..Default::default()
        };
        let mut started = PROCESS_INFORMATION::default();
        check(unsafe {
            CreateProcessAsUserW(
                token.0,
                wide(&program).as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                DETACHED_PROCESS,
                null(),
                wide(&folder.display().to_string()).as_ptr(),
                &startup,
                &mut started,
            )
        })?;
        drop((
            Handle::new(started.hThread)?,
            Handle::new(started.hProcess)?,
        ));
        Ok(())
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
    launch::main();
}
