# kanbanzai

Keyboard-first terminal UI for Azure DevOps: work items, sprint board, pull requests. Binary: `kz`.

![Work item detail](docs/screenshots/detail.png)

| | |
|---|---|
| ![Sprint board](docs/screenshots/board.png) **Sprint board** of the current sprint, cards move with `H`/`L`. | ![Pull requests](docs/screenshots/pulls.png) **Pull requests** to review and your own, with your vote and the approval count. |
| ![Pull request detail](docs/screenshots/pull-detail.png) **Pull request detail** with reviewers, files and comment threads. | ![Comments](docs/screenshots/comments.png) **Comments** as cards, `]`/`[` jump between them. |
| ![Agent session](docs/screenshots/agent.png) **`C` starts a coding agent** on the ticket, in its own worktree. | ![Command completion](docs/screenshots/command.png) **`:` commands** with Tab completion for projects, orgs and teams. |

Screenshots use made-up demo data.

## Setup

```bash
cargo install --path .
export AZURE_DEVOPS_EXT_PAT=...                 # PAT: Work Items (read/write), Code (read/write), Project and Team (read)
export AZURE_DEVOPS_ORGS="my-org other-org"     # first one is the default
export ADO_PROJECT=MyProject                    # optional, otherwise the last project or a picker
export ADO_TEAM="My Team"                       # optional, otherwise the board asks once and remembers
export KZ_STATE_ORDER="Active,New,Resolved"     # optional, state order of the work item list
kz
```

For Azure DevOps Server, set `KZ_ADO_URL` to the server URL, e.g. `https://ado.example.com/tfs` (default `https://dev.azure.com`), and put the collection name in `AZURE_DEVOPS_ORGS`. This is untested against a real server.

## Keys

`?` shows all keys for the current view. The basics:

| Key | Action |
|---|---|
| `1` `2` `3`, `Tab` | work items, board, pull requests |
| `j` `k` `g` `G`, `Ctrl-d` `Ctrl-u` | move |
| `/` | filter |
| `Enter`, `q`/`Esc` | open detail, back |
| `r` | refresh |
| `o`, `y` | open in browser, copy URL |
| `:org`, `:project` | switch organization, project (remembered per org) |
| `Tab`, `Shift-Tab` after `:` | complete commands, orgs, projects, teams |
| `p`, `:wiql <query>`, `:id <number>` | next preset query, own WIQL query, open a work item |
| `s`, `a`, `c`, `e`, `n` | change state, assign to me, comment, edit, new work item |
| `C` (Shift-c) | start a coding agent on the work item, see [Agent sessions](#agent-sessions) |
| `]`, `[` (detail) | next, previous comment |
| `t` (board), `:team [name]` | choose the board team |
| `q`, `Ctrl-c` | quit |

The board never guesses your team. The first time you open it, it asks, then remembers the choice per org and project in `$XDG_CONFIG_HOME/kanbanzai/teams.tsv`. `ADO_TEAM` overrides it.

Every write (state change, vote, comment) asks for `y` confirmation first. Long text opens in `$VISUAL`/`$EDITOR`.

## Work item order

The preset lists are sorted by state, and by last change within a state. The default order puts work in progress first: Active, In Progress, Doing, Committed, Analyzing, Approved, New, To Do, Proposed, Resolved, Done. States that are not listed come last. Set `KZ_STATE_ORDER` to a comma separated list to change it. `:wiql` queries keep their own order.

## Agent sessions

`C` on a work item (list, detail or board) shows the ticket, asks for confirmation, then starts a coding agent with the ticket as context. kz writes a Markdown snapshot to `$XDG_CACHE_HOME/kanbanzai/tickets/<id>.md` and runs `KZ_AGENT_COMMAND` through `sh -c` with these variables:

| Variable | Content |
|---|---|
| `KZ_PROMPT` | initial prompt: ticket id, title, URL, snapshot path, rev |
| `KZ_PROMPT_FILE` | path of the snapshot |
| `KZ_ID`, `KZ_TITLE`, `KZ_URL`, `KZ_REV` | ticket fields |

The default is `claude --permission-mode plan "$KZ_PROMPT"`, run in a new tmux window when kz runs inside tmux. Examples:

```bash
export KZ_AGENT_COMMAND='tmux new-window -c "$PWD" -n "kz-$KZ_ID" claude --permission-mode plan "$KZ_PROMPT"'
export KZ_AGENT_COMMAND='codex "$(cat "$KZ_PROMPT_FILE")"'
```

### Ticket worktrees

Before the confirmation, kz lists the main checkouts in your workspace (`$KZ_WORKSPACE`, default `~/ws`, layout `<group>/<repo>/main`). Pick one and kz creates the worktree `<group>/<repo>/feature/<id>-<slug>` from its current HEAD, or reuses it if it exists, then runs the agent command there (`$PWD` and `$KZ_WORKTREE` point to it). The choice is remembered per area path in `$XDG_CONFIG_HOME/kanbanzai/repos.tsv` and preselected next time. Pick "current directory" to skip the worktree.

Ticket text is written by other people and reaches the agent as data. The snapshot and prompt say so, but an agent that runs without permission prompts can still be misled by a crafted ticket. Plan mode is the default for that reason. Ticket fields are never pasted into the command string, so they cannot inject shell code. Use them only as quoted variables.

## Offline and sync

Every read is cached in `$XDG_CACHE_HOME/kanbanzai/cache.sqlite` (default `~/.cache/kanbanzai/`). Views show cached data at once and replace it when ADO answers. The badge in the header says where the data comes from:

| Badge | Meaning |
|---|---|
| `● live` | connected, data is current |
| `↻ cached 2m ago` | showing cached data while the live refresh runs |
| `○ offline · cached 14m ago` | ADO is unreachable, showing cached data of that age |
| `○ offline` | ADO is unreachable and nothing is cached |

Writes need a connection. Offline they fail with `offline: writes disabled`. A state change, assignment, edit or board move is rejected if the item changed since it was loaded. The view then reloads the item so you can retry.

`kz sync` fills the cache for the default org and project (`ADO_PROJECT`, otherwise the project chosen last in kz): both work item presets, detail and comments of your assigned items, the current sprint board of each of your teams (or only `ADO_TEAM`), and your pull requests with threads. It prints a summary and exits non-zero if a request failed.

To sync every 15 minutes with a systemd user timer, put the variables from Setup into `~/.config/kanbanzai/env` (plain `NAME=value` lines, no `export`) and add:

```ini
# ~/.config/systemd/user/kz-sync.service
[Unit]
Description=Prefetch Azure DevOps data for kanbanzai

[Service]
Type=oneshot
EnvironmentFile=%h/.config/kanbanzai/env
# Adjust if CARGO_HOME is not ~/.cargo
ExecStart=%h/.cargo/bin/kz sync
```

```ini
# ~/.config/systemd/user/kz-sync.timer
[Unit]
Description=Run kz sync every 15 minutes

[Timer]
OnBootSec=2min
OnUnitActiveSec=15min

[Install]
WantedBy=timers.target
```

```bash
systemctl --user daemon-reload
systemctl --user enable --now kz-sync.timer
journalctl --user -u kz-sync.service    # last summaries
```

## MCP server

`kz mcp` serves the same data to MCP clients over stdio:

```bash
claude mcp add kanbanzai -s user -e ADO_PROJECT=MyProject -- kz mcp
```

Without `ADO_PROJECT` the server uses the project chosen last in kz. Tools also take a `project` argument.

Read tools (`search_work_items`, `run_wiql`, `get_work_item`, `sprint_board`, `list_pull_requests`, `get_pull_request`, `whoami`, `cache_status`) answer live and fall back to the cache offline. Every result says `source: live` or `source: cache` with its age.

Write tools (`set_work_item_state`, `assign_work_item`, `update_work_item`, `comment_work_item`, `create_work_item`, `vote_pull_request`, `comment_pull_request`) need a connection. Work item updates require the `expected_rev` from a previous read and ADO rejects them if the item changed since. PR votes require the `expected_version` (content hash) from `get_pull_request`. `sprint_board` uses `ADO_TEAM` or the team chosen in the TUI, otherwise it lists your teams and asks.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

`App` and the views do no I/O. They return `Effect`s that `main.rs` executes, so key handling and state changes are unit-tested without a terminal or network.
