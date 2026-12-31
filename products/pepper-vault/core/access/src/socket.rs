//! A local socket that takes calls. One connection carries one call: the name of
//! the method, a line feed and the input up to the end, then the answer.
use crate::wire::LIMIT;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::Builder;
use std::time::{Duration, Instant};

/// More connections than this at once are closed without an answer.
const CONNECTIONS: usize = 32;
/// A client has this long to send its call.
const PATIENCE: Duration = Duration::from_secs(5);

/// Take calls until `stop`. `answer` looks who is there, reads the call with
/// `receive` and says what to send back.
pub(crate) fn accept(
    listener: &UnixListener,
    stop: &AtomicBool,
    answer: impl Fn(&mut UnixStream) -> io::Result<Vec<u8>> + Send + Sync + 'static,
) {
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: 200_000_000,
    };
    let open = Arc::new(());
    let answer = Arc::new(answer);
    while !stop.load(Ordering::Relaxed) {
        let ready = poll(&mut [PollFd::new(listener, PollFlags::IN)], Some(&tick));
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) => {
                // Not for lack of a client: do not spin.
                if ready.is_err() || error.kind() != io::ErrorKind::WouldBlock {
                    std::thread::sleep(Duration::from_millis(50));
                }
                continue;
            }
        };
        if Arc::strong_count(&open) > CONNECTIONS {
            continue;
        }
        let (answer, place) = (answer.clone(), open.clone());
        // Without a thread the connection closes, and the client reports it.
        let _ = Builder::new().spawn(move || {
            let _place = place;
            let _ = serve(stream, &*answer);
        });
    }
}

fn serve(
    mut stream: UnixStream,
    answer: impl Fn(&mut UnixStream) -> io::Result<Vec<u8>>,
) -> io::Result<()> {
    // On macOS it inherits this from the listener.
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let answer = answer(&mut stream)?;
    stream.write_all(&answer)
}

pub(crate) fn receive(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let until = Instant::now() + PATIENCE;
    let mut call = Vec::new();
    let mut part = [0; 4096];
    // The name of a method is short. `wire::call` refuses what is too long.
    while call.len() <= LIMIT + 64 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut part)? {
            0 => break,
            count => call.extend(&part[..count]),
        }
    }
    Ok(call)
}
