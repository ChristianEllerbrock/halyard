# Halyard: notes for Claude

- UI conventions live in `docs/ui-design.md`. Read its "Visual conventions" section before changing any view.
- **Selection highlight:** always use `crate::format::selection_bg(&theme)` for selected or active rows (sidebar, lists, trees, Graph, file lists). Never `theme.list_active`, `list_hover` or `theme.muted` for selection; a selected row gets no hover effect.
- **Highlight only what the middle shows:** a row that opens a center tab is highlighted only while that tab is displayed (`AppModel::shows`). New center panels must report their view in `set_active`/`on_removed` with `AppModel::report_view`.
- **Saved layout:** a new panel type needs a `panel_name`, a `dump` with what it shows, and a builder in `layout::register` (plus a case in `layout::restorable`), or it is dropped from the saved layout.
- **Changelog:** a change that users notice adds a line under "Next build" in `CHANGELOG.md`, in the same commit. At a release that heading becomes "Build N (date)" first (`docs/packaging.md`).
- **Branches:** work on `develop`, never directly on `main`: every push to `main` publishes a release with the next build number (`docs/packaging.md`).
