# kanbanzai

Keyboard-first terminal UI for Azure DevOps: work items, sprint board, pull requests. Binary: `kz`.

## Setup

```bash
cargo install --path .
export AZURE_DEVOPS_EXT_PAT=...                 # PAT: Work Items (read/write), Code (read/write), Project and Team (read)
export AZURE_DEVOPS_ORGS="my-org other-org"     # first one is the default
export ADO_PROJECT=MyProject                    # optional, otherwise a picker opens
export ADO_TEAM="My Team"                       # optional, board picks your first team
kz
```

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
| `:org`, `:project` | switch organization, project |
| `t` (board), `:team [name]` | choose the board team |
| `q`, `Ctrl-c` | quit |

The board never guesses your team. The first time you open it, it asks, then remembers the choice per org and project in `$XDG_CONFIG_HOME/kanbanzai/teams.tsv`. `ADO_TEAM` overrides it.

Every write (state change, vote, comment) asks for `y` confirmation first. Long text opens in `$VISUAL`/`$EDITOR`.

## Offline and sync

Every read is cached in `$XDG_CACHE_HOME/kanbanzai/cache.sqlite` (default `~/.cache/kanbanzai/`). Views show cached data at once and replace it when ADO answers. The badge in the header says where the data comes from:

| Badge | Meaning |
|---|---|
| `● live` | connected, data is current |
| `↻ cached 2m ago` | showing cached data while the live refresh runs |
| `○ offline · cached 14m ago` | ADO is unreachable, showing cached data of that age |
| `○ offline` | ADO is unreachable and nothing is cached |

Writes need a connection. Offline they fail with `offline: writes disabled`. A state change, assignment, edit or board move is rejected if the item changed since it was loaded. The view then reloads the item so you can retry.

`kz sync` fills the cache for the default org and `ADO_PROJECT`: both work item presets, detail and comments of your assigned items, the current sprint board of each of your teams (or only `ADO_TEAM`), and your pull requests with threads. It prints a summary and exits non-zero if a request failed.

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

Read tools (`search_work_items`, `run_wiql`, `get_work_item`, `sprint_board`, `list_pull_requests`, `get_pull_request`, `whoami`, `cache_status`) answer live and fall back to the cache offline. Every result says `source: live` or `source: cache` with its age.

Write tools (`set_work_item_state`, `assign_work_item`, `update_work_item`, `comment_work_item`, `create_work_item`, `vote_pull_request`, `comment_pull_request`) need a connection. Work item updates require the `expected_rev` from a previous read and ADO rejects them if the item changed since. PR votes require the `expected_version` (content hash) from `get_pull_request`. `sprint_board` uses `ADO_TEAM` or the team chosen in the TUI, otherwise it lists your teams and asks.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

`App` and the views do no I/O. They return `Effect`s that `main.rs` executes, so key handling and state changes are unit-tested without a terminal or network.
