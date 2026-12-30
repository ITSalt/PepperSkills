//! Answers agents on a local socket. One connection carries one call: the
//! name of the method, a line feed and the input up to the end, then the
//! answer.
use crate::controller::Controller;
use crate::wire::{self, Code, LIMIT, Method};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

/// More connections than this at once are closed without an answer.
const CONNECTIONS: usize = 32;
/// A client has this long to send its call.
const PATIENCE: Duration = Duration::from_secs(5);

/// Serves until it is dropped.
pub struct Server {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// The caller makes the socket: it decides where it lies and who reaches it.
    pub fn start(listener: UnixListener, controller: Arc<Controller>) -> io::Result<Self> {
        // A client that has gone again must not hold `accept`.
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = Builder::new()
            .name("vault-access".into())
            .spawn(move || accept(&listener, &controller, &stopped))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn accept(listener: &UnixListener, controller: &Arc<Controller>, stop: &AtomicBool) {
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: 200_000_000,
    };
    let open = Arc::new(());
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
        let (controller, place) = (controller.clone(), open.clone());
        // Without a thread the connection closes, and the client reports it.
        let _ = Builder::new().spawn(move || {
            let _place = place;
            let _ = serve(stream, &controller);
        });
    }
}

fn serve(mut stream: UnixStream, controller: &Controller) -> io::Result<()> {
    // On macOS it inherits this from the listener.
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let caller = controller.parts.subject.identify(&stream);
    let call = receive(&mut stream)?;
    let answer = match caller {
        None => Err(Code::Forbidden),
        Some(caller) => read(&call).and_then(|call| controller.answer(&caller, &call)),
    };
    stream.write_all(wire::encode(&answer).to_string().as_bytes())
}

fn receive(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let until = Instant::now() + PATIENCE;
    let mut call = Vec::new();
    let mut part = [0; 4096];
    // The name of a method is short. `read` refuses what is too long.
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

fn read(call: &[u8]) -> Result<wire::Call, Code> {
    let end = call.iter().position(|byte| *byte == b'\n');
    let (name, input) = call.split_at(end.ok_or(Code::Invalid)?);
    let method = std::str::from_utf8(name).ok().and_then(Method::parse);
    wire::parse(method.ok_or(Code::Invalid)?, &input[1..])
}
