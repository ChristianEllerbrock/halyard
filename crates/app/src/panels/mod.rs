//! Dock panels.

mod inspector;
mod placeholder;
mod projects;
mod terminal;
mod thread;

#[allow(unused_imports)]
pub use inspector::InspectorPanel;
pub use placeholder::PlaceholderPanel;
#[allow(unused_imports)]
pub use projects::ProjectsPanel;
pub use terminal::TerminalPanel;
#[allow(unused_imports)] // wired up by the shell
pub use thread::ThreadPanel;
