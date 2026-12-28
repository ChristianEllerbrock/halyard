//! The dialogs about a project's repositories: a new project, adding some, removing one
//! and splitting a project. A project with several repositories is a `Workspace` inside.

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
    App, AppContext as _, Div, Entity, InteractiveElement as _, ParentElement as _,
    PathPromptOptions, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::{Project, ProjectId, Scope, Workspace, WorkspaceId};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A repository offered in a dialog.
#[derive(Debug, Clone, PartialEq)]
enum Choice {
    /// A project Halyard has.
    Project(ProjectId),
    /// A picked folder that becomes a project when the dialog is confirmed.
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

/// What a dialog shows; nothing is added to Halyard before it is confirmed.
#[derive(Default)]
struct Draft {
    rows: Vec<Row>,
    /// In the order they were ticked: the orchestrator starts in the first.
    ticked: Vec<Choice>,
    error: Option<String>,
}

impl Draft {
    fn tick(&mut self, choice: Choice, on: bool) {
        // What was refused may be allowed now.
        self.error = None;
        self.ticked.retain(|c| *c != choice);
        if on {
            self.ticked.push(choice);
        }
    }

    /// Offer a picked folder. A repository is ticked at once; for another folder the tick is
    /// the user's consent to make it one, so it is left to them. `taken` says why a project
    /// Halyard has can't be picked.
    fn add_folder(
        &mut self,
        folder: &Path,
        projects: &[Project],
        taken: &dyn Fn(ProjectId) -> Option<String>,
    ) -> anyhow::Result<()> {
        let folder = folder.canonicalize()?;
        let (root, init) = match orch_git::Repo::open(&folder) {
            Ok(repo) => (repo.root().to_path_buf(), false),
            Err(orch_git::GitError::NotARepo(_)) => (folder, true),
            Err(e) => return Err(e.into()),
        };
        // A listed folder keeps its row: a failed attempt may have made it a project since.
        let listed = self
            .rows
            .iter()
            .find(|r| matches!(&r.choice, Choice::Folder { root: r, .. } if *r == root));
        let choice = match (listed, projects.iter().find(|p| p.root == root)) {
            (Some(row), _) => row.choice.clone(),
            (None, Some(p)) => {
                if let Some(why) = taken(p.id) {
                    anyhow::bail!(why);
                }
                Choice::Project(p.id)
            }
            (None, None) => Choice::Folder {
                root: root.clone(),
                init,
            },
        };
        if !self.rows.iter().any(|r| r.choice == choice) {
            let label = orch_runtime::folder_name(&root);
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

/// What a repository that can be picked is called: the name of its project, which is that
/// of the workspace holding it alone if there is one.
fn project_name(projects: &[Project], workspaces: &[Workspace], project: ProjectId) -> String {
    let alone = workspaces.iter().find(|w| w.projects == [project]);
    let own = || projects.iter().find(|p| p.id == project).map(|p| &p.name);
    alone
        .map(|w| &w.name)
        .or_else(own)
        .cloned()
        .unwrap_or_default()
}

/// Why `project` can't be picked for `adding_to` (`None`: for a new project), if it can't.
fn taken(
    projects: &[Project],
    workspaces: &[Workspace],
    adding_to: Option<Scope>,
    project: ProjectId,
) -> Option<String> {
    let repository = projects.iter().find(|p| p.id == project)?;
    let name = orch_runtime::folder_name(&repository.root);
    match adding_to {
        Some(Scope::Project(p)) if p == project => {
            return Some(format!("{name} is this project's repository already."));
        }
        Some(Scope::Workspace(w))
            if workspaces
                .iter()
                .any(|x| x.id == w && x.projects.contains(&project)) =>
        {
            return Some(format!("{name} already belongs to this project."));
        }
        _ => {}
    }
    let other = workspaces
        .iter()
        .find(|w| w.projects.len() > 1 && w.projects.contains(&project))?;
    Some(format!(
        "{name} already belongs to the project {}.",
        other.name
    ))
}

/// The repositories offered: Halyard's projects with one repository, without `adding_to`'s.
fn offered(projects: &[Project], workspaces: &[Workspace], adding_to: Option<Scope>) -> Vec<Row> {
    projects
        .iter()
        .filter(|p| taken(projects, workspaces, adding_to, p.id).is_none())
        .map(|p| Row {
            choice: Choice::Project(p.id),
            label: project_name(projects, workspaces, p.id),
        })
        .collect()
}

/// A checkbox for each row; a folder says where it is and what happens to it.
fn checks(draft: &Rc<RefCell<Draft>>, cx: &App) -> Div {
    let theme = cx.theme();
    let mut checks = div().flex().flex_col().gap_2();
    for (ix, row) in draft.borrow().rows.iter().enumerate() {
        let (choice, on) = (
            row.choice.clone(),
            draft.borrow().ticked.contains(&row.choice),
        );
        let state = draft.clone();
        checks = checks.child(
            Checkbox::new(("repository-choice", ix))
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
    checks
}

/// The list of choices, the button for a folder and what went wrong.
fn chooser(
    draft: &Rc<RefCell<Draft>>,
    model: &Entity<AppModel>,
    adding_to: Option<Scope>,
    folder_label: &'static str,
    cx: &App,
) -> Div {
    let theme = cx.theme().clone();
    let (state, folder_model) = (draft.clone(), model.clone());
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .id("repository-choices")
                .max_h(zpx(320.))
                .overflow_y_scroll()
                .child(checks(draft, cx)),
        )
        .child(
            div().flex().flex_row().child(
                Button::new("choose-folder")
                    .small()
                    .icon(IconName::FolderPlus)
                    .label(folder_label)
                    .on_click(move |_, window, cx| {
                        pick_folders(state.clone(), folder_model.clone(), adding_to, window, cx)
                    }),
            ),
        )
        .when_some(draft.borrow().error.clone(), |d, e| {
            d.child(div().text_color(theme.danger).child(e))
        })
}

/// What confirming "New project" does; each holds the name the project gets.
#[derive(Debug, PartialEq)]
enum Plan {
    /// An ordinary project of the one picked folder.
    Single(String),
    /// A project with several repositories.
    Several(String),
}

/// What the ticked choices and the entered name lead to, or why nothing can be done.
fn plan(
    ticked: &[Choice],
    name: &str,
    project_name: impl Fn(ProjectId) -> String,
) -> Result<Plan, String> {
    let name = name.trim();
    match ticked {
        [] => Err("Pick at least one repository.".into()),
        [Choice::Project(p)] => Err(format!(
            "{} is a project already. Pick another repository to go with it, or add a folder.",
            project_name(*p)
        )),
        [Choice::Folder { root, .. }] if name.is_empty() => {
            Ok(Plan::Single(orch_runtime::folder_name(root)))
        }
        [Choice::Folder { .. }] => Ok(Plan::Single(name.into())),
        _ if name.is_empty() => Err("Give the project a name.".into()),
        _ => Ok(Plan::Several(name.into())),
    }
}

/// "New project": a name and one or more repositories, from Halyard's projects with one and
/// from folders picked here.
pub fn ask_new(window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let (draft, agent) = {
        let m = model.read(cx);
        let draft = Draft {
            rows: offered(m.projects(), m.workspaces(), None),
            ..Draft::default()
        };
        let agent = m
            .scope()
            .and_then(|s| m.scope_agent(s))
            .unwrap_or_else(|| "claude".into());
        (Rc::new(RefCell::new(draft)), agent)
    };
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, e.g. Shop"));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let m = model.read(cx);
        let ticked = draft.borrow().ticked.clone();
        // With several, the projects among them stop being projects of their own.
        let moving: Vec<String> = known(&ticked)
            .into_iter()
            .filter(|_| ticked.len() > 1)
            .map(|p| project_name(m.projects(), m.workspaces(), p))
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(
                "One repository is enough. With several, one orchestrator plans across them, and \
                 each task still runs in one repository and is merged there.",
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Input::new(&name))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("With one repository, an empty name means the folder's name."),
                    ),
            )
            .child(chooser(&draft, &model, None, "Add folder\u{2026}", cx))
            .when(!moving.is_empty(), |d| {
                d.child(
                    div()
                        .text_color(theme.warning)
                        .child(new_project_note(&moving)),
                )
            });
        let (name, draft) = (name.clone(), draft.clone());
        let (model, agent) = (model.clone(), agent.clone());
        alert
            .title("New project")
            .child(body)
            .show_cancel(true)
            .ok_text("Create project")
            .on_ok(move |_, window, cx| {
                let ticked = draft.borrow().ticked.clone();
                let m = model.read(cx);
                let project_name = |p| project_name(m.projects(), m.workspaces(), p);
                // Checked before any folder is touched.
                let res = plan(&ticked, &name.read(cx).value(), project_name).and_then(|plan| {
                    create(&model, plan, &ticked, agent.clone(), cx).map_err(|e| format!("{e:#}"))
                });
                let done = res.is_ok();
                draft.borrow_mut().error = res.err();
                window.refresh();
                done
            })
    });
}

/// "Add repository…" on a settings page: Halyard's other projects with one repository, and
/// folders picked here.
pub fn ask_add(scope: Scope, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let draft = {
        let m = model.read(cx);
        Rc::new(RefCell::new(Draft {
            rows: offered(m.projects(), m.workspaces(), Some(scope)),
            ..Draft::default()
        }))
    };
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let m = model.read(cx);
        // Those that bring something along.
        let moving: Vec<String> = draft
            .borrow()
            .ticked
            .iter()
            .filter_map(|c| match c {
                Choice::Project(p) => Some(*p),
                Choice::Folder { .. } => None,
            })
            .filter(|p| {
                let own = m.runtime().own_scopes(*p);
                !m.tasks_of(*p).is_empty() || own.into_iter().any(|s| m.runtime().has_settings(s))
            })
            .map(|p| project_name(m.projects(), m.workspaces(), p))
            .collect();
        // Folders new to Halyard are left out: nothing about them asked before.
        let added: Vec<(String, bool)> = known(&draft.borrow().ticked)
            .into_iter()
            .map(|p| {
                let on = m
                    .runtime()
                    .own_scopes(p)
                    .into_iter()
                    .all(|s| m.auto_merge(s));
                (project_name(m.projects(), m.workspaces(), p), on)
            })
            .collect();
        let unasked = auto_merge_note(m.auto_merge(scope), &added);
        let running = m.scope_projects(scope).len() == 1 && m.orchestrator_alive(scope, cx);
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .when(running, |d| {
                d.child(div().text_color(theme.warning).child(
                    "This project's orchestrator is still running, for its one repository. Wrap \
                     up and quit it first.",
                ))
            })
            .child(chooser(
                &draft,
                &model,
                Some(scope),
                "Choose folder\u{2026}",
                cx,
            ))
            .when(!moving.is_empty(), |d| {
                d.child(div().text_color(theme.warning).child(moving_note(&moving)))
            })
            .when_some(unasked, |d, note| {
                d.child(div().text_color(theme.warning).child(note))
            });
        let (model, draft) = (model.clone(), draft.clone());
        alert
            .title("Add repository")
            .child(body)
            .show_cancel(true)
            .ok_text("Add")
            .on_ok(move |_, window, cx| {
                let ticked = draft.borrow().ticked.clone();
                let res = if ticked.is_empty() {
                    Err("Pick at least one repository to add.".to_string())
                } else {
                    add(&model, scope, &ticked, cx).map_err(|e| format!("{e:#}"))
                };
                let done = res.is_ok();
                draft.borrow_mut().error = res.err();
                window.refresh();
                done
            })
    });
}

/// What happens to the projects that go into a new project with several repositories. Its
/// settings are taken over from them once (`orch_runtime`'s `takeover.rs`).
fn new_project_note(names: &[String]) -> String {
    let (become_part, their, cards) = match names {
        [_] => ("becomes part of", "its", "card goes"),
        _ => ("become part of", "their", "cards go"),
    };
    format!(
        "{} {become_part} the new project: {their} tasks move along onto its board, and {their} \
         own {cards} away. Its settings are taken over once from its repositories, except \
         wrap-up text and the values of credentials.",
        names.join(", ")
    )
}

/// The warning when repositories that asked before a merge join a project that does not.
/// `added` holds each one's name and whether it has auto-merge on.
fn auto_merge_note(on_here: bool, added: &[(String, bool)]) -> Option<String> {
    let asked: Vec<&str> = added
        .iter()
        .filter(|(_, on)| on_here && !on)
        .map(|(name, _)| name.as_str())
        .collect();
    (!asked.is_empty()).then(|| {
        format!(
            "Auto-merge is on in this project, so finished tasks in {} will be merged without \
             asking.",
            asked.join(", ")
        )
    })
}

/// What happens to repositories that bring tasks or settings.
fn moving_note(names: &[String]) -> String {
    let (become_part, its) = match names {
        [_] => ("becomes part of", "its"),
        _ => ("become part of", "their"),
    };
    format!(
        "{} {become_part} this project: {its} tasks move along onto this board, and this \
         project's settings apply from then on.",
        names.join(", ")
    )
}

fn pick_folders(
    draft: Rc<RefCell<Draft>>,
    model: Entity<AppModel>,
    adding_to: Option<Scope>,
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
            let m = model.read(cx);
            for path in paths {
                let refuse = |p| taken(m.projects(), m.workspaces(), adding_to, p);
                if let Err(e) = draft.add_folder(&path, m.projects(), &refuse) {
                    draft.error = Some(format!("{}: {e:#}", path.display()));
                }
            }
            window.refresh();
        });
    })
    .detach();
}

/// The projects of the ticked choices; picked folders become projects. After a failure it can
/// be run again: folders added by then are found as projects.
fn register(
    m: &mut AppModel,
    ticked: &[Choice],
    cx: &mut gpui_kit::gpui::Context<AppModel>,
) -> anyhow::Result<Vec<ProjectId>> {
    let mut projects = Vec::new();
    for choice in ticked {
        projects.push(match choice {
            Choice::Project(id) => *id,
            Choice::Folder { root, init } => {
                if *init && orch_git::Repo::open(root).is_err() {
                    orch_git::Repo::init(root).with_context(|| format!("{}", root.display()))?;
                }
                m.register_project(root, cx)?
            }
        });
    }
    Ok(projects)
}

/// The projects Halyard has among the choices.
fn known(ticked: &[Choice]) -> Vec<ProjectId> {
    ticked
        .iter()
        .filter_map(|c| match c {
            Choice::Project(p) => Some(*p),
            Choice::Folder { .. } => None,
        })
        .collect()
}

/// Add the picked folders as projects, then create the project and show it. After a failure
/// it can be run again.
fn create(
    model: &Entity<AppModel>,
    plan: Plan,
    ticked: &[Choice],
    agent: String,
    cx: &mut App,
) -> anyhow::Result<()> {
    model.update(cx, |m, cx| {
        let scope: Scope = match plan {
            Plan::Single(name) => {
                let id = register(m, ticked, cx)?[0];
                m.rename(id.into(), &name, cx)?;
                id.into()
            }
            Plan::Several(name) => {
                // Before any folder is touched.
                m.check_quiet(&known(ticked), cx)?;
                let projects = register(m, ticked, cx)?;
                m.save_workspace(
                    Workspace {
                        id: WorkspaceId::new(),
                        name,
                        projects,
                        orchestrator_agent: agent,
                        created_at: chrono::Utc::now(),
                    },
                    cx,
                )?
                .into()
            }
        };
        m.select_scope(scope, cx);
        Ok(())
    })
}

fn add(
    model: &Entity<AppModel>,
    scope: Scope,
    ticked: &[Choice],
    cx: &mut App,
) -> anyhow::Result<()> {
    model.update(cx, |m, cx| {
        // Before any folder is touched.
        m.check_may_add(scope, &known(ticked), cx)?;
        let projects = register(m, ticked, cx)?;
        m.add_repositories(scope, &projects, cx)
    })
}

/// A confirmation with a danger button; a failure stays in the dialog.
fn confirm(
    title: String,
    text: String,
    ok: &'static str,
    model: Entity<AppModel>,
    run: impl Fn(&mut AppModel, &mut gpui_kit::gpui::Context<AppModel>) -> anyhow::Result<()> + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let error: Rc<RefCell<Option<String>>> = Rc::default();
    let run = Rc::new(run);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let (model, shown, run) = (model.clone(), error.clone(), run.clone());
        alert
            .title(title.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(text.clone())
                    .when_some(error.borrow().clone(), |d, e| {
                        d.child(div().text_color(theme.danger).child(e))
                    }),
            )
            .show_cancel(true)
            .ok_text(ok)
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let res = model.update(cx, |m, cx| run(m, cx));
                let done = res.is_ok();
                *shown.borrow_mut() = res.err().map(|e| format!("{e:#}"));
                window.refresh();
                done
            })
    });
}

/// The remove button of a repository: it becomes a project of its own again.
pub fn ask_remove_repository(
    id: WorkspaceId,
    project: ProjectId,
    window: &mut Window,
    cx: &mut App,
) {
    let model = AppModel::global(cx);
    let m = model.read(cx);
    let (Some(name), Some(repository)) = (m.scope_name(id.into()), m.project(project)) else {
        return;
    };
    let repository = repository.name.clone();
    confirm(
        format!("Remove {repository} from {name}?"),
        "Its tasks and files stay; it becomes a project of its own again, with its own card. It \
         starts with a copy of this project's settings, except that auto-merge is off and the \
         values of credentials have to be entered again."
            .to_string(),
        "Remove repository",
        model,
        move |m, cx| m.remove_repository(id, project, cx),
        window,
        cx,
    );
}

/// "Split into single projects…": its repositories and tasks stay.
pub fn ask_split(id: WorkspaceId, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let Some(name) = model.read(cx).scope_name(id.into()) else {
        return;
    };
    confirm(
        format!("Split {name} into single projects?"),
        "Every repository becomes a project of its own; tasks and files stay. This project's \
         settings, handoff note and wrap-up text are deleted with it. Each repository starts \
         with a copy of them, except that auto-merge is off and the values of credentials have \
         to be entered again."
            .to_string(),
        "Split",
        model,
        move |m, cx| m.remove_workspace(id, cx),
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_about_what_moves_along_agrees_in_number() {
        assert!(moving_note(&["web".into()]).starts_with("web becomes part of this project: its"));
        let two = moving_note(&["web".into(), "api".into()]);
        assert!(two.starts_with("web, api become part of this project: their"));
    }

    #[test]
    fn repositories_that_asked_are_named_when_they_join_auto_merge() {
        let added = [
            ("web".to_string(), false),
            ("docs".to_string(), true),
            ("api".to_string(), false),
        ];
        let note = |names: &str| {
            Some(format!(
                "Auto-merge is on in this project, so finished tasks in {names} will be merged \
                 without asking."
            ))
        };
        assert_eq!(auto_merge_note(true, &added[..2]), note("web"));
        assert_eq!(auto_merge_note(true, &added), note("web, api"));
        assert_eq!(auto_merge_note(true, &added[1..2]), None);
        assert_eq!(auto_merge_note(true, &[]), None);
        assert_eq!(auto_merge_note(false, &added), None);
    }

    #[test]
    fn the_note_of_a_new_project_agrees_in_number() {
        let one = new_project_note(&["web".into()]);
        assert!(one.starts_with("web becomes part of the new project: its tasks"));
        assert!(one.contains("its own card goes away"));
        let two = new_project_note(&["web".into(), "api".into()]);
        assert!(two.starts_with("web, api become part of the new project: their tasks"));
        assert!(two.contains("their own cards go away"));
    }

    #[test]
    fn the_ticked_choices_and_the_name_decide_what_is_created() {
        let folder = |root: &str| Choice::Folder {
            root: root.into(),
            init: false,
        };
        let existing = Choice::Project(ProjectId::new());
        let plan = |ticked: &[Choice], name: &str| plan(ticked, name, |_| "web".into());
        assert_eq!(
            plan(&[], "Shop"),
            Err("Pick at least one repository.".into())
        );
        let one = [folder("/code/api")];
        assert_eq!(plan(&one, " Shop "), Ok(Plan::Single("Shop".into())));
        assert_eq!(plan(&one, "  "), Ok(Plan::Single("api".into())));
        let e = plan(std::slice::from_ref(&existing), "Shop").unwrap_err();
        assert!(e.starts_with("web is a project already."), "{e}");
        for second in [folder("/code/api"), Choice::Project(ProjectId::new())] {
            let two = [existing.clone(), second];
            assert_eq!(plan(&two, "Shop"), Ok(Plan::Several("Shop".into())));
            assert_eq!(plan(&two, " "), Err("Give the project a name.".into()));
        }
    }

    #[test]
    fn a_project_left_with_one_repository_is_offered_by_its_name() {
        let project = |name: &str| Project {
            id: ProjectId::new(),
            name: name.into(),
            root: PathBuf::from("/code").join(name),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        };
        let workspace = |name: &str, repos: &[&Project]| Workspace {
            id: WorkspaceId::new(),
            name: name.into(),
            projects: repos.iter().map(|p| p.id).collect(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        };
        let projects = [
            project("api"),
            project("web"),
            project("docs"),
            project("blog"),
        ];
        let [api, web, docs, blog] = &projects;
        let demo = workspace("demo", &[api]);
        let shop = workspace("shop", &[web, docs]);
        let all = [demo.clone(), shop.clone()];
        let labels = |adding_to| -> Vec<String> {
            offered(&projects, &all, adding_to)
                .into_iter()
                .map(|r| r.label)
                .collect()
        };
        let why = |adding_to, p: &Project| taken(&projects, &all, adding_to, p.id);
        // "New project" and "Add repository…" elsewhere offer it by its project's name.
        assert_eq!(labels(None), ["demo", "blog"]);
        assert_eq!(labels(Some(Scope::Project(blog.id))), ["demo"]);
        assert_eq!(labels(Some(shop.id.into())), ["demo", "blog"]);
        assert_eq!(why(None, api), None);
        // On itself it does not offer its own repository.
        assert_eq!(labels(Some(demo.id.into())), ["blog"]);
        assert_eq!(
            why(Some(demo.id.into()), api).unwrap(),
            "api already belongs to this project."
        );
        assert_eq!(
            why(None, web).unwrap(),
            "web already belongs to the project shop."
        );
        assert_eq!(
            why(Some(shop.id.into()), web).unwrap(),
            "web already belongs to this project."
        );
        assert_eq!(
            why(Some(Scope::Project(blog.id)), blog).unwrap(),
            "blog is this project's repository already."
        );
        // Ticked alone it is a project already, by that name.
        let e = plan(&[Choice::Project(api.id)], "x", |p| {
            project_name(&projects, &all, p)
        })
        .unwrap_err();
        assert!(e.starts_with("demo is a project already."), "{e}");
    }

    #[test]
    fn a_tick_clears_what_was_refused() {
        let choice = Choice::Project(ProjectId::new());
        for on in [true, false] {
            let mut d = Draft {
                error: Some("Pick at least one repository.".into()),
                ..Draft::default()
            };
            d.tick(choice.clone(), on);
            assert_eq!(d.error, None);
        }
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
        let grouped = make("grouped");
        orch_git::Repo::init(&known).unwrap();
        orch_git::Repo::init(&repo).unwrap();
        orch_git::Repo::init(&grouped).unwrap();
        let project = |name: &str, root: &Path| Project {
            id: ProjectId::new(),
            name: name.into(),
            root: root.to_path_buf(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        };
        let projects = [project("known", &known), project("grouped", &grouped)];
        let taken = |p: ProjectId| {
            (p == projects[1].id).then(|| "grouped already belongs to the project Shop.".into())
        };
        let mut d = Draft {
            rows: vec![Row {
                choice: Choice::Project(projects[0].id),
                label: "known".into(),
            }],
            ..Draft::default()
        };
        // A folder Halyard has as a project ticks that project; twice changes nothing.
        d.add_folder(&known, &projects, &taken).unwrap();
        d.add_folder(&known, &projects, &taken).unwrap();
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.ticked, [Choice::Project(projects[0].id)]);
        // A folder inside a repository stands for the repository.
        std::fs::create_dir(repo.join("src")).unwrap();
        d.add_folder(&repo.join("src"), &projects, &taken).unwrap();
        let root_of_new = repo.clone();
        let new = Choice::Folder {
            root: repo,
            init: false,
        };
        assert_eq!(d.ticked.last(), Some(&new));
        // Picked again after a failed attempt made it a project, it is still that one choice.
        let mut added = projects.to_vec();
        added.push(project("repo", &root_of_new));
        d.add_folder(&root_of_new, &added, &taken).unwrap();
        assert_eq!((d.rows.len(), d.ticked.len()), (2, 2));
        // Any other folder waits for the user's tick, and is not touched until then.
        d.add_folder(&plain, &projects, &taken).unwrap();
        assert_eq!((d.rows.len(), d.ticked.len()), (3, 2));
        assert!(!plain.join(".git").exists());
        // One that belongs to another project is refused, naming it.
        let e = d.add_folder(&grouped, &projects, &taken).unwrap_err();
        assert!(e.to_string().contains("the project Shop"), "{e}");
        assert_eq!(d.rows.len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
