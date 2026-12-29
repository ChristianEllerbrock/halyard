//! GPUI user interface.

mod arrange;
mod avatars;
mod branch_dialog;
mod credentials_dialog;
mod explain;
mod fetch;
mod file_links;
mod format;
mod graph;
mod graph_columns;
mod layout;
mod links;
mod note_dialog;
mod notify;
mod nudge;
mod panels;
mod pdf;
mod pinned_tab;
mod projects_view;
mod rail;
mod rebase;
mod rebase_plan;
mod reset;
mod results;
mod review;
mod run_clock;
mod settings_dialog;
pub mod state;
mod stats;
mod steps;
mod subagents;
mod tab_history;
mod tab_menu;
mod table_data;
mod tag_dialog;
mod updater;
mod window_state;
mod workspace;
mod workspace_dialogs;
mod wrap;
mod zoom;

use gpui_kit::gpui::{
    App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size,
};
pub use panels::version;
pub use workspace::Workspace;

/// Open the main window and run the app until it quits. `open` is a
/// repository to add (if new) and select, as in `halyard .`.
pub fn run(open: Option<std::path::PathBuf>) {
    // The bundled icons; without them every icon button renders blank.
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            // The name notifications appear under; before any window or notification.
            let id = if cfg!(target_os = "macos") {
                "dev.halyard.app"
            } else {
                "halyard"
            };
            cx.set_app_identity(id, "Halyard");
            apply_theme(cx);
            panels::init_terminal(cx);
            workspace::init_menu(cx);
            layout::register(cx);
            let model = match state::AppModel::init(cx) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("halyard: could not start: {e:#}");
                    cx.quit();
                    return;
                }
            };
            zoom::init(cx);
            updater::init(cx);
            avatars::init(cx);
            fetch::init(cx);
            notify::init(cx);
            // Reopen where the window was left, if that place is still on a display.
            let displays: Vec<_> = cx.displays().iter().map(|d| d.bounds()).collect();
            let window_bounds = window_state::SavedWindow::from_json(
                model.read(cx).setting(window_state::KEY).as_deref(),
            )
            .and_then(|s| s.restore(&displays))
            .unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1400.), px(900.)), cx))
            });
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar: Some(gpui_kit::component::TitleBar::title_bar_options()),
                // Linux: matches the desktop entry (halyard.desktop), for the dock icon.
                app_id: Some("halyard".into()),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                notify::watch_window(window, cx);
                let workspace = cx.new(|cx| Workspace::new(window, cx));
                // `halyard <folder>`: added once the workspace listens, so a folder without
                // a repository gets the question whether to initialize one.
                if let Some(path) = &open
                    && let Err(e) = model.update(cx, |m, cx| m.add_project_or_ask(path, cx))
                {
                    eprintln!("halyard: could not open {}: {e:#}", path.display());
                }
                workspace
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

/// The app's look: a dark theme modeled on Zed's One Dark (blue-grey surfaces, soft
/// borders, One Dark syntax colors), loaded over the kit's default dark theme.
fn apply_theme(cx: &mut App) {
    use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(include_str!("one_dark.json")) {
        eprintln!("halyard: theme not loaded: {e:#}");
    }
    if let Some(theme) = ThemeRegistry::global(cx).themes().get("One Dark").cloned() {
        Theme::global_mut(cx).dark_theme = theme;
    }
    Theme::change(ThemeMode::Dark, None, cx);
}

// Icons we use that the kit's default bundle leaves out (it embeds only what its own
// components draw). One that is missing here renders blank; the test below finds it.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Archive,
        ArrowDownToLine,
        ArrowDownZA,
        ArrowUpAZ,
        ArrowUpFromLine,
        Brain,
        Bug,
        ChevronsUpDown,
        CircleAlert,
        CircleCheck,
        CirclePause,
        Clock,
        Cloud,
        Code,
        Columns2,
        Eye,
        FileDiff,
        FilePen,
        FilePlus,
        FolderMinus,
        FolderSearch,
        FolderPlus,
        GitBranch,
        GitBranchPlus,
        GitCommitHorizontal,
        GitGraph,
        GitMerge,
        GitPullRequestArrow,
        Hourglass,
        PowerOff,
        ListOrdered,
        Laptop,
        List,
        ListTodo,
        ListTree,
        LoaderCircle,
        PanelTop,
        Pencil,
        RotateCcw,
        Rows2,
        Send,
        Sparkles,
        SquareKanban,
        StickyNote,
        Table,
        Tag,
        TextWrap,
        Trash,
        Undo2,
        ChartColumn,
        Wrench,
        X,
        ZoomIn
    ]
);

/// The kit's default assets plus [`ExtraIcons`].
struct AppAssets;

impl gpui_kit::gpui::AssetSource for AppAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<gpui_kit::gpui::SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::AppAssets;
    use gpui_kit::gpui::AssetSource as _;
    use std::path::Path;

    /// The name of every icon in the sources of this crate, with its file.
    fn used_icons(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                used_icons(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                for rest in source.split("IconName::").skip(1) {
                    let name: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
                    if name.starts_with(|c: char| c.is_uppercase()) {
                        out.push((name, path.display().to_string()));
                    }
                }
            }
        }
    }

    /// `ArrowDownZA` is drawn from `icons/arrow-down-z-a.svg`.
    fn asset(name: &str) -> String {
        let mut file = String::new();
        for c in name.chars() {
            if !file.is_empty() && (c.is_uppercase() || c.is_ascii_digit()) {
                file.push('-');
            }
            file.extend(c.to_lowercase());
        }
        format!("icons/{file}.svg")
    }

    #[test]
    fn every_icon_we_use_is_in_the_app() {
        let mut used = Vec::new();
        used_icons(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut used,
        );
        assert!(used.len() > 50, "the search for icons is broken");
        used.retain(|(name, _)| !matches!(AppAssets.load(&asset(name)), Ok(Some(_))));
        assert!(
            used.is_empty(),
            "these icons would render blank; add them to `ExtraIcons`: {used:#?}"
        );
    }

    fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// The kit's view opens any link through the system. Only Halyard's own texts may use it.
    #[test]
    fn agents_markdown_is_shown_with_checked_links() {
        // In two parts, so that this file does not find itself.
        let unchecked = concat!("TextView::", "markdown");
        let allowed = ["panels/linked.rs", "panels/about.rs", "panels/changelog.rs"];
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&src, &mut files);
        let mut found: Vec<_> = files
            .iter()
            .filter(|f| std::fs::read_to_string(f).unwrap().contains(unchecked))
            .map(|f| f.strip_prefix(&src).unwrap().to_str().unwrap())
            .collect();
        found.sort();
        assert!(
            found.contains(&"panels/linked.rs"),
            "the search for Markdown views is broken"
        );
        found.retain(|f| !allowed.contains(f));
        assert!(
            found.is_empty(),
            "these use `{unchecked}`, which opens any link; use `linked::markdown`: {found:#?}"
        );
    }
}
