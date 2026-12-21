//! Keeps the last output of a program that ends right after printing it.

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite};
use polling::{Event, PollMode, Poller};
use std::io::{self, Read};
use std::sync::Arc;

/// The library's pseudo-terminal, except for how it reports the end of the output.
///
/// On Linux, reading fails with `EIO` once the program has ended. alacritty's event loop keeps
/// reading while the screen is locked (for example because it is being drawn), and on that error
/// it drops what it has read but not yet shown. "Nothing to read right now" makes it finish that
/// output first; the end of the program is reported separately, by [`EventedPty`].
pub(crate) struct Pty(pub tty::Pty);

impl Read for Pty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.reader().read(buf).map_err(end_is_no_error)
    }
}

fn end_is_no_error(e: io::Error) -> io::Error {
    /// `EIO`, the same number on all Unix systems.
    const EIO: i32 = 5;
    if cfg!(target_os = "linux") && e.raw_os_error() == Some(EIO) {
        io::ErrorKind::WouldBlock.into()
    } else {
        e
    }
}

impl EventedReadWrite for Pty {
    type Reader = Self;
    type Writer = <tty::Pty as EventedReadWrite>::Writer;

    unsafe fn register(&mut self, poll: &Arc<Poller>, ev: Event, mode: PollMode) -> io::Result<()> {
        // SAFETY: the caller keeps the promises of this same function.
        unsafe { self.0.register(poll, ev, mode) }
    }

    fn reregister(&mut self, poll: &Arc<Poller>, ev: Event, mode: PollMode) -> io::Result<()> {
        self.0.reregister(poll, ev, mode)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.0.deregister(poll)
    }

    fn reader(&mut self) -> &mut Self {
        self
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.0.writer()
    }
}

impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.0.next_child_event()
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, size: WindowSize) {
        self.0.on_resize(size);
    }
}
