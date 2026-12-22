//! The dialog to create, change and enter a credential set (see `orch_runtime::credentials`).

use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Entity, Focusable as _, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::Scope;
use orch_runtime::credentials::{CredentialField, FieldInput, MASK, MIN_MASKED};
use std::cell::RefCell;
use std::rc::Rc;

struct Row {
    name: Entity<InputState>,
    value: Entity<InputState>,
    hidden: bool,
    /// The variable whose value Halyard has; it is kept while the field stays empty.
    entered: Option<String>,
}

impl Row {
    fn new(field: Option<&CredentialField>, hint: &str, window: &mut Window, cx: &mut App) -> Self {
        let entered = field.filter(|f| f.entered).map(|f| f.name.clone());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(hint.to_string())
                .default_value(field.map(|f| f.name.clone()).unwrap_or_default())
        });
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(if entered.is_some() {
                    "Entered. Leave empty to keep it"
                } else {
                    "Value"
                })
        });
        Self {
            name,
            value,
            hidden: field.is_none_or(|f| f.hidden),
            entered,
        }
    }
}

struct Draft {
    rows: Vec<Row>,
    error: Option<String>,
}

/// Create a credential set for `scope`, or change and enter the one named `set`.
pub fn ask(scope: Scope, set: Option<String>, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let old = set.as_ref().and_then(|name| {
        let sets = model.read(cx).runtime().credential_sets(scope);
        sets.into_iter().find(|s| s.name == *name)
    });
    if set.is_some() && old.is_none() {
        return;
    }
    let who = {
        let name = model.read(cx).scope_name(scope).unwrap_or_default();
        match scope {
            Scope::Project(_) => format!("Workers of {name}"),
            Scope::Workspace(_) => format!("Workers of all repositories in {name}"),
        }
    };
    let rows: Vec<Row> = match &old {
        Some(s) => s
            .fields
            .iter()
            .map(|f| Row::new(Some(f), "", window, cx))
            .collect(),
        None => ["e.g. STAGING_USER", "e.g. STAGING_PASSWORD"]
            .iter()
            .map(|hint| Row::new(None, hint, window, cx))
            .collect(),
    };
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Name, e.g. staging")
            .default_value(set.clone().unwrap_or_default())
    });
    let title = match &set {
        Some(s) => format!("Credentials: {s}"),
        None => "Add credentials".to_string(),
    };
    // For a set that exists, the first value to enter.
    let first = rows.iter().find(|r| r.entered.is_none());
    let focus = match (&old, first) {
        (Some(_), Some(row)) => row.value.focus_handle(cx),
        _ => name.focus_handle(cx),
    };
    let draft = Rc::new(RefCell::new(Draft { rows, error: None }));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let mut fields = div().flex().flex_col().gap_2();
        let mut short = false;
        let count = draft.borrow().rows.len();
        for (ix, row) in draft.borrow().rows.iter().enumerate() {
            let len = row.value.read(cx).value().len();
            short |= row.hidden && len > 0 && len < MIN_MASKED;
            let (toggle, remove) = (draft.clone(), draft.clone());
            fields = fields.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&row.name)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&row.value).mask_toggle()),
                    )
                    .child(
                        Checkbox::new(("credential-hidden", ix))
                            .checked(row.hidden)
                            .label("Hide")
                            .on_click(move |on, window, _| {
                                toggle.borrow_mut().rows[ix].hidden = *on;
                                window.refresh();
                            }),
                    )
                    .when(count > 1, |d| {
                        d.child(
                            Button::new(("credential-remove", ix))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Trash)
                                .tooltip("Remove this variable")
                                .on_click(move |_, window, _| {
                                    remove.borrow_mut().rows.remove(ix);
                                    window.refresh();
                                }),
                        )
                    }),
            );
        }
        let add = draft.clone();
        let note = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(note(format!(
                "{who} can run commands with these environment variables. The values stay in \
                 memory until you quit Halyard and are never saved; the names are."
            )))
            .child(Input::new(&name))
            .child(
                div()
                    .id("credential-fields")
                    .max_h(zpx(300.))
                    .overflow_y_scroll()
                    .child(fields),
            )
            .child(
                div().flex().flex_row().child(
                    Button::new("credential-add")
                        .small()
                        .icon(IconName::Plus)
                        .label("Add variable")
                        .on_click(move |_, window, cx| {
                            let row = Row::new(None, "Name", window, cx);
                            add.borrow_mut().rows.push(row);
                            window.refresh();
                        }),
                ),
            )
            .child(note(format!(
                "Hidden values show as {MASK} in the output the AIs get. Untick \"Hide\" for a \
                 user name like \"test\", or that word is hidden everywhere."
            )))
            .when(short, |d| {
                d.child(div().text_xs().text_color(theme.warning).child(format!(
                    "A value shorter than {MIN_MASKED} characters can't be hidden in output."
                )))
            })
            .when_some(draft.borrow().error.clone(), |d, e| {
                d.child(div().text_color(theme.danger).child(e))
            });
        let (model, draft, name, set) = (model.clone(), draft.clone(), name.clone(), set.clone());
        alert
            .title(title.clone())
            .width(zpx(600.))
            // Escape would throw away what was typed.
            .keyboard(false)
            .child(body)
            .show_cancel(true)
            .ok_text("Save")
            .on_ok(move |_, window, cx| {
                let mut fields = Vec::new();
                let mut moved = None;
                for row in &draft.borrow().rows {
                    let field = row.name.read(cx).value().trim().to_string();
                    let value = row.value.read(cx).value().to_string();
                    if field.is_empty() && value.is_empty() && row.entered.is_none() {
                        continue; // a line left empty
                    }
                    // The runtime finds a kept value by the variable's name.
                    if value.is_empty() && row.entered.as_ref().is_some_and(|e| *e != field) {
                        moved = Some(field.clone());
                    }
                    fields.push(FieldInput {
                        name: field,
                        hidden: row.hidden,
                        value: Some(value.into())
                            .filter(|v: &zeroize::Zeroizing<String>| !v.is_empty()),
                    });
                }
                let res = match moved {
                    Some(f) => Err(format!("Enter the value of {f} again: its name changed.")),
                    None => model
                        .read(cx)
                        .runtime()
                        .save_credential_set(
                            scope,
                            set.as_deref(),
                            name.read(cx).value().trim(),
                            fields,
                        )
                        .map_err(|e| format!("{e:#}")),
                };
                let done = res.is_ok();
                draft.borrow_mut().error = res.err();
                window.refresh();
                done
            })
    });
    window.focus(&focus, cx);
}
