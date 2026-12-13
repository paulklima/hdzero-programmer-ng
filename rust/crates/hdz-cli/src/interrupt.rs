//! Ctrl-C (and, on Unix, SIGTERM/SIGHUP: closing the terminal or losing ssh) handling.
//!
//! Without a handler, Ctrl-C kills `hdz` at once: in the middle of an erase or program that
//! leaves the device without working firmware, and the flash mux stays selected. With it:
//! - outside a flash write, the first Ctrl-C stops at the next safe point (between read chunks,
//!   retries, heartbeats), so the normal error path runs and the `Session` guard releases the
//!   mux; the exit code is 130. A second Ctrl-C quits at once.
//! - during a flash write (erase + program + verify), Ctrl-C lets the write finish (VTX about
//!   1.4 s; Monitor about 27 s for a typical update, up to about 3.4 min with `--rewrite`) and
//!   `hdz` stops right after it. A third Ctrl-C quits at once anyway.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::runlog::errln;

/// Exit code after an interrupt (128 + SIGINT, the shell convention).
pub const EXIT_INTERRUPTED: u8 = 130;

static PRESSES: AtomicU32 = AtomicU32::new(0);
static IN_WRITE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// Set the flag; the main thread stops at the next check.
    Stop,
    /// A flash write is running: let it finish, then stop.
    FinishWrite { presses_left: u32 },
    /// Quit immediately.
    Exit,
}

/// Presses needed to quit at once during a flash write.
const WRITE_ABORT_PRESSES: u32 = 3;

/// What the `presses`-th Ctrl-C does.
fn on_press(presses: u32, in_write: bool) -> Action {
    match (in_write, presses) {
        (false, 1) => Action::Stop,
        (false, _) => Action::Exit,
        (true, n) if n < WRITE_ABORT_PRESSES => Action::FinishWrite {
            presses_left: WRITE_ABORT_PRESSES - n,
        },
        (true, _) => Action::Exit,
    }
}

/// Install the handler (call once, early in `main`).
pub fn install() {
    let result = ctrlc::set_handler(|| {
        let n = PRESSES.fetch_add(1, Ordering::SeqCst) + 1;
        match on_press(n, IN_WRITE.load(Ordering::SeqCst)) {
            Action::Stop => errln!(
                "\ninterrupt: stopping at the next safe point (Ctrl-C again to quit at once)"
            ),
            Action::FinishWrite { presses_left } => errln!(
                "\ninterrupt: a flash write is running and will finish first; stopping it now \
                 would leave the device without working firmware. Press Ctrl-C {presses_left} \
                 more time(s) to abort anyway."
            ),
            Action::Exit => {
                errln!("\ninterrupt: quitting now");
                std::process::exit(i32::from(EXIT_INTERRUPTED));
            }
        }
    });
    if let Err(e) = result {
        errln!("warning: no Ctrl-C handler ({e}); a Ctrl-C during a flash write is not deferred");
    }
}

/// Error returned at a safe point after Ctrl-C.
#[derive(Debug)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("interrupted (Ctrl-C)")
    }
}

impl std::error::Error for Interrupted {}

/// A safe point: `Err` if Ctrl-C was pressed.
pub fn check() -> Result<(), Interrupted> {
    if PRESSES.load(Ordering::SeqCst) > 0 {
        Err(Interrupted)
    } else {
        Ok(())
    }
}

/// Whether an `anyhow` error (anywhere in its chain) is an interrupt.
pub fn is_interrupt(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<Interrupted>())
}

/// While alive, Ctrl-C lets the running flash write finish.
pub struct WriteGuard(());

impl Drop for WriteGuard {
    fn drop(&mut self) {
        IN_WRITE.store(false, Ordering::SeqCst);
    }
}

/// Enter a flash write. Fails if Ctrl-C was already pressed, so no write starts after it.
pub fn begin_write() -> Result<WriteGuard, Interrupted> {
    check()?;
    // Set the flag first, then check again: a press in between is seen by one side or the other.
    IN_WRITE.store(true, Ordering::SeqCst);
    let guard = WriteGuard(());
    check()?;
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_decisions() {
        // (presses so far, in a flash write) -> action
        let table = [
            (1, false, Action::Stop),
            (2, false, Action::Exit),
            (3, false, Action::Exit),
            (1, true, Action::FinishWrite { presses_left: 2 }),
            (2, true, Action::FinishWrite { presses_left: 1 }),
            (3, true, Action::Exit),
            (9, true, Action::Exit),
        ];
        for (n, in_write, want) in table {
            assert_eq!(
                on_press(n, in_write),
                want,
                "press {n}, in write {in_write}"
            );
        }
    }
}
