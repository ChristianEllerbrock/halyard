//! Dock panels.

mod placeholder;
mod terminal;
mod thread;

pub use placeholder::PlaceholderPanel;
pub use terminal::TerminalPanel;
#[allow(unused_imports)] // wired up by the shell
pub use thread::ThreadPanel;
