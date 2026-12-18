# UI design notes

These notes come from looking at orchestrator.inc (docs v0.13.3) and zed.dev (agent panel, git and parallel-agents docs) on 2026-12-18. Both are used only as inspiration: we copy no branding, assets or names.

## Layout (dock)
- **Left: Projects sidebar.** Projects are listed with their tasks underneath, grouped under project headers (as in Zed's Threads Sidebar and orchestrator.inc's Projects list). The orchestrator session is pinned first in each project. Each task row shows a status dot, the agent name and the title.
- **Center: tabs.** Each project has a **Board** tab, and each opened task gets a **Thread** tab. Later milestones add Diff/Review and Code tabs.
- **Right: Inspector** for the selected task: state, agent, branch, cost, changed files (diff stat), and actions (Merge, Send follow-up, Cancel, Retry). This follows orchestrator.inc's Summary tab.
- **Bottom: Terminals.** One tab for the orchestrator CLI and one per interactive agent.
- **Status bar:** the counts of running and needs-you tasks, the MCP server status and the total cost.
- **Keyboard-first:** a command palette on cmd-k/cmd-shift-p. Every action is reachable from it.

## Board
- Lanes are **derived** from task state rather than stored separately (as orchestrator.inc does):
  - **Queued** = Backlog
  - **Working** = Running
  - **Needs you** = Failed, plus tasks with a pending merge approval
  - **In review** = Review
  - **Done** = Done or Cancelled; collapsed by default and shows the 10 most recent
- **Cards** show one unit of work: the title, an agent badge, the branch and a **live activity line**, which is the last tool call or text, such as "Editing src/main.rs" or "Running cargo test". They also show the cost and the elapsed time. Clicking a card opens its Thread tab and selects it in the Inspector.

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
- Merge needs explicit approval. A request from the orchestrator shows as a "Needs you" card plus a dialog: Approve, Decline, or View diff.
