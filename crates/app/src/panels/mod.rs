//! Dock panels.

mod board;
mod inspector;
mod projects;
mod terminal;
mod thread;

pub use board::BoardPanel;
pub use inspector::InspectorPanel;
pub use projects::ProjectsPanel;
pub use terminal::TerminalPanel;
pub use terminal::init as init_terminal;
pub use thread::ThreadPanel;
