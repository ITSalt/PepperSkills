//! Win32 helpers. Every failure is an error code, never a default answer.
use crate::settings::{Caller, Settings};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::SystemServices::SE_GROUP_LOGON_ID;
use windows_sys::Win32::System::Threading::*;
use windows_sys::core::BOOL;

pub type Result<T> = std::result::Result<T, u32>;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn last() -> u32 {
    unsafe { GetLastError() }
}

pub fn check(done: BOOL) -> Result<()> {
    if done == 0 { Err(last()) } else { Ok(()) }
}

pub struct Handle(pub HANDLE);

// A handle is a number that every thread of the process may use.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    pub fn new(raw: HANDLE) -> Result<Handle> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            Err(last())
        } else {
            Ok(Handle(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

// Tokens

/// # Safety
/// The pointer has to lead to a valid SID.
pub unsafe fn sid_text(sid: PSID) -> Result<String> {
    let mut text = null_mut();
    check(unsafe { ConvertSidToStringSidW(sid, &mut text) })?;
    let length = (0..)
        .take_while(|&index| unsafe { *text.add(index) } != 0)
        .count();
    let found = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    unsafe { LocalFree(text.cast()) };
    Ok(found)
}

/// One class of information, in memory that is aligned for every structure in it.
pub fn token_information(token: &Handle, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>> {
    let mut size = 0;
    unsafe { GetTokenInformation(token.0, class, null_mut(), 0, &mut size) };
    let mut data = vec![0u64; (size as usize).div_ceil(8).max(1)];
    let room = (data.len() * 8) as u32;
    check(unsafe {
        GetTokenInformation(token.0, class, data.as_mut_ptr().cast(), room, &mut size)
    })?;
    Ok(data)
}

fn groups(data: &[u64]) -> &[SID_AND_ATTRIBUTES] {
    unsafe {
        let list = data.as_ptr().cast::<TOKEN_GROUPS>();
        std::slice::from_raw_parts(
            (&raw const (*list).Groups).cast(),
            (*list).GroupCount as usize,
        )
    }
}

/// Everything that the service decides by. All of it comes from the token.
pub fn caller(token: &Handle) -> Result<Caller> {
    let user = token_information(token, TokenUser)?;
    let all = token_information(token, TokenGroups)?;
    let limits = token_information(token, TokenRestrictedSids)?;
    let label = token_information(token, TokenIntegrityLevel)?;
    let logon = groups(&all)
        .iter()
        .find(|group| group.Attributes & SE_GROUP_LOGON_ID as u32 != 0);
    unsafe {
        let level = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(level) as u32;
        Ok(Caller {
            user: sid_text((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid)?,
            logon: logon.map_or(Ok(String::new()), |group| sid_text(group.Sid))?,
            restricted: !groups(&limits).is_empty(),
            integrity: *GetSidSubAuthority(level, count - 1),
        })
    }
}

/// The token of whoever wrote the last message, never a PID.
pub fn pipe_caller(pipe: &Handle) -> Result<Caller> {
    let mut token = null_mut();
    unsafe {
        check(ImpersonateNamedPipeClient(pipe.0))?;
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token);
        let code = last();
        if RevertToSelf() == 0 {
            std::process::abort(); // Never go on under the account of a client.
        }
        if opened == 0 {
            return Err(code);
        }
    }
    caller(&Handle::new(token)?)
}

// Pipes

pub struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    pub fn new(sddl: &str) -> Result<Descriptor> {
        let mut found = null_mut();
        let text = wide(sddl);
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut found,
                null_mut(),
            )
        })?;
        Ok(Descriptor(found))
    }

    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

pub fn pipe_name(settings: &Settings, approval: bool) -> Vec<u16> {
    let end = if approval { "approval" } else { "agent" };
    wide(&format!(r"\\.\pipe\{}-{end}", settings.channel))
}

const BUFFER: u32 = 4096;
/// Read, write and wait, but not the right to add an instance of the pipe.
const CLIENT: &str = "0x12019b";

/// Add an instance of a channel. The first one fails if somebody already has the name.
pub fn pipe_create(settings: &Settings, approval: bool, first: bool) -> Result<Handle> {
    let me = caller(&own_token()?)?.user;
    let friend = if !settings.checks {
        "WD"
    } else if settings.wide {
        "AU"
    } else if approval {
        &settings.owner
    } else {
        &settings.agent
    };
    let list = Descriptor::new(&format!(
        "O:{me}G:{me}D:P(D;;GA;;;NU)(A;;{CLIENT};;;{friend})(A;;GA;;;{me})"
    ))?;
    let once = if first {
        FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        0
    };
    Handle::new(unsafe {
        CreateNamedPipeW(
            pipe_name(settings, approval).as_ptr(),
            PIPE_ACCESS_DUPLEX | once,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            &list.attributes(),
        )
    })
}

pub fn pipe_accept(pipe: &Handle) -> Result<()> {
    match check(unsafe { ConnectNamedPipe(pipe.0, null_mut()) }) {
        Err(ERROR_PIPE_CONNECTED) => Ok(()),
        other => other,
    }
}

pub fn receive(pipe: &Handle) -> Result<String> {
    let (mut data, mut count) = (vec![0u8; BUFFER as usize], 0);
    check(unsafe { ReadFile(pipe.0, data.as_mut_ptr(), BUFFER, &mut count, null_mut()) })?;
    data.truncate(count as usize);
    String::from_utf8(data).map_err(|_| ERROR_INVALID_DATA)
}

pub fn send(pipe: &Handle, text: &str) -> Result<()> {
    let mut count = 0;
    check(unsafe {
        WriteFile(
            pipe.0,
            text.as_ptr(),
            text.len() as u32,
            &mut count,
            null_mut(),
        )
    })
}

/// Connect as a client. `anonymous` hides the token from the server.
pub fn pipe_open(settings: &Settings, approval: bool, anonymous: bool) -> Result<Handle> {
    let name = pipe_name(settings, approval);
    let level = if anonymous {
        SECURITY_ANONYMOUS
    } else {
        SECURITY_IDENTIFICATION
    };
    let rights = FILE_READ_DATA
        | FILE_WRITE_DATA
        | FILE_READ_ATTRIBUTES
        | FILE_WRITE_ATTRIBUTES
        | READ_CONTROL
        | SYNCHRONIZE;
    for _ in 0..50 {
        let flags = SECURITY_SQOS_PRESENT | level;
        let opened = Handle::new(unsafe {
            CreateFileW(
                name.as_ptr(),
                rights,
                0,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        });
        match opened {
            Err(ERROR_PIPE_BUSY) => unsafe { WaitNamedPipeW(name.as_ptr(), 100) },
            Err(code) => return Err(code),
            Ok(pipe) => {
                let mode = PIPE_READMODE_MESSAGE;
                check(unsafe { SetNamedPipeHandleState(pipe.0, &mode, null(), null()) })?;
                return Ok(pipe);
            }
        };
    }
    Err(ERROR_PIPE_BUSY)
}

/// The owner of an open object. Only this account, or an administrator, can put its SID there.
pub fn owner(object: &Handle, kind: SE_OBJECT_TYPE) -> Result<String> {
    let (mut owner, mut descriptor) = (null_mut(), null_mut());
    let code = unsafe {
        GetSecurityInfo(
            object.0,
            kind,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(code);
    }
    let found = if owner.is_null() {
        Ok(String::new())
    } else {
        unsafe { sid_text(owner) }
    };
    unsafe { LocalFree(descriptor) };
    found
}

/// Connect like the genuine programs: only to a pipe of the service account.
pub fn dial(settings: &Settings, approval: bool) -> std::result::Result<Handle, String> {
    let pipe = pipe_open(settings, approval, false).map_err(connect_text)?;
    if settings.checks && owner(&pipe, SE_KERNEL_OBJECT).as_deref() != Ok(settings.service.as_str())
    {
        return Err("refused: service account".into());
    }
    Ok(pipe)
}

pub fn connect_text(code: u32) -> String {
    match code {
        ERROR_ACCESS_DENIED => "refused: access list".into(),
        _ => format!("no channel, error {code}"),
    }
}

/// Send one message and return the answer. "closed" says nothing about a refusal.
pub fn exchange(pipe: &Handle, message: &str) -> String {
    send(pipe, message)
        .and_then(|()| receive(pipe))
        .unwrap_or("closed".into())
}

// Processes

pub fn own_token() -> Result<Handle> {
    let mut token = null_mut();
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    Handle::new(token)
}

/// Enable privileges that an administrator holds but that are off.
pub fn enable(names: &[&str]) -> Result<()> {
    let mut token = null_mut();
    let rights = TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES;
    check(unsafe { OpenProcessToken(GetCurrentProcess(), rights, &mut token) })?;
    let token = Handle::new(token)?;
    for name in names {
        let mut wanted = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        wanted.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        unsafe {
            check(LookupPrivilegeValueW(
                null(),
                wide(name).as_ptr(),
                &mut wanted.Privileges[0].Luid,
            ))?;
            check(AdjustTokenPrivileges(
                token.0,
                0,
                &wanted,
                0,
                null_mut(),
                null_mut(),
            ))?;
        }
        if last() != 0 {
            return Err(last()); // Success may still mean that the token does not have it.
        }
    }
    Ok(())
}

/// End this program as soon as standard input closes, together with the one that started it.
pub fn end_with_input() {
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0)
    });
}

pub fn pointer<T>(value: &T) -> *const c_void {
    std::ptr::from_ref(value).cast()
}
