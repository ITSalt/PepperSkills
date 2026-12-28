//! Ask macOS for one task port of a stand process, report the answer and drop the port.
//! No memory is read. Any process other than the stand target is refused here.
//!
//! Usage: access-taskport read|debug PID

#[cfg(target_os = "macos")]
fn request(kind: &str, pid: i32) -> Result<String, String> {
    use std::os::raw::{c_int, c_uint, c_void};

    unsafe extern "C" {
        static mach_task_self_: c_uint;
        fn task_for_pid(own: c_uint, pid: c_int, port: *mut c_uint) -> c_int;
        fn task_read_for_pid(own: c_uint, pid: c_int, port: *mut c_uint) -> c_int;
        fn mach_port_deallocate(own: c_uint, port: c_uint) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    }

    let mut buffer = [0u8; 4096];
    // SAFETY: the pointer and the size describe the same writable buffer.
    let length = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), 4096) };
    let path = String::from_utf8_lossy(&buffer[..usize::try_from(length).unwrap_or(0)]);
    if !path.ends_with("/tools/target-open") && !path.ends_with("/tools/target-closed") {
        return Err("the process is not a stand target".into());
    }
    let mut port = 0;
    // SAFETY: both calls take this task's own port and a valid out pointer.
    let code = unsafe {
        match kind {
            "read" => task_read_for_pid(mach_task_self_, pid, &mut port),
            _ => task_for_pid(mach_task_self_, pid, &mut port),
        }
    };
    let error = std::io::Error::last_os_error();
    match code {
        0 => {
            // SAFETY: the port was just issued to this task and is not used afterwards.
            unsafe { mach_port_deallocate(mach_task_self_, port) };
            Ok("granted".into())
        }
        // task_read_for_pid is a BSD system call, it returns -1 and sets errno.
        -1 => Ok(format!(
            "refused, OS error {}",
            error.raw_os_error().unwrap_or(0)
        )),
        code => Ok(format!("refused, Mach code {code}")),
    }
}

#[cfg(not(target_os = "macos"))]
fn request(_: &str, _: i32) -> Result<String, String> {
    Err("task ports exist only on macOS".into())
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let answer = match arguments.as_slice() {
        [kind, pid] if kind == "read" || kind == "debug" => pid
            .parse()
            .map_err(|_| "invalid PID".to_string())
            .and_then(|pid| request(kind, pid)),
        _ => Err("usage: access-taskport read|debug PID".into()),
    };
    match answer {
        Ok(answer) => println!("{answer}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}
