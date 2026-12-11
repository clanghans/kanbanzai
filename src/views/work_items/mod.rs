use std::path::PathBuf;

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use crate::api::work_items::{Comment, WorkItem, WorkItemDetail, content_patch, field_patch, wiql};
use crate::api::{Client, Scope};
use crate::app::{self, Context, EditPurpose, Effect, Worktree};
use crate::nav::ListNav;
use crate::workspace;
use draw::detail_lines;

/// Title and where clause, cycled with `p`. `kz sync` prefetches them.
pub const PRESETS: &[(&str, &str)] = &[
    (
        "assigned to me",
        "[System.AssignedTo] = @Me AND [System.State] NOT IN ('Closed','Removed','Done')",
    ),
    (
        "recently changed by me",
        "[System.ChangedBy] = @Me AND [System.ChangedDate] >= @Today - 14",
    ),
];

const NEW_ITEM_TYPES: &[&str] = &["User Story", "Task", "Bug"];

/// Preset lists show work in progress first, then planned, then finished work.
/// States not listed (custom process states) come after the listed ones.
pub const DEFAULT_STATE_ORDER: &[&str] = &[
    "Active",
    "In Progress",
    "Doing",
    "Committed",
    "Analyzing",
    "Approved",
    "New",
    "To Do",
    "Proposed",
    "Resolved",
    "Done",
];
const HALF_PAGE: u16 = 10;

mod draw;
#[cfg(test)]
mod tests;
pub mod ticket;

/// Stable sort by the position of the state in `order` (case-insensitive), so items
/// within a state keep the query order (most recently changed first).
fn sort_by_state(items: &mut [WorkItem], order: &[String]) {
    let order: Vec<&str> = match order.is_empty() {
        true => DEFAULT_STATE_ORDER.to_vec(),
        false => order.iter().map(String::as_str).collect(),
    };
    items.sort_by_key(|item| {
        order
            .iter()
            .position(|state| state.eq_ignore_ascii_case(item.state()))
            .unwrap_or(usize::MAX)
    });
}

#[derive(Debug, Default)]
pub struct State {
    preset: usize,
    /// `:wiql` query, replaces the preset until the next `p`.
    custom: Option<String>,
    items: Vec<WorkItem>,
    nav: ListNav,
    requested: bool,
    loading: bool,
    detail: Option<Detail>,
    picker: Option<Picker>,
    /// The item whose state picker opens when its states arrive. Cleared by the
    /// first (cached or live) response, so the second one cannot reopen it.
    states_for: Option<u32>,
}

#[derive(Debug)]
struct Detail {
    id: u32,
    loaded: Option<(WorkItemDetail, Vec<Comment>)>,
    scroll: u16,
    /// `e` was pressed before the item had loaded.
    edit_when_loaded: bool,
    /// `C` was pressed before the item had loaded.
    agent_when_loaded: bool,
    /// Text area size `(width, height)` of the last draw, for scroll limits.
    viewport: std::cell::Cell<(u16, u16)>,
}

#[derive(Debug)]
struct Picker {
    purpose: Pick,
    options: Vec<String>,
    selected: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum Pick {
    State {
        id: u32,
    },
    NewItemType,
    /// Repo for the agent's ticket worktree. Option 0 is "no worktree".
    Repo {
        id: u32,
    },
}

const NO_WORKTREE: &str = "current directory (no worktree)";

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Query {
        scope: Scope,
        wiql: String,
    },
    Detail {
        scope: Scope,
        id: u32,
    },
    States {
        scope: Scope,
        id: u32,
        kind: String,
    },
    /// `expected_rev` makes ADO reject the write if the item changed meanwhile.
    Update {
        scope: Scope,
        id: u32,
        expected_rev: u32,
        patch: Value,
        summary: String,
    },
    AssignToMe {
        scope: Scope,
        id: u32,
        expected_rev: u32,
    },
    Comment {
        scope: Scope,
        id: u32,
        text: String,
    },
    Create {
        scope: Scope,
        kind: String,
        patch: Value,
    },
}

pub enum Response {
    Query {
        wiql: String,
        result: Result<Vec<WorkItem>>,
    },
    Detail {
        id: u32,
        result: Result<(WorkItemDetail, Vec<Comment>)>,
    },
    States {
        id: u32,
        result: Result<Vec<String>>,
    },
    /// A status message on success.
    Saved {
        id: u32,
        result: Result<String>,
    },
    Created(Result<u32>),
}

/// What an `$EDITOR` session was for.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Comment {
        id: u32,
    },
    /// Title and description. `markdown` keeps the description format of the item.
    Content {
        id: u32,
        markdown: bool,
        /// Revision the editor text is based on.
        rev: u32,
    },
    Create {
        kind: String,
    },
}

pub fn execute(client: &Client, request: Request) -> Response {
    match request {
        Request::Query { scope, wiql } => Response::Query {
            result: client.query_work_items(&scope, &wiql),
            wiql,
        },
        Request::Detail { scope, id } => Response::Detail {
            id,
            result: client
                .work_item_detail(&scope, id)
                .and_then(|detail| Ok((detail, client.comments(&scope, id)?))),
        },
        Request::States { scope, id, kind } => Response::States {
            id,
            result: client
                .work_item_states(&scope, &kind)
                .map(|states| states.into_iter().map(|state| state.name).collect()),
        },
        Request::Update {
            scope,
            id,
            expected_rev,
            patch,
            summary,
        } => Response::Saved {
            id,
            result: client
                .update_work_item(&scope, id, Some(expected_rev), &patch)
                .map(|_| summary),
        },
        Request::AssignToMe {
            scope,
            id,
            expected_rev,
        } => Response::Saved {
            id,
            result: client
                .unique_name(&scope.org)
                .and_then(|name| {
                    let patch = field_patch(&[("System.AssignedTo", json!(name))]);
                    client.update_work_item(&scope, id, Some(expected_rev), &patch)
                })
                .map(|_| format!("#{id} assigned to you")),
        },
        Request::Comment { scope, id, text } => Response::Saved {
            id,
            result: client
                .add_comment(&scope, id, &text)
                .map(|_| format!("commented on #{id}")),
        },
        Request::Create { scope, kind, patch } => Response::Created(
            client
                .create_work_item(&scope, &kind, &patch)
                .map(|item| item.id),
        ),
    }
}

fn fetch(request: Request) -> Effect {
    Effect::Fetch(app::Request::WorkItems(request))
}

fn error(error: anyhow::Error) -> Vec<Effect> {
    vec![Effect::Status(app::error_status(&error))]
}

/// Splits an editor buffer into the title (first line) and the description.
fn split_content(text: &str) -> (&str, &str) {
    let (title, description) = text.split_once('\n').unwrap_or((text, ""));
    (
        title.trim(),
        description.trim_start_matches(['\r', '\n']).trim_end(),
    )
}

fn row_text(item: &WorkItem) -> String {
    format!(
        "{} {} {} {} {}",
        item.id,
        item.kind(),
        item.state(),
        item.assigned_to(),
        item.title()
    )
}

impl State {
    fn wiql(&self) -> String {
        wiql(self.custom.as_deref().unwrap_or(PRESETS[self.preset].1))
    }

    fn query_title(&self) -> &str {
        match self.custom {
            Some(_) => "wiql",
            None => PRESETS[self.preset].0,
        }
    }

    fn visible(&self) -> Vec<usize> {
        self.nav.visible(&self.items, row_text)
    }

    fn selected_item(&self) -> Option<&WorkItem> {
        let visible = self.visible();
        visible
            .get(self.nav.selected)
            .map(|index| &self.items[*index])
    }

    /// The item the action keys apply to: the open detail, else the list cursor.
    fn current_id(&self) -> Option<u32> {
        match &self.detail {
            Some(detail) => Some(detail.id),
            None => self.selected_item().map(|item| item.id),
        }
    }

    fn known_item(&self, id: u32) -> Option<&WorkItem> {
        self.detail
            .as_ref()
            .and_then(|detail| detail.loaded.as_ref())
            .map(|(detail, _)| &detail.item)
            .filter(|item| item.id == id)
            .or_else(|| self.items.iter().find(|item| item.id == id))
    }

    fn load(&mut self, context: &Context) -> Vec<Effect> {
        let Some(scope) = context.scope() else {
            return Vec::new();
        };
        self.requested = true;
        self.loading = true;
        vec![fetch(Request::Query {
            scope,
            wiql: self.wiql(),
        })]
    }

    /// Called when the tab becomes visible or the project changed. Load data if empty.
    pub fn on_activate(&mut self, context: &Context) -> Vec<Effect> {
        if self.requested {
            return Vec::new();
        }
        self.load(context)
    }

    /// `None` = not consumed, `App` applies global keys (q, ?, :, 1-3, Tab).
    pub fn on_key(&mut self, key: KeyEvent, context: &Context) -> Option<Vec<Effect>> {
        if self.picker.is_some() {
            return Some(self.on_picker_key(key, context));
        }
        if self.detail.is_some() {
            if let Some(effects) = self.on_detail_key(key, context) {
                return Some(effects);
            }
        } else if self.nav.filtering {
            let len = self.visible().len();
            self.nav.on_key(key, len);
            return Some(Vec::new());
        }
        if let Some(effects) = self.on_action_key(key, context) {
            return Some(effects);
        }
        if self.detail.is_none() {
            let len = self.visible().len();
            return self.nav.on_key(key, len).then(Vec::new);
        }
        None
    }

    fn on_picker_key(&mut self, key: KeyEvent, context: &Context) -> Vec<Effect> {
        let Some(picker) = &mut self.picker else {
            return Vec::new();
        };
        let last = picker.options.len().saturating_sub(1);
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => picker.selected = (picker.selected + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Esc | KeyCode::Char('q') => self.picker = None,
            KeyCode::Enter => {
                let Some(picker) = self.picker.take() else {
                    return Vec::new();
                };
                let Some(choice) = picker.options.get(picker.selected).cloned() else {
                    return Vec::new();
                };
                return match picker.purpose {
                    Pick::Repo { id } => {
                        let repo = picker
                            .selected
                            .checked_sub(1)
                            .and_then(|index| context.repos.get(index));
                        self.agent_confirm(id, repo.cloned(), context)
                            .into_iter()
                            .collect()
                    }
                    Pick::NewItemType => vec![Effect::Edit {
                        text: String::new(),
                        purpose: EditPurpose::WorkItems(Edit::Create { kind: choice }),
                    }],
                    Pick::State { id } => {
                        let (Some(scope), Some(item)) = (context.scope(), self.known_item(id))
                        else {
                            return Vec::new();
                        };
                        vec![Effect::Confirm {
                            prompt: format!("set #{id} to {choice}?"),
                            then: vec![fetch(Request::Update {
                                scope,
                                id,
                                expected_rev: item.rev,
                                patch: field_patch(&[("System.State", json!(choice))]),
                                summary: format!("#{id} is now {choice}"),
                            })],
                        }]
                    }
                };
            }
            _ => {}
        }
        Vec::new()
    }

    fn on_detail_key(&mut self, key: KeyEvent, context: &Context) -> Option<Vec<Effect>> {
        let detail = self.detail.as_mut()?;
        let (width, height) = match detail.viewport.get() {
            (0, _) | (_, 0) => (100, 1),
            size => size,
        };
        let rendered = detail_lines(detail, width, None, 0);
        let last_line = rendered.lines.len().saturating_sub(height.into()) as u16;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let scroll = &mut detail.scroll;
        *scroll = (*scroll).min(last_line);
        let mut comment_rows = rendered.comments.iter().map(|row| *row as u16);
        match key.code {
            KeyCode::Char('d') if control => *scroll = (*scroll + HALF_PAGE).min(last_line),
            KeyCode::Char('u') if control => *scroll = scroll.saturating_sub(HALF_PAGE),
            KeyCode::Char('j') | KeyCode::Down => *scroll = (*scroll + 1).min(last_line),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => *scroll = 0,
            KeyCode::Char('G') | KeyCode::End => *scroll = last_line,
            KeyCode::Char(']') => {
                if let Some(row) = comment_rows.clone().find(|row| row > scroll) {
                    *scroll = row.min(last_line);
                }
            }
            KeyCode::Char('[') => {
                if let Some(row) = comment_rows.rfind(|row| row < scroll) {
                    *scroll = row;
                }
            }
            KeyCode::Char('q') | KeyCode::Esc => self.detail = None,
            KeyCode::Char('r') => {
                let id = detail.id;
                return Some(self.open(id, context));
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    /// Keys that work in the list and in the detail pane.
    fn on_action_key(&mut self, key: KeyEvent, context: &Context) -> Option<Vec<Effect>> {
        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return None;
        }
        let scope = context.scope()?;
        match key.code {
            KeyCode::Char('n') => {
                self.picker = Some(Picker {
                    purpose: Pick::NewItemType,
                    options: NEW_ITEM_TYPES.iter().map(|kind| kind.to_string()).collect(),
                    selected: 0,
                });
                return Some(Vec::new());
            }
            KeyCode::Char('p') => {
                self.preset = (self.preset + 1) % PRESETS.len();
                self.custom = None;
                self.items.clear();
                self.nav = ListNav::default();
                return Some(self.load(context));
            }
            KeyCode::Char('r') => return Some(self.load(context)),
            _ => {}
        }
        let id = self.current_id()?;
        let url = scope.web(&format!("_workitems/edit/{id}"));
        let effects = match key.code {
            KeyCode::Enter => self.open(id, context),
            KeyCode::Char('o') => vec![Effect::Open(url)],
            KeyCode::Char('y') => vec![Effect::Yank(url)],
            KeyCode::Char('s') => match self.known_item(id) {
                Some(item) => {
                    let kind = item.kind().to_string();
                    self.states_for = Some(id);
                    vec![fetch(Request::States { scope, id, kind })]
                }
                None => vec![Effect::Status(format!("#{id} is still loading"))],
            },
            KeyCode::Char('a') => match self.known_item(id) {
                Some(item) => vec![Effect::Confirm {
                    prompt: format!("assign #{id} to you?"),
                    then: vec![fetch(Request::AssignToMe {
                        scope,
                        id,
                        expected_rev: item.rev,
                    })],
                }],
                None => vec![Effect::Status(format!("#{id} is still loading"))],
            },
            KeyCode::Char('c') => vec![Effect::Edit {
                text: String::new(),
                purpose: EditPurpose::WorkItems(Edit::Comment { id }),
            }],
            KeyCode::Char('C') => self.start_agent(id, context),
            KeyCode::Char('e') => match self.content_edit(id) {
                Some(edit) => vec![edit],
                None => {
                    let effects = self.open(id, context);
                    if let Some(detail) = &mut self.detail {
                        detail.edit_when_loaded = true;
                    }
                    effects
                }
            },
            _ => return None,
        };
        Some(effects)
    }

    /// Shows the item's detail (so the ticket can be reviewed), then asks before
    /// launching the agent command. Also used by the board's `C`.
    pub fn start_agent(&mut self, id: u32, context: &Context) -> Vec<Effect> {
        if let Some(effects) = self.agent_next(id, context) {
            return effects;
        }
        let effects = self.open(id, context);
        if let Some(detail) = self.detail.as_mut().filter(|detail| detail.id == id) {
            detail.agent_when_loaded = true;
        }
        effects
    }

    fn loaded_detail(&self, id: u32) -> Option<&(WorkItemDetail, Vec<Comment>)> {
        self.detail
            .as_ref()?
            .loaded
            .as_ref()
            .filter(|(detail, _)| detail.item.id == id)
    }

    /// Next step once the detail has loaded: the repo picker if the workspace has
    /// repos, else the confirmation. `None` until the detail is open and loaded.
    fn agent_next(&mut self, id: u32, context: &Context) -> Option<Vec<Effect>> {
        let (detail, _) = self.loaded_detail(id)?;
        if context.repos.is_empty() {
            return Some(self.agent_confirm(id, None, context).into_iter().collect());
        }
        let remembered = context
            .remembered_repos
            .get(detail.item.text("System.AreaPath"));
        let selected = remembered
            .and_then(|repo| {
                context
                    .repos
                    .iter()
                    .position(|known| known == std::path::Path::new(repo))
            })
            .map_or(0, |index| index + 1);
        let options = std::iter::once(NO_WORKTREE.to_string())
            .chain(context.repos.iter().map(|repo| workspace::display(repo)))
            .collect();
        self.picker = Some(Picker {
            purpose: Pick::Repo { id },
            options,
            selected,
        });
        Some(Vec::new())
    }

    fn agent_confirm(&self, id: u32, repo: Option<PathBuf>, context: &Context) -> Option<Effect> {
        let (detail, comments) = self.loaded_detail(id)?;
        let url = context.scope()?.web(&format!("_workitems/edit/{id}"));
        let worktree = repo.map(|main_checkout| Worktree {
            main_checkout,
            branch: workspace::branch_name(id, detail.item.title()),
        });
        let prompt = match &worktree {
            Some(worktree) => format!(
                "start agent for #{id} in {} on {}?",
                workspace::display(&worktree.main_checkout),
                worktree.branch
            ),
            None => format!("start agent session for #{id} with the ticket shown above?"),
        };
        Some(Effect::Confirm {
            prompt,
            then: vec![Effect::LaunchAgent(ticket::launch(
                detail, comments, url, worktree,
            ))],
        })
    }

    /// Editor effect for title + description, `None` until the detail has loaded.
    fn content_edit(&self, id: u32) -> Option<Effect> {
        let (detail, _) = self.detail.as_ref()?.loaded.as_ref()?;
        if detail.item.id != id {
            return None;
        }
        let item = &detail.item;
        Some(Effect::Edit {
            text: format!("{}\n\n{}", item.title(), item.text("System.Description")),
            purpose: EditPurpose::WorkItems(Edit::Content {
                id,
                markdown: detail.is_markdown("System.Description"),
                rev: item.rev,
            }),
        })
    }

    /// Every fetch may answer twice, from the cache and then live. A repeated answer
    /// keeps the cursor, the open detail and its scroll, and never reopens a picker.
    pub fn on_response(&mut self, response: Response, context: &Context) -> Vec<Effect> {
        match response {
            Response::Query { wiql, result } => {
                if wiql != self.wiql() {
                    return Vec::new();
                }
                self.loading = false;
                match result {
                    Ok(mut items) => {
                        let selected = self.selected_item().map(|item| item.id);
                        // A `:wiql` query keeps its own order.
                        if self.custom.is_none() {
                            sort_by_state(&mut items, &context.state_order);
                        }
                        self.items = items;
                        let visible = self.visible();
                        if let Some(position) = selected.and_then(|id| {
                            visible.iter().position(|index| self.items[*index].id == id)
                        }) {
                            self.nav.selected = position;
                        }
                        self.nav.clamp(visible.len());
                        Vec::new()
                    }
                    Err(e) => error(e),
                }
            }
            Response::Detail { id, result } => {
                let Some(detail) = self.detail.as_mut().filter(|detail| detail.id == id) else {
                    return Vec::new();
                };
                match result {
                    Ok(loaded) => {
                        detail.loaded = Some(loaded);
                        if std::mem::take(&mut detail.edit_when_loaded) {
                            return self.content_edit(id).into_iter().collect();
                        }
                        if std::mem::take(&mut detail.agent_when_loaded) {
                            return self.agent_next(id, context).unwrap_or_default();
                        }
                        Vec::new()
                    }
                    Err(e) => {
                        // Keep what is already shown (cached data when offline).
                        if detail.loaded.is_none() {
                            self.detail = None;
                        }
                        error(e)
                    }
                }
            }
            Response::States { id, result } => match result {
                Ok(options) => {
                    if let Some(picker) = &mut self.picker
                        && picker.purpose == (Pick::State { id })
                    {
                        let selected = picker.options.get(picker.selected);
                        picker.selected = selected
                            .and_then(|current| options.iter().position(|state| state == current))
                            .unwrap_or(0);
                        picker.options = options;
                        return Vec::new();
                    }
                    if self.states_for.take() != Some(id) {
                        return Vec::new();
                    }
                    let current = self.known_item(id).map(|item| item.state().to_string());
                    let selected = options
                        .iter()
                        .position(|state| Some(state) == current.as_ref())
                        .unwrap_or(0);
                    self.picker = Some(Picker {
                        purpose: Pick::State { id },
                        options,
                        selected,
                    });
                    Vec::new()
                }
                Err(e) => {
                    self.states_for = None;
                    error(e)
                }
            },
            Response::Saved {
                id,
                result: Ok(summary),
            } => {
                let mut effects = vec![Effect::Status(summary)];
                effects.extend(self.reload_item(id, context));
                effects
            }
            Response::Saved { id, result: Err(e) } => {
                let mut effects = vec![Effect::Status(app::write_error_status(&e))];
                if app::is_stale_rev(&e) {
                    effects.extend(self.reload_item(id, context));
                }
                effects
            }
            Response::Created(Ok(id)) => {
                let mut effects = vec![Effect::Status(format!("created #{id}"))];
                effects.extend(self.load(context));
                effects.extend(self.open(id, context));
                effects
            }
            Response::Created(Err(e)) => vec![Effect::Status(app::write_error_status(&e))],
        }
    }

    /// Reloads the list, and the detail if it shows `id`.
    fn reload_item(&mut self, id: u32, context: &Context) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.detail.as_ref().is_some_and(|detail| detail.id == id) {
            effects.extend(self.open(id, context));
        }
        effects.extend(self.load(context));
        effects
    }

    pub fn on_edited(&mut self, edit: Edit, text: String, context: &Context) -> Vec<Effect> {
        let Some(scope) = context.scope() else {
            return Vec::new();
        };
        let (prompt, request) = match edit {
            Edit::Comment { id } => (
                format!("add comment to #{id}?"),
                Request::Comment { scope, id, text },
            ),
            Edit::Content { id, markdown, rev } => {
                let (title, description) = split_content(&text);
                if title.is_empty() {
                    return vec![Effect::Status("error: title is empty".into())];
                }
                (
                    format!("save title and description of #{id}?"),
                    Request::Update {
                        scope,
                        id,
                        expected_rev: rev,
                        patch: content_patch(title, description, markdown),
                        summary: format!("#{id} saved"),
                    },
                )
            }
            Edit::Create { kind } => {
                let (title, description) = split_content(&text);
                if title.is_empty() {
                    return vec![Effect::Status("error: title is empty".into())];
                }
                (
                    format!("create {kind} \"{title}\"?"),
                    Request::Create {
                        scope,
                        patch: content_patch(title, description, true),
                        kind,
                    },
                )
            }
        };
        vec![Effect::Confirm {
            prompt,
            then: vec![fetch(request)],
        }]
    }

    /// `:<command> <argument>` that `App` does not know. `None` = unknown.
    pub fn on_command(
        &mut self,
        command: &str,
        argument: &str,
        context: &Context,
    ) -> Option<Vec<Effect>> {
        let effects = match (command, argument) {
            ("wiql", "") => vec![Effect::Status(format!("wiql: {}", self.wiql()))],
            ("wiql", query) => {
                self.custom = Some(query.to_string());
                self.detail = None;
                self.items.clear();
                self.nav = ListNav::default();
                self.load(context)
            }
            ("id", id) => match id.trim_start_matches('#').parse() {
                Ok(id) => self.open(id, context),
                Err(_) => vec![Effect::Status(format!("error: not a work item id: {id}"))],
            },
            _ => return None,
        };
        Some(effects)
    }

    /// Show the detail of one item (also used by the board's Enter).
    pub fn open(&mut self, id: u32, context: &Context) -> Vec<Effect> {
        let Some(scope) = context.scope() else {
            return Vec::new();
        };
        match &mut self.detail {
            Some(detail) if detail.id == id => {}
            _ => {
                self.detail = Some(Detail {
                    id,
                    loaded: None,
                    scroll: 0,
                    edit_when_loaded: false,
                    agent_when_loaded: false,
                    viewport: Default::default(),
                })
            }
        }
        let mut effects = vec![fetch(Request::Detail { scope, id })];
        if !self.requested {
            effects.extend(self.load(context));
        }
        effects
    }

    pub fn hint(&self) -> Option<String> {
        if self.picker.is_some() {
            return Some("j/k move, Enter pick, Esc cancel".into());
        }
        if self.detail.is_some() {
            return None;
        }
        self.nav.hint()
    }

    pub fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("Enter", "open detail"),
            ("p", "next preset query"),
            (":wiql <query>", "where clause or full WIQL"),
            (":id <number>", "open work item"),
            ("s", "change state"),
            ("a", "assign to me"),
            ("c", "comment"),
            ("e", "edit title and description"),
            ("] [", "next / previous comment in the detail"),
            ("n", "new work item"),
            ("C", "start agent session ($KZ_AGENT_COMMAND)"),
        ]
    }
}
