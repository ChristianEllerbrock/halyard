//! The "CREDENTIALS" section of a project's or workspace's settings: its credential sets for
//! logging in to test environments.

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
    error: Option<String>,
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

    /// Names the workspace sets that the tasks of this project can use as well.
    fn shared(&self, cx: &Context<Self>) -> Option<String> {
        let Scope::Project(project) = self.scope else {
            return None;
        };
        let m = self.model.read(cx);
        let sets: Vec<String> = m
            .runtime()
            .usable_credential_sets(project, None)
            .into_iter()
            .filter(|(scope, _)| *scope != self.scope)
            .map(|(scope, s)| {
                let workspace = m.scope_name(scope).unwrap_or_default();
                format!("{} (workspace {workspace})", s.name)
            })
            .collect();
        (!sets.is_empty()).then(|| format!("Also usable here: {}", sets.join(", ")))
    }
}

impl Render for CredentialsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let scope = self.scope;
        let shared = self.shared(cx);
        let whose = match scope {
            Scope::Project(_) => "Only tasks of this repository can use these sets.",
            Scope::Workspace(_) => {
                "Tasks of all repositories in this workspace can use these sets; if a \
                 repository has its own set with the same name, its tasks use that one."
            }
        };
        let sets = self.model.read(cx).runtime().credential_sets(scope);
        let mut list = div().flex().flex_col().gap_2();
        for (ix, set) in sets.into_iter().enumerate() {
            let entered = set.entered();
            let some = set.fields.iter().any(|f| f.entered);
            let names: Vec<_> = set.fields.iter().map(|f| f.name.as_str()).collect();
            let (edit, forget, delete) = (set.name.clone(), set.name.clone(), set.name.clone());
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().child(set.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .font_family(theme.mono_font_family.clone())
                                    .child(names.join(", ")),
                            ),
                    )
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
                                this.error = res.err().map(|e| e.to_string());
                                cx.notify();
                            })),
                    ),
            );
        }
        let list = list
            .when_some(shared, |d, text| {
                d.child(div().text_sm().text_color(theme.muted_foreground).child(text))
            })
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
            .child(div().text_sm().text_color(theme.muted_foreground).child(format!(
                "For logging in to test environments. {whose} The AIs only see the names. A \
                 worker runs the command that needs them through Halyard, which passes the values \
                 to that command and hides them in its output. Values stay in memory until you \
                 quit. This prevents accidents, not misuse: use test accounts with few rights, and \
                 never type a password into the chat."
            )));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("CREDENTIALS"),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_sm().text_color(theme.danger).child(e))
            })
            .child(list)
    }
}
