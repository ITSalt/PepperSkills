//! Answers the agents of this computer on a local socket.
use crate::controller::Controller;
use crate::socket;
use crate::wire::{self, Code};
use std::io;
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{Builder, JoinHandle};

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
        let thread = Builder::new().name("vault-access".into()).spawn(move || {
            socket::accept(&listener, &stopped, move |stream| {
                let caller = controller.parts.subject.identify(stream);
                let call = socket::receive(stream)?;
                let answer = match caller {
                    None => Err(Code::Forbidden),
                    Some(caller) => {
                        wire::call(&call).and_then(|call| controller.answer(&caller, &call))
                    }
                };
                Ok(wire::encode(&answer).to_string().into_bytes())
            });
        })?;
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
