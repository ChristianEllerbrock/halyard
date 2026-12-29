# Changelog

What changed for the people who use Halyard, newest build first. New entries go under
"Next build"; see `docs/packaging.md` for what happens at a release.

## Build 26 (2026-12-29)

- **The orchestrator notices finished tasks:** when a task is ready for review or failed while the orchestrator is idle, Halyard types a short message into its terminal, so it carries on without you. Never while it works, asks you something or has text of yours that is not sent. Works with claude and copilot; turn it off in Project settings > Merging.
- **The Board tab stays in view.** With many tabs open, the others now scroll under it, so the Board is always one click away.
- **Clicking a tab that is already in front selects its task.** With tabs side by side, the Inspector, the Board and the Projects view now follow the tab you click.
- **Halyard tells you when a task needs you:** while you are in another app, you get a notification when a task fails, needs credentials, is ready to merge or waits for your review; click it to go there. On macOS the Dock icon also shows how many tasks are waiting. Both can be turned off in Settings > Notifications.
- **Ask for a status:** a new "Status" button next to "Wrap up" at the Orchestrator tab asks the orchestrator what is running, what is done, what waits for you and whether something looks stuck.
- **One list of projects:** the Projects view no longer splits your projects into "Active" and "Other", so a project stays where it is when you select it or work starts in it.
- **"Status" and "Wrap up" no longer answer for you:** if the orchestrator is asking you something, has a menu open or has text of yours that is not sent, they type nothing and tell you what to do first. "Wrap up, then quit" names the project it could not wrap up and lets you try again. Works with claude and copilot.
- **Permissions survive updates on macOS.** Halyard keeps its Accessibility and Screen Recording access from one update to the next. Once, after this update: in System Settings, remove Halyard from both lists with "-", add it again and restart it.

## Build 25 (2026-12-28)

- **A clearer Board:** empty lanes are narrow, so the others have more room; card titles take up to three lines, and a failed card shows why. Hover a title or an error to read all of it.
- **The Inspector follows the tab:** switching to a task's thread or diff tab now selects that task, so the Inspector's buttons act on the task you see.
- **Read what will run:** the tab of a task that has not run yet shows its description.
- **Numbers on diff tabs:** a task's diff tab now shows the task's number.
- **A clearer Inspector:** a task's state, error and buttons now stand at the top, the size of its diff below them, and details and result are folded away. The diff itself opens with "Open diff" only.
- **Easier settings:** Project settings and the Settings dialog share a new look, with clearly separated sections in cards and each control beside its explanation. The last handoff note is now folded.

## Build 24 (2026-12-28)

- **Held tasks stay held:** a task the orchestrator creates without starting it no longer starts by itself when other work finishes; start it with "Start" in the Inspector, or ask the orchestrator to.
- **No false "could not start":** a task no longer shows this error when two things start it at once, and tasks that start at the same moment no longer trip over each other in git.
- **Right click copies in terminals:** select text in the Orchestrator or Shell tab and right-click to copy it; the selection disappears to show that it worked.

## Build 23 (2026-12-28)

- **Links are checked everywhere:** in file previews, task descriptions and notes, handoff notes and commit explanations, a click on a link now opens only web and mail addresses and files of the project, which open in a tab. Links between Markdown files now work in the preview.
- **Remove a project with several repositories:** its "…" menu now has "Remove project…", which removes it with all of them; folders and git history stay. "Split into single projects…" is in Project settings.
- **Wrap up is at the Orchestrator tab:** the button moved from the title bar to the right end of the bottom tab bar, and shows while that tab is open and its CLI runs.

## Build 22 (2026-12-28)

- **New project:** "+" in Projects now opens "New project", for one repository or several, in place of the two menu entries.
- **Auto-merge is on for new projects:** the orchestrator merges their finished tasks without asking, unless there is a conflict. Existing projects keep their setting, and you can turn it off in Project settings.
- **One Project settings page:** a project has one or more repositories, and all have the same settings page, "Project settings". You can change the project's name there.
- **Status updates on long work:** while tasks run for a long time, the orchestrator tells you about every 15 minutes what is running, what finished and whether something looks stuck.
- **Add and remove repositories** in Project settings. A repository you add becomes part of the project: its tasks move onto the project's board and the project's settings apply to it. One you remove becomes a project of its own, with a copy of the settings and auto-merge off.
- **Click to place the cursor:** a click into Claude Code's input field in a terminal puts the cursor there. Dragging, double click and Shift+click select text as before.
- **One card per project:** a repository that is part of a project with several has no card any more and can't be opened on its own.
- **Old settings of such a repository have no effect,** auto-merge included. Only the project's settings count.
- **File names are links:** in an agent's answers a click on a file name opens it in a tab, and pictures (PNG, JPEG, GIF, WebP) are shown as pictures.
- **Screenshots stay:** pictures that an agent's report names and git doesn't have, such as screenshots in an ignored folder, are kept, so their links still open after the task is merged.
- **Thinking is shown:** in a task's tab every "Thinking" now shows its text, also earlier ones and those of finished tasks. Click the line to close one.
- **In review says who has to move:** a card now shows whether the orchestrator is reviewing it, has not got to it, sits idle or is not running. The number on Board and "waiting" count a review only in the last two cases.
- **Auto-merge without questions:** with auto-merge on, the orchestrator merges work that passed its review instead of asking you in the chat first.

## Build 21 (2026-12-28)

- **One settings page per workspace:** a workspace's Settings now apply to all its repositories: kind of work, workers, credentials, wrap-up and merging. Inside a workspace the repositories' own settings can't be opened and have no effect; they still apply when you work on a repository on its own.
- **What your workspaces took over:** each was filled once from its repositories' settings. Auto-merge and research are on only if they were on in all of them, fast-forward is off if it was off in any, and the allowed AIs are those every repository allowed (if none, those of the first). Please check auto-merge if you relied on it in one repository.
- **Enter credentials again in the workspace:** the names of your credential sets were copied there, but not their values. Sets with the same name and different variables got the repository's name added.
- **Navigation rail:** a slim bar of icons at the left edge of the window opens Projects, Board, Graph, Stats and Settings. A number on Board shows how many tasks wait for you.
- **One Graph and one Stats per workspace:** the Graph shows one repository at a time, with a switcher at the top listing all of them. Stats shows the totals of all repositories, with a table by repository.
- **Projects view:** replaces the Project panel and its menu. It opens beside the bar and shows a card for every project and workspace, those with something going on first, with how many tasks are being worked on or wait for you and whether the orchestrator runs. Click a card to switch to it. Each card lists its repositories. The selected one also holds research results and the tasks that are being worked on or need you. Drag its right edge to change the width; press Projects again to close it.
- **Branches in the Graph:** the branch menu of the Project panel is gone. Switch branches in the Graph by double-clicking a branch label or right-clicking a commit, and create one with "Create branch here".

## Build 20 (2026-12-24)

- **Research and sites that refuse AI agents:** when a search fails because some sites do not admit AI agents, the agent repeats it without them, looks for the facts elsewhere and lists those sites as not accessible, instead of losing the whole search.
- **Your own sources for research:** save an article or document as PDF or text in the `provided` folder of a topic and commit it. The agents then use it as a source, marked "provided by the user".

## Build 19 (2026-12-24)

- **Medium tasks:** besides hard and easy, the orchestrator can now mark a task medium, which is the normal case. "Hard" is kept for open design questions, bugs of unknown cause and changes to the architecture, and the orchestrator has to say why. Settings → AIs has a new menu, "Medium tasks", for the model; without a choice it is the default model.
- **Long lines wrap** in diffs, so nothing is cut off at the edge. A new button at the top of a diff or file keeps them on one line instead; the choice applies to all of them and is remembered.

## Build 18 (2026-12-24)

- **Tasks in other repositories:** the menu that switches the project shows for each one how many tasks are being worked on and how many wait for you, such as "1 working · 2 waiting". Tasks keep running while you look at another project.
- **Research projects:** a new option in a project's settings for collecting facts from web sites instead of writing code. The AIs first make sure they have the right subject, note a source for every figure, and check the figures in a second task. Each topic gets a folder with its data, a list of sources and a report.
- **Data as a table:** a CSV file, or a JSON file with a list of records, opens as a table. Sort with the arrows beside a column's title, click a cell to read all of its text, and use "Export as CSV" to save the table for Numbers or Excel. "Source" shows the text of the file.
- **Preview of a changed Markdown file:** when the changes of a Markdown file are shown, "Preview" shows the file rendered with these changes, and "Changes" goes back.
- **Open file:** the changes of a single file have a button that opens the whole file.
- **Results in the sidebar:** a research project lists its topics above the tasks, each with its report, data, sources and question. A click opens the report ready to read and the data as a table.
- **Export as PDF:** a Markdown file shown rendered, such as a research report, can be saved as a PDF with page numbers and working links. It needs Google Chrome, Chromium, Microsoft Edge or Brave on the computer.
- **Files reload:** an open file shows its newest version by itself when a task or another program changes it.
- **Quit** asks first when agents are working, since quitting stops them.

## Build 17 (2026-12-23)

- **Sub-agents are visible:** when a task's agent starts sub-agents, its card on the Board says how many are working, and the thread groups what each one does under its own line: what it was asked, its tool calls and its report. Claude and Copilot report all of that, Grok only the start and the report, Antigravity only the start.

## Build 16 (2026-12-22)

- **Closing a tab** in the middle goes back to the tab you came from, such as the Board, not to the one next to it.
- **Claude's models with their version:** the settings, the Board and the other views say "Opus 5.6" instead of "opus". A finished task shows the version it ran on.

## Build 15 (2026-12-22)

- **Progress of a running task:** its card on the Board shows the step the agent is at, such as "Step 3 of 6 · Run the tests", with a small bar. Agents are now asked to split longer work into steps and to say when they begin one. Small tasks may show none.
- **Paste into the terminals:** Cmd+V (Linux: Ctrl+Shift+V) pastes text into the orchestrator's terminal and the Shell. Several lines arrive as one block in programs that support it, such as Claude Code and zsh.

## Build 14 (2026-12-22)

- **Copy from the terminals:** select text in the orchestrator's terminal or the Shell with the mouse and copy it with Cmd+C (Linux: Ctrl+Shift+C). A double click selects a word, a triple click a line, and Shift+click extends the selection.

## Build 13 (2026-12-22)

- **Delete a branch:** right-click its commit in the Graph. Tick "Also delete it on origin" to remove it there, too. The dialog says how many commits would be lost.
- **Rebase with an older git:** rebasing no longer uses an option that git before 2.38 lacks, such as the one in Ubuntu 22.04.

## Build 12 (2026-12-22)

- **Interactive rebase:** right-click a commit in the Graph to rearrange the commits after it: pick, reword, squash or drop each one, and drag them into another order. "Undo rebase" takes it back.
- **Lines to the labels:** in the Graph a line leads from each branch or tag to its commit, in full color for the one checked out and faded for the others.
- **Delete a tag:** right-click its commit in the Graph. Tick "Also delete it on origin" to remove it there, too; otherwise the next fetch brings back a tag that origin has.

## Build 11 (2026-12-22)

- **Local and remote branches in one label:** when a branch and its remote one are on the same commit, the Graph shows the name once. A laptop icon means the branch is on this computer, a cloud that it is on the remote.
- **Create a branch at any commit:** right-click it in the Graph, choose "Create branch here" and type the name at the left of its row. The new branch is checked out at once.
- **Rebase:** right-click a commit in the Graph to rebase the branch you are on onto it. It asks first if that replaces commits you have pushed already. With conflicts everything stays as it was, and "Undo rebase" above the Graph takes it back.

## Build 10 (2026-12-22)

- **Tags:** right-click a commit in the Graph to create a tag there, with a message if you want an annotated one, and to push it in the same step. A tag that exists already can be pushed from the same menu.
- **Compare two commits:** click one in the Graph, then the other with Cmd (Ctrl on Linux) or Shift held, or right-click it and choose Compare. The Inspector lists the files that differ; click one to see its difference.
- **Lines per file:** the file lists in the Inspector show how many lines each file gained and lost.

## Build 9 (2026-12-22)

- **Explain a commit:** right-click it in the Graph and choose Explain. The AI you chose as orchestrator describes in a dialog what the commit changes and why.
- **Reset a branch:** right-click a commit in the Graph to reset the branch you are on to it: soft, mixed or hard. Hard asks first and says what would be lost. "Undo reset" above the Graph takes it back, with discarded changes.
- **Pull and Push:** new buttons above the Graph for the branch you are on, with the number of commits waiting.
- **Footer:** how many tasks are working or need you, with their cost and tokens, now stands at the bottom left instead of in the title bar.
- **Zoom:** the footer shows the zoom at the right; click it to change it.
- **Shell:** every project has its own shell, which starts in the project's folder instead of your home folder and keeps running while you look at another project.
- **Uncommitted changes** have a new layout in the Inspector: separate lists for unstaged and staged files, and a commit box below that you can resize. New there: let the AI write the commit message, amend the previous commit, and discard all changes (with an undo).
- **Commits** in the Inspector have the same new layout: the message in a box that you can resize, the author with picture, and below it the list of files, which now scrolls by itself. The file filter is behind the magnifier.
- **Close a diff** by clicking its file in the Inspector again.

## Build 8 (2026-12-22)

- **Fetch:** the Graph has a Fetch button that shows when the last fetch was. The project you are looking at is also fetched by itself every 5 minutes; Settings → Git changes that to 1 or 10 minutes, or turns it off.
- **Graph lines:** a branch keeps its own line and color down to the commit it started from, with rounder bends.
- **Branch and tag labels** have the color of their branch. Pointing at "+2" lists the other branches and tags of a commit.
- **What's new:** this list, in the settings and with a click on the build number in the footer.
- Fixed: clicking a commit in the Graph shows it in the Inspector, also when a task's thread was open there.

## Build 7 (2026-12-22)

- **Zoom:** the whole interface at 100, 110, 125 or 150 % (Settings → Appearance).
- **Running time:** the Board's cards show to the second how long a running task's agent has worked.
- **Graph:** only colored dots on the lines; the picture of who made a commit stands before its message.

## Build 6 (2026-12-22)

- **Merging a task** adds no merge commit when it can do without one (fast-forward). A project setting brings the merge commit back.
- **Footer** with the build number; a new build is installed with one click, restart included.
- **Global settings** open as a dialog over the main window instead of a window of their own.
- **Graph:** the ring around a picture has the color of its branch.

## Build 5 (2026-12-21)

- **Graph:** authors have their Gravatar picture, or their initials in a color that is the same in every project. Right-click the table's header to turn the pictures off.

## Build 4 (2026-12-21)

- **Switch branches** in the sidebar and in the Graph. A task remembers the branch it was started from and merges into that one.
- **Credentials for test environments:** agents can use them without seeing the values, which are kept in memory only. They can belong to a project or to a workspace with all its repositories.

## Build 3 (2026-12-21)

- **Mac:** the package is for Apple chips only. Builds 1 and 2 on a Mac can't update by themselves to it: install it by hand once.

## Build 2 (2026-12-21)

- No changes in the app.

## Build 1 (2026-12-21)

The first build.

- **Orchestrator and workers:** one AI splits the work into tasks, others do them, each in its own git worktree. Works with Claude Code, Grok, Antigravity and GitHub Copilot CLI.
- **Board** with every task's state and dependencies, **threads** to follow an agent and send follow-ups, and **merges** that need your approval unless you allow automatic ones.
- **Graph** and **Inspector** for commits, changed files and diffs.
- **Workspaces:** one orchestrator for several repositories.
- **Notes** for bugs and ideas, and a **wrap-up** that leaves a handoff note for the next session.
- **Stats** of tokens and cost per project.
- Packages for macOS and Linux, which look for new builds by themselves.
