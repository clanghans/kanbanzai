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
| `:org`, `:project`, `:team` | switch context |
| `q`, `Ctrl-c` | quit |

Every write (state change, vote, comment) asks for `y` confirmation first. Long text opens in `$VISUAL`/`$EDITOR`.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

`App` and the views do no I/O. They return `Effect`s that `main.rs` executes, so key handling and state changes are unit-tested without a terminal or network.
