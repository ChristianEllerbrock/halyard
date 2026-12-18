//! Dock panels.

mod inspector;
mod placeholder;
mod projects;
mod terminal;

#[allow(unused_imports)]
pub use inspector::InspectorPanel;
pub use placeholder::PlaceholderPanel;
#[allow(unused_imports)]
pub use projects::ProjectsPanel;
pub use terminal::TerminalPanel;
