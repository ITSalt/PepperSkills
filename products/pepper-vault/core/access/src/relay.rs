//! The side of the server. The application of the owner starts it through SSH. It
//! opens a socket for the agents of its own account and passes their calls on. It
//! decides nothing and stores nothing.
use crate::wire::{self, Code};
use crate::{client, frame, socket};
use std::collections::HashMap;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

/// The application shows every two seconds that it is there.
const SILENCE: Duration = Duration::from_secs(10);

struct Link<W> {
    output: Mutex<W>,
    waiting: Mutex<HashMap<u32, Sender<Vec<u8>>>>,
    last: AtomicU32,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serve until the connection ends. The process has to end then, and with it the
/// calls that still wait.
pub fn serve(
    mut input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
) -> io::Result<()> {
    let path = client::on_server().ok_or(io::ErrorKind::NotFound)?;
    let listener = listen(&path)?;
    writeln!(output, "{}{}", frame::HELLO, frame::VERSION)?;
    output.flush()?;
    let link = Arc::new(Link {
        output: Mutex::new(output),
        waiting: Mutex::default(),
        last: AtomicU32::new(0),
    });
    let agents = link.clone();
    thread::spawn(move || {
        socket::accept(&listener, &AtomicBool::new(false), move |stream| {
            let call = socket::receive(stream)?;
            // What is no call does not get to the owner.
            let passed = wire::call(&call).and_then(|_| agents.pass(&call));
            Ok(passed.unwrap_or_else(|code| wire::encode(&Err(code)).to_string().into_bytes()))
        });
    });
    let (sender, frames) = channel();
    thread::spawn(move || {
        while let Ok(frame) = frame::read(&mut input) {
            if sender.send(frame).is_err() {
                break;
            }
        }
    });
    while let Ok((number, answer)) = frames.recv_timeout(SILENCE) {
        if let Some(agent) = lock(&link.waiting).remove(&number) {
            let _ = agent.send(answer);
        }
    }
    Ok(())
}

impl<W: Write> Link<W> {
    fn pass(&self, call: &[u8]) -> Result<Vec<u8>, Code> {
        let number = self.last.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let (sender, answer) = channel();
        lock(&self.waiting).insert(number, sender);
        let sent = frame::write(&mut *lock(&self.output), number, call);
        let answer = sent.ok().and_then(|()| answer.recv_timeout(SILENCE).ok());
        lock(&self.waiting).remove(&number);
        answer.ok_or(Code::Unavailable)
    }
}

/// Only this account gets through the directory. The socket of an earlier relay
/// is replaced, even if that one has not noticed yet that its connection is lost.
fn listen(path: &Path) -> io::Result<UnixListener> {
    let directory = path.parent().ok_or(io::ErrorKind::NotFound)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let place = fs::symlink_metadata(directory)?;
    if !place.is_dir() || place.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::set_permissions(directory, Permissions::from_mode(0o700))?;
    let new = directory.join(format!("new-{}", std::process::id()));
    let _ = fs::remove_file(&new);
    let listener = UnixListener::bind(&new)?;
    fs::set_permissions(&new, Permissions::from_mode(0o600))?;
    fs::rename(&new, path)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}
