//! In-process test transport, one protected journal directory per attempt.
use crate::journal::{Journal, checkpoint};
use crate::{Error, Frame, Outcome, Receipt, Receiver, Result, Sender, Ticket, Values};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
struct Attempt {
    sender: Sender,
    ticket: Ticket,
    result: Option<Receipt>,
    acknowledged: bool,
}

pub struct Client(PathBuf);

impl Client {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self(dir.as_ref().to_owned())
    }

    pub fn send(
        &self,
        receiver: &Receiver,
        sender: Sender,
        frame: Frame,
        effect: impl FnOnce(&str, u64, &Values) -> Option<Outcome> + Send + 'static,
    ) -> Result<Receipt> {
        self.dispatch(
            receiver,
            sender,
            frame,
            std::time::Duration::from_secs(60),
            move |receiver, frame| receiver.apply(sender, frame, effect),
        )
    }

    /// Timeout drops only the response channel. Resume reads the receipt
    /// for the durable ticket without sending the frame a second time.
    #[cfg(target_os = "linux")]
    pub fn send_file(&self, receiver: &Receiver, sender: Sender, frame: Frame) -> Result<Receipt> {
        self.dispatch(
            receiver,
            sender,
            frame,
            std::time::Duration::from_secs(60),
            move |receiver, frame| receiver.apply_file(sender, frame),
        )
    }

    pub(crate) fn dispatch(
        &self,
        receiver: &Receiver,
        sender: Sender,
        frame: Frame,
        timeout: std::time::Duration,
        deliver: impl FnOnce(Receiver, Frame) -> Result<Receipt> + Send + 'static,
    ) -> Result<Receipt> {
        let journal = Journal::lock(&self.0)?;
        let mut attempt = Attempt {
            sender,
            ticket: frame.ticket.clone(),
            result: None,
            acknowledged: false,
        };
        journal.initialize(&attempt, "pending")?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let remote = receiver.clone();
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(deliver(remote, frame));
        })?;
        let receipt = rx.recv_timeout(timeout).map_err(|_| Error::Unknown)??;
        checkpoint("response");
        attempt.finish(journal, receiver, receipt)
    }

    /// Deliberately has no value source or effect callback. A missing or
    /// unknown receipt requires reconciliation, never an automatic resend.
    pub fn resume(&self, receiver: &Receiver, sender: Sender) -> Result<Receipt> {
        let journal = Journal::lock(&self.0)?;
        let mut attempt: Attempt = journal.load()?;
        if attempt.sender != sender {
            return Err(Error::NotFound);
        }
        let receipt = match attempt.result {
            Some(receipt) => receipt,
            None => {
                let receipt = receiver.receipt(sender, &attempt.ticket)?;
                checkpoint("retrieved");
                receipt
            }
        };
        attempt.finish(journal, receiver, receipt)
    }

    pub fn result(&self) -> Result<Option<Receipt>> {
        Ok(Journal::lock(&self.0)?.load::<Attempt>()?.result)
    }
}

impl Attempt {
    fn finish(
        &mut self,
        journal: Journal<'_>,
        receiver: &Receiver,
        receipt: Receipt,
    ) -> Result<Receipt> {
        if self.result.is_none() {
            self.result = Some(receipt);
            journal.commit(self, "recorded")?;
        }
        if !self.acknowledged {
            receiver.ack(self.sender, &self.ticket)?;
            checkpoint("ack-response");
            self.acknowledged = true;
            journal.commit(self, "done")?;
        }
        Ok(receipt)
    }
}
