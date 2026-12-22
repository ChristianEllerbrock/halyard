//! The Tools page of the settings dialog: the orchestrator's MCP tools, grouped by what
//! they do, as the AI sees them (from `orch_mcp::catalog`).

use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::gpui::{
    Context, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_mcp::catalog::{ToolDoc, ToolEffect, tool_catalog};

pub struct ToolsPanel {
    tools: Vec<ToolDoc>,
}

impl ToolsPanel {
    pub fn new() -> Self {
        Self {
            tools: tool_catalog(),
        }
    }
}

impl Default for ToolsPanel {
    fn default() -> Self {
        Self::new()
    }
}

fn group_title(text: &str, color: Hsla) -> Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(color)
        .child(text.to_string())
}

impl Render for ToolsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();

        let mut col = div()
            .w_full()
            .max_w(zpx(760.))
            .flex_none()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Orchestrator tools"),
            )
            .child(div().text_sm().text_color(muted).child(
                "The tools Halyard's MCP server gives the orchestrator AI, as the AI sees \
                 them. Workers do not get these tools; they work in their own git worktrees.",
            ));

        let groups = [
            (ToolEffect::Reads, "READS"),
            (ToolEffect::ChangesTasks, "CHANGES TASKS"),
            (ToolEffect::NeedsApproval, "NEEDS YOUR APPROVAL"),
        ];
        for (effect, title) in groups {
            let docs: Vec<&ToolDoc> = self.tools.iter().filter(|t| t.effect == effect).collect();
            if docs.is_empty() {
                continue;
            }
            col = col.child(group_title(title, muted));
            for doc in docs {
                let (badge, fg, bg) = match effect {
                    ToolEffect::Reads => ("read-only", muted, theme.muted),
                    ToolEffect::ChangesTasks => {
                        ("changes tasks", theme.warning, theme.warning.opacity(0.15))
                    }
                    ToolEffect::NeedsApproval => (
                        "needs your approval",
                        theme.danger,
                        theme.danger.opacity(0.15),
                    ),
                };
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(doc.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .px_1p5()
                                    .rounded_md()
                                    .text_color(fg)
                                    .bg(bg)
                                    .child(badge),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(doc.description.clone()),
                    );
                if effect == ToolEffect::NeedsApproval {
                    card = card.child(div().text_xs().text_color(muted).child(
                        "Unless the project allows auto-merge (Project \u{2192} Settings).",
                    ));
                }
                if doc.params.is_empty() {
                    card = card.child(div().text_xs().text_color(muted).child("No parameters."));
                } else {
                    let mut params = div().flex().flex_col().gap_1().pt_1();
                    for p in &doc.params {
                        params = params.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .text_xs()
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(mono.clone())
                                        .child(p.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(mono.clone())
                                        .text_color(muted)
                                        .child(p.ty.clone()),
                                )
                                .child(div().flex_none().w(zpx(52.)).child(if p.required {
                                    div().text_color(theme.foreground).child("required")
                                } else {
                                    div().text_color(muted).child("optional")
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(muted)
                                        .child(p.description.clone()),
                                ),
                        );
                    }
                    card = card.child(params);
                }
                col = col.child(card);
            }
        }

        div()
            .id("tools-panel")
            .size_full()
            .bg(theme.background)
            .overflow_y_scroll()
            .child(col)
    }
}
