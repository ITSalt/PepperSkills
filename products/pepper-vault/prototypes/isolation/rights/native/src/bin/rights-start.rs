//! Start one component with the rights of its profile and nothing else. This is the step of the
//! launcher that makes the process, so the narrowing does not depend on who calls it.
//!
//! Windows:
//! rights-start sid NAME
//!     print the SID of the app container with this name
//! rights-start run NAME DIRECTORY HANDLES PROGRAM ARGUMENT...
//!     start PROGRAM in that container and exit with its code
//!
//! HANDLES are numbers with commas between them: standard output, standard error, then every
//! other handle that the component may use. It gets these, an empty standard input and no
//! other handle. Its environment holds `SystemRoot` and nothing else: without that name Windows
//! cannot load its network provider, and a failed connection would say nothing about a right.
//! The container has no capability, the process may start no other one, and a job ends it
//! together with this program. The SID is derived from the name: no profile is registered,
//! so nothing stays in the system.
//!
//! macOS and, without a profile, any other Unix:
//! rights-start run PROFILE DIRECTORY NUMBERS PROGRAM ARGUMENT...
//!     become PROGRAM under the Seatbelt profile with this text, `-` for none
//!
//! NUMBERS are the descriptors that the component may use besides its three standard ones.
//! Every other descriptor is closed, the environment is emptied, the directory is changed, the
//! profile is applied, and only then the program starts in the place of this one.

/// One argument of a Windows command line, the way the C runtime takes it apart again.
#[cfg_attr(not(windows), allow(dead_code))]
fn quoted(word: &str) -> String {
    if !word.is_empty() && !word.contains([' ', '\t', '"']) {
        return word.into();
    }
    let (mut text, mut slashes) = (String::from('"'), 0);
    for letter in word.chars() {
        match letter {
            '\\' => slashes += 1,
            '"' => {
                text.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        text.push(letter);
    }
    text.extend(std::iter::repeat_n('\\', slashes));
    text.push('"');
    text
}

#[cfg(windows)]
mod start {
    use super::quoted;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::Isolation::DeriveAppContainerSidFromAppContainerName;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::*;

    const CHILD_PROCESS_RESTRICTED: u32 = 1;

    type Result<T> = std::result::Result<T, String>;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn failed(what: &str) -> String {
        format!("{what}: OS error {}", unsafe { GetLastError() })
    }

    fn check(done: i32, what: &str) -> Result<()> {
        if done == 0 { Err(failed(what)) } else { Ok(()) }
    }

    fn container(name: &str) -> Result<PSID> {
        let mut sid = null_mut();
        let code =
            unsafe { DeriveAppContainerSidFromAppContainerName(wide(name).as_ptr(), &mut sid) };
        if code != 0 {
            return Err(format!("derive the SID of the container: code {code:#x}"));
        }
        Ok(sid)
    }

    fn sid_text(sid: PSID) -> Result<String> {
        let mut text = null_mut();
        check(
            unsafe { ConvertSidToStringSidW(sid, &mut text) },
            "print the SID",
        )?;
        let length = (0..)
            .take_while(|&index| unsafe { *text.add(index) } != 0)
            .count();
        let found = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        unsafe { LocalFree(text.cast()) };
        Ok(found)
    }

    fn handles(text: &str) -> Result<Vec<HANDLE>> {
        let found: Option<Vec<HANDLE>> = text
            .split(',')
            .map(|word| word.parse::<usize>().ok().map(|number| number as HANDLE))
            .collect();
        match found {
            Some(list) if list.len() >= 2 => Ok(list),
            _ => Err("HANDLES needs two numbers or more".into()),
        }
    }

    /// A job that allows one process and ends it when this program ends.
    fn job() -> Result<HANDLE> {
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(failed("create the job"));
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        check(
            unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                )
            },
            "limit the job",
        )?;
        Ok(job)
    }

    fn run(name: &str, directory: &str, given: &str, command: &[String]) -> Result<u32> {
        let given = handles(given)?;
        let root = std::env::var("SystemRoot").map_err(|_| "SystemRoot is not set".to_string())?;
        let sid = container(name)?;
        let inherit = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };
        let nothing = unsafe {
            CreateFileW(
                wide("NUL").as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &inherit,
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if nothing == INVALID_HANDLE_VALUE {
            return Err(failed("open the empty input"));
        }
        // Windows refuses a list that names a handle twice.
        let mut passed = vec![nothing];
        for handle in &given {
            if !passed.contains(handle) {
                passed.push(*handle);
            }
        }
        let capabilities = SECURITY_CAPABILITIES {
            AppContainerSid: sid,
            Capabilities: null_mut(),
            CapabilityCount: 0,
            Reserved: 0,
        };
        let policy = CHILD_PROCESS_RESTRICTED;

        let mut size = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 3, 0, &mut size) };
        let mut memory = vec![0u64; size.div_ceil(8).max(1)];
        let list: LPPROC_THREAD_ATTRIBUTE_LIST = memory.as_mut_ptr().cast();
        check(
            unsafe { InitializeProcThreadAttributeList(list, 3, 0, &mut size) },
            "make the attribute list",
        )?;
        let attributes: [(u32, *const c_void, usize, &str); 3] = [
            (
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                (&raw const capabilities).cast(),
                size_of_val(&capabilities),
                "set the container",
            ),
            (
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                passed.as_ptr().cast(),
                size_of_val(passed.as_slice()),
                "set the list of handles",
            ),
            (
                PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
                (&raw const policy).cast(),
                size_of_val(&policy),
                "forbid other processes",
            ),
        ];
        for (attribute, value, length, what) in attributes {
            check(
                unsafe {
                    UpdateProcThreadAttribute(
                        list,
                        0,
                        attribute as usize,
                        value,
                        length,
                        null_mut(),
                        null(),
                    )
                },
                what,
            )?;
        }

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = nothing;
        startup.StartupInfo.hStdOutput = given[0];
        startup.StartupInfo.hStdError = given[1];
        startup.lpAttributeList = list;

        let words: Vec<String> = command.iter().map(|word| quoted(word)).collect();
        let mut line = wide(&words.join(" "));
        let block: Vec<u16> = format!("SystemRoot={root}")
            .encode_utf16()
            .chain([0, 0])
            .collect();
        let job = job()?;
        let mut made = PROCESS_INFORMATION::default();
        check(
            unsafe {
                CreateProcessW(
                    wide(&command[0]).as_ptr(),
                    line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT
                        | CREATE_SUSPENDED
                        | CREATE_UNICODE_ENVIRONMENT
                        | DETACHED_PROCESS,
                    block.as_ptr().cast(),
                    wide(directory).as_ptr(),
                    &startup.StartupInfo,
                    &mut made,
                )
            },
            "create the process",
        )?;
        // Nothing of the component has run yet. If it cannot be put into the job, it never does.
        if unsafe { AssignProcessToJobObject(job, made.hProcess) } == 0 {
            let reason = failed("put the process into the job");
            unsafe { TerminateProcess(made.hProcess, 3) };
            return Err(reason);
        }
        unsafe { ResumeThread(made.hThread) };
        unsafe { WaitForSingleObject(made.hProcess, INFINITE) };
        let mut code = 3;
        check(
            unsafe { GetExitCodeProcess(made.hProcess, &mut code) },
            "read the exit code",
        )?;
        unsafe {
            DeleteProcThreadAttributeList(list);
            FreeSid(sid);
        }
        Ok(code)
    }

    pub fn main() -> i32 {
        let words: Vec<String> = std::env::args().skip(1).collect();
        let done = match words.as_slice() {
            [verb, name] if verb == "sid" => container(name).and_then(sid_text).map(|text| {
                println!("{text}");
                0
            }),
            [verb, name, directory, given, command @ ..]
                if verb == "run" && !command.is_empty() =>
            {
                run(name, directory, given, command)
            }
            _ => Err("usage: rights-start sid NAME | run NAME DIRECTORY HANDLES PROGRAM...".into()),
        };
        match done {
            Ok(code) => code as i32,
            Err(reason) => {
                eprintln!("rights-start: {reason}");
                // No exit code of a component: the launcher itself failed.
                125
            }
        }
    }
}

#[cfg(unix)]
mod start {
    use std::ffi::c_int;
    #[cfg(target_os = "macos")]
    use std::ffi::{CStr, CString, c_char};
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    /// Descriptor numbers below this one are closed. The component looks as far.
    const HIGHEST: c_int = 65536;

    unsafe extern "C" {
        fn close(descriptor: c_int) -> c_int;
        #[cfg(target_os = "macos")]
        fn sandbox_init(profile: *const c_char, flags: u64, reason: *mut *mut c_char) -> c_int;
    }

    /// With no flags the text is the profile itself, not the name of one.
    #[cfg(target_os = "macos")]
    fn apply(profile: &str) -> Result<(), String> {
        let text = CString::new(profile).map_err(|_| "not a profile".to_string())?;
        let mut reason: *mut c_char = std::ptr::null_mut();
        if unsafe { sandbox_init(text.as_ptr(), 0, &mut reason) } == 0 {
            return Ok(());
        }
        let told = if reason.is_null() {
            "no reason given".into()
        } else {
            unsafe { CStr::from_ptr(reason) }
                .to_string_lossy()
                .into_owned()
        };
        Err(format!("apply the profile: {told}"))
    }

    #[cfg(not(target_os = "macos"))]
    fn apply(_profile: &str) -> Result<(), String> {
        Err("this system has no profile in the stand".into())
    }

    fn run(profile: &str, directory: &str, numbers: &str, command: &[String]) -> String {
        let kept: Option<Vec<c_int>> = numbers
            .split(',')
            .filter(|word| !word.is_empty())
            .map(|word| word.parse().ok())
            .collect();
        let Some(kept) = kept else {
            return "NUMBERS needs numbers".into();
        };
        if let Err(error) = std::env::set_current_dir(directory) {
            return format!("change the directory: {error}");
        }
        for number in (3..HIGHEST).filter(|number| !kept.contains(number)) {
            unsafe { close(number) };
        }
        if profile != "-"
            && let Err(reason) = apply(profile)
        {
            return reason;
        }
        let error = Command::new(&command[0])
            .args(&command[1..])
            .env_clear()
            .exec();
        format!("start the program: {error}")
    }

    pub fn main() -> i32 {
        let words: Vec<String> = std::env::args().skip(1).collect();
        let reason = match words.as_slice() {
            [verb, profile, directory, numbers, command @ ..]
                if verb == "run" && !command.is_empty() =>
            {
                run(profile, directory, numbers, command)
            }
            _ => "usage: rights-start run PROFILE DIRECTORY NUMBERS PROGRAM...".into(),
        };
        eprintln!("rights-start: {reason}");
        // No exit code of a component: the launcher itself failed.
        125
    }
}

fn main() {
    std::process::exit(start::main());
}

#[cfg(test)]
mod tests {
    use super::quoted;

    #[test]
    fn arguments_of_a_command_line() {
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted(r"C:\a\b"), r"C:\a\b");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted("two words"), "\"two words\"");
        assert_eq!(quoted(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quoted(r#"a\"b"#), r#""a\\\"b""#);
    }
}
