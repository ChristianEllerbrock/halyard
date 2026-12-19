# Halyard: notes for Claude

- UI conventions live in `docs/ui-design.md`. Read its "Visual conventions" section before changing any view.
- **Selection highlight:** always use `crate::format::selection_bg(&theme)` for selected or active rows (sidebar, lists, trees, Graph, file lists). Never `theme.list_active`, `list_hover` or `theme.muted` for selection; a selected row gets no hover effect.
