//! A copied value leaves the clipboard again, if it is still there.
use crate::desk::Moment;
use pepper_vault_store::Digest;

/// The clipboard of the system.
pub trait Clipboard {
    fn set(&self, text: &str) -> Result<(), String>;
    /// `None` if it holds no text.
    fn get(&self) -> Result<Option<String>, String>;
    fn clear(&self) -> Result<(), String>;
}

/// The value that was copied last, by its fingerprint.
#[derive(Default)]
pub struct Clip(Option<(Digest, Moment)>);

impl Clip {
    pub fn copy(
        &mut self,
        clipboard: &impl Clipboard,
        text: &str,
        until: Moment,
    ) -> Result<(), String> {
        clipboard.set(text)?;
        self.0 = Some((Digest::of(text.as_bytes()), until));
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.0.is_some()
    }

    /// Clear the clipboard once the time is over. If the clipboard cannot be
    /// read now, because another program holds it, the next call tries again.
    pub fn tick(&mut self, clipboard: &impl Clipboard, now: Moment) {
        if self.0.is_some_and(|(_, until)| now.reached(until)) {
            self.clear(clipboard);
        }
    }

    pub fn clear(&mut self, clipboard: &impl Clipboard) {
        let Some((copied, _)) = self.0 else { return };
        let done = match clipboard.get() {
            Ok(Some(text)) if Digest::of(text.as_bytes()) == copied => clipboard.clear().is_ok(),
            Ok(_) => true,
            Err(_) => false,
        };
        if done {
            self.0 = None;
        }
    }
}
