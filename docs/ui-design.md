# UI design notes

These notes come from looking at orchestrator.inc (docs v0.13.3) and zed.dev (agent panel, git and parallel-agents docs) on 2026-12-18. Both are used only as inspiration: we copy no branding, assets or names.

## Layout (dock)
- **Left: Project sidebar**, showing only the selected project: a project switcher (its menu lists all projects and "Add repo…"), the fixed entries **Board**, **Graph**, **Stats** and **Settings**, then the project's tasks. Each task row: status dot, number pill (`#12`), title and run time, with the agent and model below in small muted text. (The Git tab was dropped: the Graph and the Inspector show branches, tags and changes.)
- **Branch menu:** under the project switcher (in a workspace: under each repository) stands the branch checked out in the project folder. Its menu switches to another local branch, one that is only on the remote, or a new one; task branches (`halyard/…`) are left out. A task remembers the branch checked out when it was created (`Task::base`, "Merges into" in the Inspector): it starts from it, also after a switch, and can be merged only while that branch is checked out. The menu shows how many open tasks belong to another branch. Uncommitted changes come along with a switch; git refuses it when they would be overwritten.
- **Task numbers:** every task gets a per-project number (#1, #2, … in creation order; `Store::insert_task` assigns it). It shows as a pill (`format::number_pill`) in the sidebar, on board cards, in the thread tab and header, and in the Inspector; commits read `#12 Title [halyard task 1a2b3c4d]` and merge commits `Merge #12: Title`. The orchestrator sees the numbers and is told not to put its own prefixes ("A:") in titles.
- **Task model:** the model a task was given, else the one its CLI reported at session start (`AppModel::task_model`).
- **Center: tabs** of the selected project only: Board, Graph, task threads, diffs and files. Switching projects hides the other projects' tabs and brings back this project's. Board, Shell and the side panels have no close button; every other tab does.
- **Right: Inspector** for the selected task: state, agent, branch, cost, changed files (diff stat), and actions (Merge, Send follow-up, Cancel, Retry). This follows orchestrator.inc's Summary tab.
- **Bottom: Terminals.** One tab for the orchestrator CLI and one per interactive agent. The **Shell** tab has a login shell for every project, in the project's folder (`TerminalPanel::shell`): it starts when the project is first shown, follows the project in focus (in a workspace: its repository in focus, as the Graph) and keeps running while another one is shown. One that was exited starts anew on coming back.
- **Status bar:** the counts of running and needs-you tasks, the MCP server status and the total cost.
- **Keyboard-first:** a command palette on cmd-k/cmd-shift-p. Every action is reachable from it.

## Visual conventions
- **Selection highlight:** every selected or active row uses `format::selection_bg(theme)`, the theme's primary color at 25 % opacity. That covers sidebar entries (Board, Graph), tasks, the selected Graph row and files in the commit details. Do not use `theme.list_active`/`list_hover` or `theme.muted` for selection: they are too faint on the dark panels. A selected row shows no hover effect, so the hover color cannot hide the selection.
- **One highlight per sidebar, tied to the middle:** a sidebar or list row that opens a center tab is highlighted only while that tab is the one displayed (`AppModel::shows(&target)` / `center_view()`). Each center panel reports what it shows from its `set_active` and `on_removed` via `AppModel::report_view`. So with the Graph displayed, only "Graph" and the Git row that selected the Graph row are highlighted; a task lights up only while its thread is shown, a file only while it or its diff is shown. Rows inside the displayed view itself (the Graph's selected row) keep their own selection.

## Board
- Inspired by orchestrator.inc's board. Lanes are **derived** from task state rather than stored separately:
  - **Queued** = Note or Backlog
  - **Working** = Running
  - **Needs you** = Failed
  - **In review** = Review
  - **Ready to merge** = tasks with a pending merge approval (green Merge button on the card)
  - **Done** = Done or Cancelled. A footer bar ("Done" with a count, Archive icon) toggles the Done lane, which shows the 10 most recent.
- Each lane header has a colored dot (muted, blue, red, amber, green), the title and the count.
- **Cards** show one unit of work, in a rounded, bordered card:
  - Body: an agent avatar (one letter on a color picked from the agent name), the number pill, the title (two lines at most, ending in "…" when cut), the branch in mono font, and a meta row with the model and the cost or tokens. While the task is worked on, that row shows on its right how long the agent has worked, to the second ("1h 5m 12s"; the same clock as in the sidebar: all runs of the task added up).
  - Footer: a status line colored by the lane, with an icon, and the time ("now", "5m ago", "2h ago", "3d ago"). For Working tasks the status is the **live activity** ("Editing main.rs", "Running cargo test", "Planning") and the time is the last activity. Other lanes show "Awaiting review", "Merge requested", "Merged", the first line of the error, and so on.
  - Ready-to-merge cards carry a green Merge button and a Decline button.
  - Failed cards have a red tint and border; Ready-to-merge cards have a green border. A selected card uses the standard selection highlight and has no hover effect.
- **Dependencies:** a task with known dependencies (`depends_on`; deleted tasks are ignored) gets an "after" row below the meta row: a muted "after" label and one chip per dependency (three at most, then a muted "+N").
  - A chip shows the dependency's title (24 characters, then an ellipsis). A dependency is satisfied once its task is in review or done: the chip then has a green check and muted text. Otherwise it has a dot in the dependency's lane color and normal text.
  - Clicking a chip selects that task; it does not select the card.
  - The status of a Queued card names what it waits for: "Waiting on <title>", "Waiting on <title> +N" for more, or "Ready to start" when every dependency is satisfied.
  - Hovering a card gives the cards it depends on, and the cards that depend on it, an info-colored (blue) border. This relation highlight is not a selection: a selected card keeps its selection background.
- Clicking a card opens its Thread tab and selects it in the Inspector.
- **Notes:** "+" on the Queued header opens a dialog (`note_dialog.rs`: Bug or Task, title, text, and in a workspace the repository) and stores a note for the orchestrator: a task in the state `Note`, with its number but no agent, which nothing can start.
  - Its card is dashed, comes before the queued tasks and shows a Bug or Task label. Clicking it (or its sidebar row) opens the dialog to change or delete it. Escape does not close the dialog, so typed text is not lost.
  - "Hand to orchestrator" types a request into the running orchestrator, or starts one with it (`Workspace::hand_over`); the button then reads "Hand over again" until the note is planned.
  - The orchestrator also sees open notes by itself (session start, `list_tasks`, `open_notes` in `wait_for_tasks`) and makes one a task with `create_task`'s `note`. The task keeps the note's number, and the Inspector shows the user's text as "Your note".
- The button at the right of a card's footer (panel icon, "Open next to the Inspector") opens the thread in a tab of the right dock instead (`AppModel::open_beside`), so the Board stays in sight, and selects the task in the Inspector. One such tab is reused; one with an unsent follow-up is kept and a second opens. The tab goes and comes back with its project, like the center tabs, and never counts as the displayed view (`ThreadPanel::set_in_center`).
- With two or more tasks, the Working lane's header has two buttons: **Open all as tabs** and **Open all side by side** (`ModelEvent::OpenThreads`, `Workspace::open_threads`). Side by side, up to three threads sit in a row and up to six in two rows (`arrange::splits`); more stay tabs. The first shares its pane with the Board. Both buttons first gather all open threads next to the Board, so tabs undoes a split.

## Thread view (agent conversation)
- A structured timeline:
  - user prompts as right-aligned bubbles
  - assistant text as markdown
  - tool calls as compact collapsible rows (icon, tool name and a one-line input summary, expanding to show input and output), with errors in red
  - the final result as a summary card with cost and tokens
- Streaming deltas are appended in place, and the view auto-scrolls while you're at the bottom.
- At the bottom is a follow-up input box (send_message), enabled while the task is in review.
- Later: a Chat/Terminal toggle per task, using the same worktree.

## Review and merge
- Changed files are shown as a summary list above the diff. The diff is unified first; split view comes later.
- Merge needs explicit approval. A request from the orchestrator shows as a "Ready to merge" card plus a dialog: Approve, Decline, or View diff.

## File view

- A Markdown file (`.md`, `.markdown`) has a Preview button in the file header, as in Zed; it switches to the rendered file, and Source switches back. The choice is part of the saved layout. Reload reloads either view.

## Task threads

Modeled on Zed's agent panel (`panels/thread.rs`, tool recognition in `panels/tool_view.rs`):

- Your messages and the task prompt: a bordered box, rendered as Markdown; past 10 lines it stops with "Show more (N lines)".
- The agent's answers: plain Markdown, no card.
- The header's arrow buttons scroll to the start and to the bottom of the thread.
- Each tool call is one line: chevron, icon, verb, target (`Read hello.js`, `Run git status`). A file target is relative to the worktree and opens the file on click (a merged task opens the project's copy). A spinner shows while it runs, a red mark when it failed.
- Opened, a line shows what matters for that tool: Edit a red/green diff, Write the file (Markdown rendered, code highlighted), Run the output, a plan its checklist, unknown tools their pretty-printed input. Long content stops after a few lines with "Show all N lines".
- Edits, writes and plans start open, failed tools too; the rest start closed. Two or more reads/searches/listings in a row fold into one line ("Read 3 files, searched once").
- Thinking is one collapsed "Thinking" line, hidden when the CLI sent no text.
- The Project tab's task rows show the same time on the right. Time counts each run from its first event to its result, and counts up live while the agent works (`run_clock.rs`).
- The header shows agent · model · branch · state · time · tokens · cost, totaled over all runs (the first and each follow-up), plus "N runs" when there are several. A failed run leaves a red "Failed" line where it ended; a successful one leaves nothing.
- The CLIs name tools differently (claude `Bash/Read/Edit`, grok `grep/search_replace`, agy `run_command/edit_file`, copilot `bash/view/create`); `tool_view::classify` maps them. Add a name there when a new tool shows up as a wrench.

## Credentials for test environments

Rule: no AI sees a value, and Halyard never saves one. Whatever an AI reads ends up in our database, in its CLI's session files and at its provider (`orch_runtime::credentials`).

- **Sets** belong to a workspace or a project (section CREDENTIALS in the settings of either, `panels/credentials.rs`): a name and environment variables. A task can use its project's sets and those of its workspace; of two with the same name, the project's own counts. The names are saved in the settings table (`Scope::key("credentials")`), the values stay in memory until Halyard quits, or until "Forget".
- **Use:** a worker runs `"$HALYARD" with <set> -- <command>`. That process asks Halyard over loopback with a token that is valid while the task runs, starts the command with the variables and replaces hidden values in its output with `•••`, also URL-encoded, JSON-escaped, in Base64 and as `user:password` in Base64. Values under 4 characters can't be masked.
- **Missing values:** the command waits 90 seconds at a time (exit code 75, the worker runs it again). The task moves to "Needs you" with "Enter…" on its card and in the Inspector.
- **Safety nets:** events and results are masked before they are stored; a follow-up message with a value is refused; files or commits with a value are neither committed by Halyard nor merged.
- **Limits:** a program that gets a value can pass it on, and nothing finds one in a screenshot, a trace or a saved login. `halyard run` (no window) offers no credentials.
- New text that holds what an agent or the user wrote goes through `Runtime::emit` or `Runtime::masked` before it is stored.

## Graph tab

A table, as in GitKraken (`panels/history.rs`, column model in `graph_columns.rs`): Branch / Tag, Graph, Commit message, Author, Date and SHA. Drag a header edge to resize a column; Commit message takes what is left (columns right of it are resized from their left edge). Right-click the header to show or hide columns (Commit message always shows; SHA starts hidden) or to reset the widths. The Graph column is as wide as its lanes need until it is dragged. Widths and visibility are shared by all Graph tabs and saved in the settings table (`graph.columns`).

Branches and tags stand on the color of their branch line: the full color for what is checked out, a tint for the others. A line in the same color, full or faded, leads from the labels to the commit's dot (`ref_line`), below the lanes it crosses. A branch shows where it is with icons after its name (`with_remotes`): a laptop for here, a cloud for a remote. A local branch and the remote ones of the same name on the same commit are one label; on different commits each has its own. A remote branch is shown without "origin/" (another remote keeps its name); the tooltip has the full names. A commit with several shows the first and "+N"; hovering "+N" lists the others with their full names, and they work like the first (double-click checks out, a task branch opens its task).

The graph itself has only dots in the color of their branch line: smaller ones for merges, a gray ring around the commit that is checked out, an empty circle for uncommitted changes. A branch keeps its lane and color down to the commit it started from and ends in that dot (`graph.rs`); bends leave a dot sideways and round off into the lane. Who made a commit stands before its message, without a border: a person's Gravatar picture, else their initials (`avatars.rs`) on a color that is the same in every repository (`format::person_color`, from the email; `.mailmap` applies); an agent's letter on the color of its Board avatar. Only the SHA-256 of an address goes to gravatar.com, once per run and only for authors on screen. "Pictures from gravatar.com" in the header's right-click menu turns it off (`graph.gravatar`).

Double-click a branch label, or right-click a row with branches ("Check out develop"), to check a branch out; both use the same switch as the sidebar's branch menu (`AppModel::switch_branch`). Not offered: the current branch, task branches, and a remote branch that has a local one. A refused switch says why above the table, too.

**Create branch here** (right-click a commit; `HistoryPanel::ask_new_branch`, `SwitchTo::NewAt`): a field for the name opens at the left of the commit's row, over the Branch / Tag column and, when that is narrow or hidden, the Graph column. Enter creates the branch and checks it out, as in GitKraken; uncommitted changes come along, and git refuses when they would be overwritten. Escape, a click elsewhere or Enter without a name cancels. When it is refused, the reason stands above the table and the field stays open.

**Explain** (right-click a commit; `explain.rs`, `Runtime::explain_commit`): a dialog with an explanation by the AI chosen as orchestrator for the project or workspace shown, on its default model. It is a separate run, so it works without a running orchestrator and never types into one. The AI gets the message and the diff (100 KB at most) and may only read files (`orch_agents::read_only`). The footer names the AI and the model it reported (agy reports none: the default model set for it, else "its default model"). Closing the dialog stops the run; a finished explanation is kept until Halyard quits, and "Explain again" asks anew.

**Reset** (right-click a commit; `reset.rs`, `Repo::reset`): "Reset develop to this commit" moves the branch checked out, with git's three ways in a submenu: Soft, Mixed and Hard. Soft and Mixed keep every change and run at once. Hard first asks, and says how many commits leave the branch and which files lose uncommitted changes. **Undo reset** at the right of the bar above the table (`Repo::undo_reset`) puts the branch, the index and discarded changes back, for the last reset first; it shows while the branch is where the reset put it, until Halyard quits (`AppModel::last_reset`). Before a hard reset the uncommitted changes are kept as a stash commit outside the stash list; that fails only with merge conflicts, and the question says so. Undoing one is refused while there are newer uncommitted changes. Refused when another branch was checked out in the meantime. Not offered when no branch is checked out.

**Rebase** (right-click a commit; `rebase.rs`, `Repo::rebase`): "Rebase develop onto this commit" puts the commits of the branch checked out that the clicked one does not have on top of it. Not offered on commits the branch contains already, nor when no branch is checked out. Runs at once, but asks first when it replaces commits that a remote has (Push never forces) or that running or reviewed tasks started from. Refused with uncommitted changes; with conflicts everything is put back and the message names the files. Other branches never move. **Undo rebase** stands where "Undo reset" does and works the same way.

**Interactive rebase** (`panels/rebase.rs`; what goes into what is in `rebase_plan.rs`, git's part in `Repo::rebase_steps`): "Interactive rebase of develop onto this commit…" opens a center tab with the commits after the clicked one, newest first as in the Graph. Not offered on the commit the branch is on, nor when no branch is checked out. Each row has a dropdown: Pick, Reword (opens a field with the message below the row), Squash (goes into the next commit below that stays; the row is indented and names it; the messages are joined unless that commit is reworded) and Drop (struck through). Rows are dragged, with a line where they land, or moved with Cmd+↑/↓ (Ctrl elsewhere); P, R, S and D choose for the selected row. Nothing changes before "Start Rebase", which asks in the same cases as Rebase, counting only the commits from the first change on, and is off while the steps make no sense or change nothing; a line above the shortcuts says why. When the branch moves meanwhile, the tab says so and only "Reset" goes on. After a conflict everything is put back, the message names the commit and files, and the arrangement stays. Merge commits are not kept, which a line says. When done, the tab closes and the Graph offers "Undo rebase". A tab restored at the next start begins with all commits picked.

**Delete commit** (`rebase::delete`, `Repo::delete_commit`): only on commits the branch checked out contains, not on merge commits nor the first one. Always asks, naming the commit and how many after it are made again, with the same warnings as Rebase. Later merge commits stay merge commits. Refusals and conflicts are as with Rebase; **Undo delete** stands where "Undo rebase" does.

**Tags** (right-click a commit; `tag_dialog.rs`, `Repo::create_tag`, `Repo::push_tag`): "Create tag…" asks for a name and an optional message. With a message the tag is annotated (and signed if git is set to), without one it is lightweight; a line in the dialog says which. "Push the tag to origin" is ticked at first, and the button then says "Create and push". The dialog stays open with git's reason when the tag can't be created. A commit with tags also has "Push tag v1.0 to origin" for each. The remote is `remote.pushDefault`, else `origin`, else the only one; without one there is no push. A push is a job of `fetch.rs`: it waits for one that is running, the bar above the table says how it went, and it never replaces another tag of that name. "Delete tag v1.0…" asks first: "Also delete it on origin" is not ticked, and a line says that the next fetch then brings back a tag origin has. Ticked, it is a job like the push (`Repo::delete_pushed_tag`): first there, then here, so a refusal leaves both; another tag of that name there is never deleted.

**Pull and Push** stand beside Fetch in the bar above the table and are for the branch checked out (`orch_git::Repo::sync`). They show how many commits are waiting, as of the last fetch; the tooltip names both branches. Push never forces, creates a branch the remote does not have yet, and refuses one that follows a remote branch of another name (as git does). Pull fetches, then fast-forwards, else merges, or rebases if git is set to (`pull.rebase`); with conflicts everything is put back. What fails while fetching or pushing is said in the bar, a refused merge where a refused branch switch is.

**Fetching** (`fetch.rs`, `orch_git::Repo::fetch`): a repository with remotes has "Fetch" in that bar and when the last fetch was, by any program (git's `FETCH_HEAD`). The selected project is also fetched by itself when nobody did for 5 minutes; the settings' Git page changes that to 1, 10 or off (`git.fetch_minutes`). A fetch moves only remote branches (and adds their tags) and never asks for a login. The bar says why one failed; after a refused login there is no automatic try until a fetch works again, so that no account gets locked.

## Commit details (Inspector)

Clicking a commit (or WIP) in the Graph, or moving to it with the arrow keys, shows it in the Inspector and brings the Inspector's tab to the front if a thread opened next to it covers it (`panels/commit_details.rs`, list logic in `panels/file_list.rs`), modeled on GitKraken:

**A commit** (`panels/commit_details/commit.rs`), from top to bottom:

- "commit: 26dec7a" and a button that opens all changes in one diff.
- The message in a frame that scrolls; dragging its lower edge resizes it (`inspector.message_height`).
- The author with the picture from the Graph, the time, links to the parents, and the Halyard task that made it.
- Change summary with icons: ✎ N modified, + N added, − N deleted, → N renamed; the line totals; a magnifier that shows the filter (and in the tree one that opens or closes all folders).
- Sort A→Z / Z→A, **Path | Tree**, **View all files** (every file of the commit, unchanged ones muted; folders start folded). The three options are kept across restarts. Clicking an unchanged file opens it as it was in that commit (tab "name @ c73e6ec", read-only); its header's "Open current version" opens the file on disk.

**Two commits** (`panels/commit_details/compare.rs`, `Repo::compare`): with one selected, a click on another with Cmd (Ctrl on Linux) or Shift, or "Compare with 26dec7a" in its right-click menu, selects both (`HistoryRev::Compare`). A third such click replaces the second; one on a selected commit takes it out. The Inspector shows "0d641b6 → 26dec7a", the two commits (a click shows one alone), and the same file list as for a commit. The one further down in the Graph is always "From", and the files are those that differ between the two states, also for commits on different branches. The uncommitted changes can't be compared this way.

**File lists** (commits and uncommitted changes):

- Rows read "folder/**name**" behind the status icon, with the lines added and removed at the right ("+254 −0"; nothing for binary files). When it gets narrow the folder is shortened first, then the name. Only the list scrolls.
- A click on a file shows it in the middle; a click on the file shown there closes its tab and goes back to the Graph (`CommitDetailsView::toggle_file`). A double click counts as one.
- **Filter files** narrows by path (any case) while its field is open; in the tree every folder opens while filtering.
- Tree: folders first, each with its change counts (✎ 9 + 1); click a folder to fold it. Lists stop at 2000 rows.

**Uncommitted changes** (WIP; `panels/commit_details/wip.rs`) fill the whole Inspector, laid out as in GitKraken:

- Header: a red button that discards all changes (asks first), "2 file changes on `develop`", and all changes in one diff.
- Sort, **Path | Tree**, and on the right a magnifier that shows the filter (and in the tree one that opens or closes all folders).
- **Unstaged files** and **Staged files** share the height and scroll on their own; a click on a title folds its list. The button to stage or unstage one appears under the pointer.
- The commit box; dragging its upper edge resizes it (`inspector.commit_height`). Summary and description share one frame, with the characters left of 72. The button says what is missing ("Stage changes to commit", "Type a message to commit").
- **Amend previous commit** brings the last message, unless one was typed, and warns when that commit is on a remote. It is refused when another commit came in between.
- The sparkles icon beside the summary has the AI chosen as orchestrator write summary and description (`Runtime::write_commit_message`): a read-only run like Explain, from what is staged (with amend also the last commit's changes), the last 12 subjects as a model for the style, and what was typed so far as a draft, which the answer replaces. Pressing it again stops the AI. Text typed meanwhile is kept instead of the answer.
- **Discarding** (`Repo::discard_all`) puts everything, new files included, into a stash commit outside the stash list, so the Graph's "Undo discard" works like "Undo reset". Refused with merge conflicts and before the first commit.

## Settings

- **Global settings** (apply to every project) live in a dialog over the main window, opened by the toolbar's gear button and by "Connect AIs…" in the Start orchestrator menu (`crates/app/src/settings_dialog.rs`). Escape, the close button or a click beside it closes it; opening it again while it is open only switches the page. Quit and "Restart to update" close it before they ask anything. A section list on the left picks the page: **Appearance** (zoom), **AIs** (connect/disconnect the CLIs), **Git** (automatic fetch), **Tools**, **What's new** (`CHANGELOG.md`) and **About**. The gear opens it on About, "Connect AIs…" on AIs. New global settings get a `Section`.
- **Zoom** (Appearance page and a menu in the footer, `zoom.rs`): 100, 110, 125 or 150 % for the whole interface, stored as `ui.zoom` (unset at 100). It scales the theme's font sizes, which rem-based sizes (`p_2`, `text_sm`, …) follow; the docks around the center are resized along. **A fixed size in a view is written `zpx(…)`, not `px(…)`** (except hairlines), or it does not zoom. Stored sizes such as the Graph's column widths are those at 100 %.
- **Tools page**: lists the orchestrator's MCP tools from the server's own definitions (`orch_mcp::catalog`), grouped by effect (read-only / changes tasks / needs your approval), each with its parameters. The project Settings tab links to it (`settings_dialog::open_at`).
- **About page** (`panels/about.rs`): name, build number ("development" outside the release workflow), commit and date (set by `crates/app/build.rs`, which also marks uncommitted changes) and system, with a button to copy them. "About Halyard" in the app menu opens it; `halyard --version` prints the same. Below it, **Updates**: the state, the update button, "Check now", "Look for new builds automatically" and the new build's changes.
- **Footer** (`updater::footer`, under the dock): on the left the tasks of the project or workspace shown ("2 working · 1 need you", then cost and tokens once there are any; `Workspace::task_summary`); on the right the running build ("Build 12", "Development build" outside the release workflow; a click opens the settings' What's new page, which shows `CHANGELOG.md`), left of it the zoom (`zoom::button`), then the update button and what went wrong with an update.
- **Update button** (`updater.rs`, footer and About): shown only while there is a newer build. One click on "Update to build N & restart" downloads it (progress as plain text), puts it in place and restarts. Before the restart it asks when tasks are being worked on, then goes through the wrap-up question like Quit ("Wrap up, then update"). When the user puts that off, or the download ends while another dialog is open or a wrap-up before quitting runs, the build stays downloaded and the button says "Restart to update to build N". After an error Halyard keeps running. "Build N available" (cannot update itself here) opens the release page.
- **Default model per AI** (AIs page): a menu of the models the CLI lists, or "CLI default". Stored in the database's `settings` table (`agent.<name>.default_model`). It is used for tasks that name no model (the task then records it, so the board shows it) and for that AI's orchestrator runs; `list_agents` tells the orchestrator. A model named for a task always wins.
- **Models for hard and easy tasks** (AIs page, under Default model): two more menus per AI, "Hard tasks" and "Easy tasks" (unset: the default model). Stored as `agent.<name>.model.hard` / `.easy`. The orchestrator gives every task a `difficulty` (hard: design, tricky bugs, wide or unclear changes; easy: mechanical, small, well specified); a task's model is the one the user named, else the AI's model for that difficulty, else its default model, else the CLI's default. The difficulty is stored with the task and shown on its card ("hard · opus") and in the Inspector.
- **Project settings** are not in this dialog. They open as a center tab from "Settings" in the Project sidebar (under Board and Graph), one tab per project, saved in the layout. First setting: **Allow auto-merge when no conflicts** (Merging), stored in the settings table as `project.<id>.auto_merge`. When on, the orchestrator's `merge_task` merges without the Ready-to-merge approval; a conflicting merge is aborted and the task stays in review. Turning it on approves that project's waiting merges. Below it, **Fast-forward when possible** (on by default; `project.<id>.fast_forward` = `false` when off): a merge moves the branch to the task's last commit (`git merge --ff`) and makes a merge commit only when the branch has moved on; off, it always makes one (`--no-ff`). A merged task's diff runs from `Task::merged_from` to `merged_commit`, so it is complete either way.
- **Workers** (project Settings tab, above Merging): a checkbox per AI for the AIs that may take the project's tasks (all by default; the last one cannot be unticked) and a **Preferred AI** menu ("None: the orchestrator chooses", or one of the ticked AIs). Stored as `project.<id>.workers` (comma separated, unset when all are ticked) and `project.<id>.preferred_worker`. `create_task` refuses an AI that is not ticked; `list_agents` reports `allowed` and `preferred`, and the orchestrator's instructions say to use the preferred AI unless the user names another.
- **Wrap-up** (project Settings tab, WRAP-UP): the text "Wrap up" sends the orchestrator (`project.<id>.wrap_up`, unset: `orch_runtime::DEFAULT_WRAP_UP`, which asks it to bring the docs up to date through an easy worker task and to end with `save_handoff`), saved when the field loses focus, with "Reset to default"; below it the last handoff note and when it was saved. The **Wrap up** button in the title bar (while the project's orchestrator runs) types that text into the orchestrator's terminal; with no orchestrator running, a new session gets it as its goal. The orchestrator's `save_handoff` stores the note (`project.<id>.handoff`, `.handoff_at`). Every new orchestrator session gets, after its instructions, the last handoff and the open work Halyard knows of (tasks not done or cancelled, uncommitted files): `Runtime::session_context`.
- **Quit:** "Halyard → Quit Halyard" (⌘Q; Ctrl-Q on Linux) and the main window's close button go through `Workspace::request_quit`. When a project's orchestrator ran in this run of Halyard and a task changed since then and since its last handoff (`AppModel::wrap_up_due`), a dialog asks "Wrap up before quitting?": Cancel, Quit now, or Wrap up, then quit. The last sends every such project its wrap-up and shows "Wrapping up …" with Quit now and Cancel in the title bar; Halyard quits when the last one saves its handoff. A second ⌘Q quits at once. Quit from the Dock is not intercepted (gpui offers no hook for it).
- **Interrupted tasks:** quitting stops the running agents and moves their tasks to Failed ("Needs you") with the error "Interrupted: Halyard closed while the agent was working…" (`Runtime::shut_down`). After a crash or force quit the next start does the same (`Runtime::recover`), and first stops agents that outlived Halyard. Retry starts the task again in the same worktree. Tasks of another running Halyard (such as `halyard run`) are left alone.
- **Orchestrator restarts:** an orchestrator whose CLI has exited can be started again; the new session gets a new terminal tab and the current handoff.
- **Stats** (Project sidebar, between Graph and Settings): a center tab per project with the worker tasks' totals (tasks, finished, failed, tokens, cost), tables by agent and by agent · model, and the ten tasks with the most tokens (click to select one). Cost shows "—" where no task reported one; only Claude Code reports cost. Computed in `stats::compute` from the tasks table, so it is always current.

## Removing a project

"Remove repo…" in the project switcher menu removes the selected project from Halyard after a confirmation dialog: its tasks and their threads are deleted from the database, its tabs close, its orchestrator's MCP server stops. The folder and its git history are never touched. A checkbox, ticked by default, also deletes the tasks' worktrees and `halyard/…` branches; branches that were never merged are listed by name, since their work goes with them. The dialog refuses (and says why) while the project's orchestrator or one of its tasks runs; removal is also refused while a merge waits for approval. See `Runtime::remove_project` and `Workspace::ask_remove_project`.

## Workspaces
A workspace joins two or more projects (repositories) that belong together, such as a frontend and a backend, under one orchestrator. A project may be in several workspaces. In code, whatever can belong to either is keyed by `orch_core::Scope` (`Project` or `Workspace`): orchestrator, MCP server, handoff, wrap-up text, terminal and tabs.
- **Switcher:** the menu lists projects, then a "Workspaces" group, then "Add repo…", "New workspace…", "Delete workspace…" (only with a workspace selected) and "Remove repo…" (disabled with a workspace selected). `AppModel::select_scope` switches; `select_project` only moves the focus and keeps a workspace that holds the project.
- **New workspace dialog** (`workspace_dialogs::ask_new`): name, a checkbox per project, and "Add folder…" for folders Halyard does not have yet (several at once). A picked repository is ticked at once. A folder that is no git repository says so and stays unticked: ticking it is the consent to initialize one. Nothing is added or initialized before "Create workspace".
- **Add another repo…** (switcher menu, only with a single project shown; `workspace_dialogs::ask_grow`): the same dialog for a project that grows into a workspace. The project is always part of it and the orchestrator starts there, the name is suggested from the project's, and its handoff note is copied (`Runtime::copy_handoff`) with its save time and a line saying where it is from. The project keeps its own note and tasks.
- **Sidebar:** Board and Settings belong to the workspace. Below them, REPOSITORIES lists each project with Graph, Stats and Settings buttons; a button is highlighted while its tab is displayed. Tasks of all repositories follow, with the repository's name in the second line.
- **Naming:** task numbers are per project, so within a workspace pills and tab titles name the repository ("shop-backend #1", "Settings · shop-backend"). Use `AppModel::task_label`, `repo_name` and `repo_tab`.
- **Board:** the tasks of all repositories. Tasks linked by dependencies across repositories show "n of m linked tasks merged" (`links::merge_progress`). A dependency in another repository counts only once it is **merged**; within one repository, review is enough (`task_engine::dependency_met`).
- **Agents:** each task runs and is merged in one repository. Its agent gets the other repositories as extra folders and is told not to change them; this is an instruction, not a sandbox.
- **One orchestrator per repository:** an orchestrator does not start while another one that covers the same repository runs. The title bar says which one; the message goes away on switching.
- **Workspace settings:** a center tab with name, repositories (at least two; the orchestrator starts in the first), wrap-up text, last handoff and Delete. AIs and auto-merge stay in each project's settings.
- **Deleting** a workspace keeps its projects, tasks and files, and is refused while its orchestrator runs. Removing a project takes it out of its workspaces, deletes a workspace left empty, and is refused while tasks elsewhere wait for its tasks.
- **Tabs:** a workspace shows its own tabs and those of all its projects; others are put away until their project or workspace is selected.

## Tab menu

Right-clicking a center tab's title opens Close, Close others, Close to the left, Close to the right and Close all (`crates/app/src/tab_menu.rs`). They act on the tab's group; tabs that cannot close (the Board) stay. A center panel draws its title with `tab_menu::tab_title` and returns no `tab_name`, because the dock's tab bar shows `tab_name` instead of the title when it has one.

## Saved layout

The tab layout is saved to `<data dir>/halyard/layout.json` (next to the database) whenever it changes and on quit, and restored on start: open tabs per project, their order and splits, active tabs, dock sizes and which dock is open, and the selected project. See `crates/app/src/layout.rs`.

The main window's size, position and mode (normal, maximized, full screen) are saved in the settings table (`window.main`) half a second after it stops moving or resizing, and reused on start. If the saved title bar is on no display any more (a monitor was unplugged), the window opens centered; a saved size is kept between 640×400 and the display's size. See `crates/app/src/window_state.rs`.

- Each panel's `dump` records what it shows (task, file, diff target); `layout::register` has a builder per panel name that rebuilds it.
- Orchestrator terminals are not saved (their process ends with the app). Tabs whose task or project is gone are dropped on restore.
- A saved layout missing a fixed panel (Project, Inspector, Board, Shell) is ignored and the default layout is built. Saved Files and Git tabs (both dropped) are left out.
