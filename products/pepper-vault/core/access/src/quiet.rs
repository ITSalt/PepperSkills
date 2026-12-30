//! Code that holds values can panic, and the text of a panic can hold a
//! value. The hook of the process prints that text before anybody can catch
//! the panic, so the hook has to know.
use std::cell::Cell;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind, set_hook, take_hook};
use std::sync::Once;

thread_local!(static QUIET: Cell<bool> = const { Cell::new(false) });

/// Run `work`. If it panics, the result is `None`, and one fixed line on
/// stderr is all that is said about it. Panics of other threads are reported
/// as ever.
///
/// The controller calls `Values::take` and the executor in this way. It counts
/// for the current thread only: an executor that hands values to a thread of
/// its own calls this there. A hook that the application sets has to be there
/// before `Controller::open`, or it replaces this one.
pub fn quietly<T>(work: impl FnOnce() -> T) -> Option<T> {
    install();
    let before = QUIET.replace(true);
    let result = catch_unwind(AssertUnwindSafe(work)).ok();
    QUIET.set(before);
    result
}

/// Put the hook in front of the present one, once.
pub(crate) fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let others = take_hook();
        set_hook(Box::new(move |panic| {
            // Without the flag the thread is ending, and no work runs in it.
            if QUIET.try_with(Cell::get).unwrap_or(false) {
                let line = "pepper-vault: the action ended without a known result";
                let _ = writeln!(std::io::stderr(), "{line}");
            } else {
                others(panic);
            }
        }));
    });
}
