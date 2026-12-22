//! Dock panels.

mod about;
mod appearance;
mod board;
pub(crate) mod code;
mod commit_details;
mod credentials;
mod diff;
pub(crate) mod file_list;
mod history;
mod inspector;
mod project_settings;
mod projects;
mod settings;
mod stats;
mod terminal;
mod thread;
pub(crate) mod tool_view;
mod tools;
mod workspace_settings;
mod wrap_up;

pub use about::{AboutPanel, build_number, version};
pub use appearance::AppearancePanel;
pub use board::BoardPanel;
pub use code::CodePanel;
pub use diff::DiffPanel;
pub use history::HistoryPanel;
pub use inspector::InspectorPanel;
pub use project_settings::ProjectSettingsPanel;
pub use projects::ProjectsPanel;
pub use settings::SettingsPanel;
pub use stats::StatsPanel;
pub use terminal::TerminalPanel;
pub use terminal::init as init_terminal;
pub use thread::ThreadPanel;
pub use tools::ToolsPanel;
pub use workspace_settings::WorkspaceSettingsPanel;
