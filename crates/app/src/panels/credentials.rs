//! The "Credentials" section of the "Project settings" page: the project's credential sets
//! for logging in to test environments.

use crate::panels::settings_ui as ui;
use crate::state::AppModel;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window, div,
};
use orch_core::model::Scope;

pub struct CredentialsSection {
    scope: Scope,
    model: Entity<AppModel>,
    /// The set that could not be removed, and why.
    error: Option<(String, String)>,
}

impl CredentialsSection {
    pub fn new(scope: Scope, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            scope,
            model,
            error: None,
        }
    }
}

impl Render for CredentialsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let scope = self.scope;
        let sets = self.model.read(cx).runtime().credential_sets(scope);
        let mut rows = Vec::new();
        for (ix, set) in sets.into_iter().enumerate() {
            let entered = set.entered();
            let some = set.fields.iter().any(|f| f.entered);
            let names: Vec<_> = set.fields.iter().map(|f| f.name.as_str()).collect();
            let (edit, forget, delete) = (set.name.clone(), set.name.clone(), set.name.clone());
            let controls = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(if entered {
                            theme.success
                        } else {
                            theme.muted_foreground
                        })
                        .child(if entered { "Entered" } else { "Not entered" }),
                )
                .child(
                    Button::new(("credentials-edit", ix))
                        .small()
                        .outline()
                        .label(if entered {
                            "Change\u{2026}"
                        } else {
                            "Enter\u{2026}"
                        })
                        .on_click(move |_, window, cx| {
                            let set = Some(edit.clone());
                            crate::credentials_dialog::ask(scope, set, window, cx)
                        }),
                )
                .when(some, |d| {
                    d.child(
                        Button::new(("credentials-forget", ix))
                            .small()
                            .ghost()
                            .label("Forget")
                            .tooltip("Drop the values now, keep the names")
                            .on_click(move |_, _, cx| {
                                let model = AppModel::global(cx);
                                let rt = model.read(cx).runtime().clone();
                                rt.forget_credentials(scope, &forget);
                            }),
                    )
                })
                .child(
                    Button::new(("credentials-delete", ix))
                        .small()
                        .ghost()
                        .icon(IconName::Trash)
                        .tooltip("Remove this set")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let rt = this.model.read(cx).runtime().clone();
                            let res = rt.delete_credential_set(scope, &delete);
                            this.error = res.err().map(|e| (delete.clone(), e.to_string()));
                            cx.notify();
                        })),
                );
            let mut row = ui::row(
                ui::label_mono(set.name.clone(), names.join(", "), &theme),
                controls,
            );
            if let Some((failed, why)) = &self.error
                && *failed == set.name
            {
                row = row.child(ui::error(why.clone(), &theme));
            }
            rows.push(row);
        }
        rows.push(
            ui::block()
                .child(
                    div().flex().flex_row().child(
                        Button::new("credentials-add")
                            .small()
                            .outline()
                            .icon(IconName::Plus)
                            .label("Add credentials\u{2026}")
                            .on_click(move |_, window, cx| {
                                crate::credentials_dialog::ask(scope, None, window, cx)
                            }),
                    ),
                )
                .child(ui::explanation(
                    "Only tasks of this project can use these sets, in all its repositories. \
                     The AIs only see the names. A worker runs the command that needs them \
                     through Halyard, which passes the values to that command and hides them in \
                     its output. Values stay in memory until you quit. This prevents accidents, \
                     not misuse: use test accounts with few rights, and never type a password \
                     into the chat.",
                    &theme,
                )),
        );
        ui::section(
            "Credentials",
            Some("For logging in to test environments."),
            ui::card(rows, &theme),
            &theme,
        )
    }
}
