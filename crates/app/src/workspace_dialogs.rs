//! The dialogs to create and to delete a workspace.

use crate::state::AppModel;
use crate::zoom::zpx;
use anyhow::Context as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Entity, InteractiveElement as _, ParentElement as _, PathPromptOptions,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::{Project, ProjectId, Workspace, WorkspaceId};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A repository offered in "New workspace…".
#[derive(Debug, Clone, PartialEq)]
enum Choice {
    /// A project Halyard has.
    Project(ProjectId),
    /// A picked folder that becomes a project when the workspace is created.
    Folder {
        root: PathBuf,
        /// It is no git repository yet and becomes one, too.
        init: bool,
    },
}

struct Row {
    choice: Choice,
    label: String,
}

/// What the dialog shows; nothing is added to Halyard before "Create workspace".
#[derive(Default)]
struct Draft {
    rows: Vec<Row>,
    /// In the order they were ticked: the orchestrator starts in the first.
    ticked: Vec<Choice>,
    error: Option<String>,
}

impl Draft {
    fn tick(&mut self, choice: Choice, on: bool) {
        self.ticked.retain(|c| *c != choice);
        if on {
            self.ticked.push(choice);
        }
    }

    /// Offer a picked folder. A repository is ticked at once; for another folder the tick is
    /// the user's consent to make it one, so it is left to them.
    fn add_folder(&mut self, folder: &Path, projects: &[Project]) -> anyhow::Result<()> {
        let folder = folder.canonicalize()?;
        let (root, init) = match orch_git::Repo::open(&folder) {
            Ok(repo) => (repo.root().to_path_buf(), false),
            Err(orch_git::GitError::NotARepo(_)) => (folder, true),
            Err(e) => return Err(e.into()),
        };
        let choice = match projects.iter().find(|p| p.root == root) {
            Some(p) => Choice::Project(p.id),
            None => Choice::Folder {
                root: root.clone(),
                init,
            },
        };
        if !self.rows.iter().any(|r| r.choice == choice) {
            let label = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            self.rows.push(Row {
                choice: choice.clone(),
                label,
            });
        }
        if !init && !self.ticked.contains(&choice) {
            self.ticked.push(choice);
        }
        Ok(())
    }
}

/// What the first commit holds when `path` becomes a repository.
pub fn first_commit_note(path: &Path) -> &'static str {
    let has_files = std::fs::read_dir(path)
        .map(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name() != ".DS_Store")))
        .unwrap_or(false);
    match (has_files, path.join(".gitignore").exists()) {
        (false, _) => "The repository starts with an empty first commit.",
        (true, true) => {
            "Its current files go into a first commit, except those its .gitignore excludes."
        }
        (true, false) => {
            "All of its current files go into a first commit. There is no .gitignore, so add one \
             first if the folder holds build output, dependencies or secrets."
        }
    }
}

/// "New workspace…": a name and the repositories that belong to it, from Halyard's projects (the
/// selected one is ticked) and from folders picked here.
pub fn ask_new(window: &mut Window, cx: &mut App) {
    ask(None, window, cx)
}

/// "Add another repo…": `base` and the repositories picked here become a workspace, which starts
/// with the handoff note of `base`.
pub fn ask_grow(base: ProjectId, window: &mut Window, cx: &mut App) {
    ask(Some(base), window, cx)
}

/// A workspace name for a project that grows into one: without the part that names its role.
fn suggested_name(project: &str) -> &str {
    [
        "backend", "frontend", "server", "client", "api", "web", "app", "ui",
    ]
    .iter()
    .find_map(|role| {
        let rest = project.strip_suffix(role)?;
        rest.strip_suffix(['-', '_', '.'])
    })
    .filter(|rest| !rest.is_empty())
    .unwrap_or(project)
}

fn ask(base: Option<ProjectId>, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let base_name = base.and_then(|p| model.read(cx).project(p).map(|p| p.name.clone()));
    if base.is_some() && base_name.is_none() {
        return;
    }
    let (draft, agent) = {
        let m = model.read(cx);
        let selected = base.or(m.selected_project());
        let draft = Draft {
            rows: m
                .projects()
                .iter()
                .map(|p| Row {
                    choice: Choice::Project(p.id),
                    label: p.name.clone(),
                })
                .collect(),
            ticked: selected.into_iter().map(Choice::Project).collect(),
            error: None,
        };
        let agent = selected
            .and_then(|p| m.scope_agent(p.into()))
            .unwrap_or_else(|| "claude".into());
        (Rc::new(RefCell::new(draft)), agent)
    };
    let suggested = base_name
        .as_deref()
        .map(|n| suggested_name(n).to_string())
        .unwrap_or_default();
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Name, e.g. Shop")
            .default_value(suggested)
    });
    let (title, intro) = match &base_name {
        None => (
            "New workspace".to_string(),
            "One orchestrator plans work across the repositories you pick. Each task still \
             runs in one repository and is merged there."
                .to_string(),
        ),
        Some(n) => (
            format!("Add another repo to {n}"),
            format!(
                "{n} and the repositories you pick become a workspace: one orchestrator plans \
                 work across them. {n} keeps its tasks, and its last handoff note is copied to \
                 the workspace."
            ),
        ),
    };
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let mut checks = div().flex().flex_col().gap_2();
        for (ix, row) in draft.borrow().rows.iter().enumerate() {
            // The project that grows is always part of it.
            if base.is_some_and(|p| row.choice == Choice::Project(p)) {
                continue;
            }
            let (choice, on) = (
                row.choice.clone(),
                draft.borrow().ticked.contains(&row.choice),
            );
            let state = draft.clone();
            checks = checks.child(
                Checkbox::new(("new-workspace-repo", ix))
                    .checked(on)
                    .label(row.label.clone())
                    .on_click(move |checked, window, _| {
                        state.borrow_mut().tick(choice.clone(), *checked);
                        window.refresh();
                    }),
            );
            if let Choice::Folder { root, init } = &row.choice {
                checks = checks.child(
                    div()
                        .pl_6()
                        .flex()
                        .flex_col()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .child(root.display().to_string()),
                        )
                        .when(*init, |d| {
                            d.child(format!(
                                "Not a git repository. Tick it to initialize one here. {}",
                                first_commit_note(root)
                            ))
                        }),
                );
            }
        }
        let (state, folder_model) = (draft.clone(), model.clone());
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(intro.clone())
            .when(
                base.is_some_and(|p| model.read(cx).orchestrator_alive(p.into(), cx)),
                |d| {
                    d.child(div().text_color(theme.warning).child(
                        "Its orchestrator is still running. Wrap up first, so that the newest \
                         handoff note is copied, and quit it before you start the workspace's.",
                    ))
                },
            )
            .child(Input::new(&name))
            .child(
                div()
                    .id("new-workspace-repos")
                    .max_h(zpx(320.))
                    .overflow_y_scroll()
                    .child(checks),
            )
            .child(
                div().flex().flex_row().child(
                    Button::new("new-workspace-add-folder")
                        .small()
                        .icon(IconName::FolderPlus)
                        .label("Add folder\u{2026}")
                        .on_click(move |_, window, cx| {
                            pick_folders(state.clone(), folder_model.clone(), window, cx)
                        }),
                ),
            )
            .when_some(draft.borrow().error.clone(), |d, e| {
                d.child(div().text_color(theme.danger).child(e))
            });
        let (name, draft) = (name.clone(), draft.clone());
        let (model, agent) = (model.clone(), agent.clone());
        alert
            .title(title.clone())
            .child(body)
            .show_cancel(true)
            .ok_text("Create workspace")
            .on_ok(move |_, window, cx| {
                let name = name.read(cx).value().trim().to_string();
                let ticked = draft.borrow().ticked.clone();
                // Checked before any folder is touched.
                let res = if name.is_empty() {
                    Err("Give the workspace a name.".to_string())
                } else if ticked.len() < 2 {
                    Err(match base {
                        Some(_) => "Pick at least one repository to add.",
                        None => "Pick at least two repositories.",
                    }
                    .to_string())
                } else {
                    create(&model, name, &ticked, base, agent.clone(), cx)
                        .map_err(|e| format!("{e:#}"))
                };
                let done = res.is_ok();
                draft.borrow_mut().error = res.err();
                window.refresh();
                done
            })
    });
}

fn pick_folders(
    draft: Rc<RefCell<Draft>>,
    model: Entity<AppModel>,
    window: &mut Window,
    cx: &mut App,
) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: true,
        prompt: Some("Add".into()),
    });
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = rx.await else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            let mut draft = draft.borrow_mut();
            draft.error = None;
            for path in paths {
                if let Err(e) = draft.add_folder(&path, model.read(cx).projects()) {
                    draft.error = Some(format!("{}: {e:#}", path.display()));
                }
            }
            window.refresh();
        });
    })
    .detach();
}

/// Add the picked folders as projects, then create the workspace and show it. After a failure
/// it can be run again: folders added by then are found as projects.
fn create(
    model: &Entity<AppModel>,
    name: String,
    ticked: &[Choice],
    base: Option<ProjectId>,
    agent: String,
    cx: &mut App,
) -> anyhow::Result<()> {
    model.update(cx, |m, cx| {
        let mut projects = Vec::new();
        for choice in ticked {
            projects.push(match choice {
                Choice::Project(id) => *id,
                Choice::Folder { root, init } => {
                    if *init && orch_git::Repo::open(root).is_err() {
                        orch_git::Repo::init(root)
                            .with_context(|| format!("{}", root.display()))?;
                    }
                    m.register_project(root, cx)?
                }
            });
        }
        let id = m.save_workspace(
            Workspace {
                id: WorkspaceId::new(),
                name,
                projects,
                orchestrator_agent: agent,
                created_at: chrono::Utc::now(),
            },
            cx,
        )?;
        if let Some(base) = base {
            m.copy_handoff(base, id)?;
        }
        m.select_scope(id.into(), cx);
        Ok(())
    })
}

/// "Delete workspace…": its projects and tasks stay.
pub fn ask_delete(id: WorkspaceId, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let Some(name) = model.read(cx).scope_name(id.into()) else {
        return;
    };
    let error: Rc<RefCell<Option<String>>> = Rc::default();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let (model, shown) = (model.clone(), error.clone());
        alert
            .title(format!("Delete the workspace {name}?"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(
                        "Its projects, their tasks and files stay. The workspace's handoff note \
                         and wrap-up text are deleted.",
                    )
                    .when_some(error.borrow().clone(), |d, e| {
                        d.child(div().text_color(theme.danger).child(e))
                    }),
            )
            .show_cancel(true)
            .ok_text("Delete workspace")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let res = model.update(cx, |m, cx| m.remove_workspace(id, cx));
                let done = res.is_ok();
                *shown.borrow_mut() = res.err().map(|e| format!("{e:#}"));
                window.refresh();
                done
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_names_drop_the_role() {
        assert_eq!(suggested_name("shop-backend"), "shop");
        assert_eq!(suggested_name("shop_web"), "shop");
        assert_eq!(suggested_name("gta"), "gta");
        assert_eq!(suggested_name("webapp"), "webapp");
        assert_eq!(suggested_name("api"), "api");
    }

    #[test]
    fn picked_folders_become_choices() {
        let dir = std::env::temp_dir().join(format!("halyard-pick-{}", std::process::id()));
        let make = |name: &str| {
            let p = dir.join(name);
            std::fs::create_dir_all(&p).unwrap();
            p.canonicalize().unwrap()
        };
        let (known, repo, plain) = (make("known"), make("repo"), make("plain"));
        orch_git::Repo::init(&known).unwrap();
        orch_git::Repo::init(&repo).unwrap();
        let project = Project {
            id: ProjectId::new(),
            name: "known".into(),
            root: known.clone(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        };
        let projects = [project];
        let mut d = Draft {
            rows: vec![Row {
                choice: Choice::Project(projects[0].id),
                label: "known".into(),
            }],
            ..Draft::default()
        };
        // A folder Halyard has as a project ticks that project; twice changes nothing.
        d.add_folder(&known, &projects).unwrap();
        d.add_folder(&known, &projects).unwrap();
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.ticked, [Choice::Project(projects[0].id)]);
        // A folder inside a repository stands for the repository.
        std::fs::create_dir(repo.join("src")).unwrap();
        d.add_folder(&repo.join("src"), &projects).unwrap();
        let new = Choice::Folder {
            root: repo,
            init: false,
        };
        assert_eq!(d.ticked.last(), Some(&new));
        // Any other folder waits for the user's tick, and is not touched until then.
        d.add_folder(&plain, &projects).unwrap();
        assert_eq!((d.rows.len(), d.ticked.len()), (3, 2));
        assert!(!plain.join(".git").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
