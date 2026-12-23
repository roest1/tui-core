//! Owning the terminal, and giving it back.
//!
//! The whole reason a hand-written TUI costs more than fzf is this file: raw
//! mode, the alternate screen and a hidden cursor are three pieces of global
//! state borrowed from the user's shell, and every exit path has to return all
//! three. `lib/tui.sh` does it with a trap; here it is a guard whose `Drop`
//! runs on normal return, on `?` propagation, and on unwind.
//!
//! The panic hook is not belt-and-braces. Without it a panic unwinds straight
//! past `Drop` ordering guarantees you would rather not reason about and leaves
//! a shell in raw mode with no echo — a terminal the user has to blind-type
//! `reset` into. Restoring first, then printing the panic, means the message is
//! readable when it arrives.
//!
//! The mouse is NOT captured. Nothing here reads it, and asking for it cost
//! three things: every pointer movement over the window woke the loop and
//! redrew the list, text could not be selected without holding shift, and the
//! wheel did nothing. Left alone, a terminal on the alternate screen turns the
//! wheel into arrow keys, which the keymap already understands.
//!
//! Pastes ARE bracketed, and that follows from the mouse being left alone: a
//! middle click now pastes, and unbracketed its text arrives as keystrokes --
//! each letter a single-key action on whatever row the cursor is on.
//! Bracketed, it arrives as one event that `app` can type into a field or
//! drop. A terminal that does not know the mode ignores the request.
//!
//! A terminal can also be gone, with nothing to give back. `end_with_terminal`
//! ends the process then.

use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::os::fd::AsRawFd;
use std::panic;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::{
    cursor,
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};

pub struct Terminal {
    restored: bool,
}

impl Terminal {
    /// Take the terminal. Fails on a pipe rather than corrupting it — the
    /// caller is expected to fall back to plain output, the way `make it`
    /// prints its index when it cannot open.
    ///
    /// From here on the process ends, with status 129, if the terminal is
    /// closed. Nothing is unwound, so no destructor runs.
    pub fn take() -> io::Result<Self> {
        enable_raw_mode()?;
        // The guard exists from here, so a failure below still gives raw mode
        // back on the way out.
        let term = Self { restored: false };
        end_with_terminal()?;
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            cursor::Hide
        )?;

        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let _ = restore_now();
            previous(info);
        }));

        Ok(term)
    }

    pub fn size() -> io::Result<(u16, u16)> {
        crossterm::terminal::size()
    }

    /// Give the terminal back for the duration of a child process, then take
    /// it again. This is how `dots` runs a make target: the child inherits the
    /// REAL tty, so `sudo` can prompt, colour works, and the output is exactly
    /// what you would have seen typing the command yourself.
    ///
    /// Deliberately not `restore()` followed by `take()`. `take()` installs a
    /// panic hook that wraps the previous one, so re-taking once per run would
    /// stack a hook per invocation for the life of the process. These two touch
    /// only the pieces of state that actually need to move.
    pub fn suspend(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        // Placements first, so none is left drawn over the shell.
        io::stdout().write_all(&crate::image::leaving())?;
        execute!(
            io::stdout(),
            DisableBracketedPaste,
            cursor::Show,
            LeaveAlternateScreen
        )?;
        disable_raw_mode()
    }

    pub fn resume(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        enable_raw_mode()?;
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            cursor::Hide
        )
    }

    /// Idempotent, because `Drop` and an explicit call must not double-restore.
    pub fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        restore_now()
    }
}

/// What a shell reports for a program SIGHUP killed: 128 and the signal's number.
const HUNG_UP: i32 = 128 + libc::SIGHUP;

/// End the process when its terminal is closed, even if SIGHUP did not.
///
/// SIGHUP does not reach a program that ignores it or is not in the terminal's
/// foreground. crossterm 0.29 then never returns: `try_read` in its
/// `event/source/unix/mio.rs` takes the end of the input, and any read error, for
/// "try again", so it holds a CPU core until it is killed (read in its source,
/// 2026-12-22). This can go when crossterm returns an error there.
///
/// A thread, and not a check in the loop before each read: the terminal can close
/// while crossterm is already waiting, and the loop does not get control back. For
/// the same reason it exits rather than asking the loop to.
fn end_with_terminal() -> io::Result<()> {
    /// One thread is enough for the life of the process, however often the
    /// terminal is taken.
    static WATCHING: AtomicBool = AtomicBool::new(false);
    if WATCHING.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    // The descriptor crossterm reads: stdin, or `/dev/tty` when stdin is
    // something else.
    let opened = if io::stdin().is_terminal() {
        None
    } else {
        Some(File::open("/dev/tty")?)
    };
    std::thread::Builder::new()
        .name("hangup".into())
        .spawn(move || {
            let mut tty = libc::pollfd {
                fd: opened.as_ref().map_or(libc::STDIN_FILENO, File::as_raw_fd),
                // Nothing asked for: a hangup is always reported, and a key must
                // not wake this thread.
                events: 0,
                revents: 0,
            };
            loop {
                // SAFETY: one initialised pollfd, count 1; -1 waits for ever.
                let ready = unsafe { libc::poll(&mut tty, 1, -1) };
                if ready > 0 {
                    break;
                }
                if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    return;
                }
            }
            if tty.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                // SAFETY: ends the process at once. Not `process::exit`, whose exit
                // handlers would run beside a main thread that is still going.
                unsafe { libc::_exit(HUNG_UP) }
            }
        })?;
    Ok(())
}

fn restore_now() -> io::Result<()> {
    let mut out = io::stdout();
    let _ = out.write_all(&crate::image::leaving());
    let _ = execute!(
        out,
        DisableBracketedPaste,
        cursor::Show,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
    out.flush()
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
