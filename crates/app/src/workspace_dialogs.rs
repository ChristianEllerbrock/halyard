//! The dialogs to create and to delete a workspace.

use crate::state::AppModel;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{App, AppContext as _, ParentElement as _, Styled as _, Window, div};
use orch_core::model::{ProjectId, Workspace, WorkspaceId};
use std::cell::RefCell;
use std::rc::Rc;

/// "New workspace…": a name and the projects that belong to it (the selected one is ticked).
pub fn ask_new(window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let (projects, selected, agent) = {
        let m = model.read(cx);
        let projects: Vec<(ProjectId, String)> = m
            .projects()
            .iter()
            .map(|p| (p.id, p.name.clone()))
            .collect();
        let selected = m.selected_project();
        let agent = selected
            .and_then(|p| m.scope_agent(p.into()))
            .unwrap_or_else(|| "claude".into());
        (projects, selected, agent)
    };
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, e.g. Shop"));
    let ticked: Rc<RefCell<Vec<ProjectId>>> = Rc::new(RefCell::new(selected.into_iter().collect()));
    let error: Rc<RefCell<Option<String>>> = Rc::default();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let mut checks = div().flex().flex_col().gap_2();
        for (ix, (pid, project)) in projects.iter().enumerate() {
            let (pid, ticked) = (*pid, ticked.clone());
            let on = ticked.borrow().contains(&pid);
            checks = checks.child(
                Checkbox::new(("new-workspace-repo", ix))
                    .checked(on)
                    .label(project.clone())
                    .on_click(move |checked, window, _| {
                        let mut list = ticked.borrow_mut();
                        list.retain(|p| *p != pid);
                        if *checked {
                            list.push(pid);
                        }
                        window.refresh();
                    }),
            );
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(
                "One orchestrator plans work across the repositories you pick. Each task still \
                 runs in one repository and is merged there.",
            )
            .child(Input::new(&name))
            .child(checks)
            .when_some(error.borrow().clone(), |d, e| {
                d.child(div().text_color(theme.danger).child(e))
            });
        let (name, ticked, error) = (name.clone(), ticked.clone(), error.clone());
        let (model, agent) = (model.clone(), agent.clone());
        alert
            .title("New workspace")
            .child(body)
            .show_cancel(true)
            .ok_text("Create workspace")
            .on_ok(move |_, window, cx| {
                let projects = ticked.borrow().clone();
                let res = if projects.len() < 2 {
                    Err("Pick at least two repositories.".to_string())
                } else {
                    let w = Workspace {
                        id: WorkspaceId::new(),
                        name: name.read(cx).value().to_string(),
                        projects,
                        orchestrator_agent: agent.clone(),
                        created_at: chrono::Utc::now(),
                    };
                    model.update(cx, |m, cx| {
                        let id = m.save_workspace(w, cx).map_err(|e| format!("{e:#}"))?;
                        m.select_scope(id.into(), cx);
                        Ok(())
                    })
                };
                let done = res.is_ok();
                *error.borrow_mut() = res.err();
                window.refresh();
                done
            })
    });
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
