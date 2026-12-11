use std::collections::{HashMap, HashSet};
use std::ops::Range;

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};
use serde_json::{Value, json};

use crate::api::board::{Iteration, today};
use crate::api::work_items::{LIST_FIELDS, State as WorkItemState, WorkItem, field_patch};
use crate::api::{Client, Scope, encode};
use crate::app::{self, Context, Effect};
use crate::nav::ListNav;
use crate::ui::{ACCENT, MUTED, SELECTED, panel, popup, popup_block, short_name, truncate};

/// Column order. `Removed` states never get a column.
const CATEGORIES: [&str; 4] = ["Proposed", "InProgress", "Resolved", "Completed"];
const REMOVED: &str = "Removed";
/// Narrowest column before the board scrolls horizontally.
const COLUMN_WIDTH: u16 = 30;

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Teams to choose from: mine first, then the rest of the project.
    Teams {
        scope: Scope,
    },
    Iterations {
        scope: Scope,
        team: String,
    },
    Items {
        scope: Scope,
        team: String,
        iteration_id: String,
    },
    /// `expected_rev` makes ADO reject the move if the item changed meanwhile.
    Move {
        scope: Scope,
        id: u32,
        expected_rev: u32,
        state: String,
    },
}

pub enum Response {
    Teams(Result<Vec<TeamChoice>>),
    Iterations(Result<(String, Vec<Iteration>)>),
    Items {
        iteration_id: String,
        result: Result<Items>,
    },
    Moved {
        id: u32,
        result: Result<WorkItem>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TeamChoice {
    pub name: String,
    pub mine: bool,
}

pub struct Items {
    work_items: Vec<WorkItem>,
    parents: HashSet<u32>,
    /// Workflow states per work item type, in process order.
    states: HashMap<String, Vec<WorkItemState>>,
}

pub fn execute(client: &Client, request: Request) -> Response {
    match request {
        Request::Teams { scope } => Response::Teams(load_teams(client, &scope)),
        Request::Iterations { scope, team } => Response::Iterations(
            client
                .iterations(&scope, &team)
                .map(|iterations| (team, iterations)),
        ),
        Request::Items {
            scope,
            team,
            iteration_id,
        } => Response::Items {
            result: load_items(client, &scope, &team, &iteration_id),
            iteration_id,
        },
        Request::Move {
            scope,
            id,
            expected_rev,
            state,
        } => Response::Moved {
            id,
            result: client.update_work_item(&scope, id, Some(expected_rev), &state_patch(&state)),
        },
    }
}

fn load_teams(client: &Client, scope: &Scope) -> Result<Vec<TeamChoice>> {
    let mine: Vec<String> = client
        .my_teams(scope)?
        .into_iter()
        .map(|team| team.name)
        .collect();
    let mut all: Vec<String> = client
        .teams(scope)?
        .into_iter()
        .map(|team| team.name)
        .collect();
    all.sort_by_key(|name| name.to_lowercase());
    Ok(team_choices(mine, all))
}

/// My teams first (in ADO's order), then the others alphabetically, no duplicates.
fn team_choices(mine: Vec<String>, all: Vec<String>) -> Vec<TeamChoice> {
    let others: Vec<String> = all
        .into_iter()
        .filter(|name| !mine.contains(name))
        .collect();
    let mine = mine.into_iter().map(|name| TeamChoice { name, mine: true });
    mine.chain(
        others
            .into_iter()
            .map(|name| TeamChoice { name, mine: false }),
    )
    .collect()
}

fn load_items(client: &Client, scope: &Scope, team: &str, iteration_id: &str) -> Result<Items> {
    let planned = client.iteration_items(scope, team, iteration_id)?;
    let work_items = if planned.ids.is_empty() {
        Vec::new()
    } else {
        client.work_items(scope, &planned.ids, LIST_FIELDS)?
    };
    let kinds: HashSet<&str> = work_items.iter().map(WorkItem::kind).collect();
    let mut states = HashMap::new();
    for kind in kinds {
        states.insert(kind.to_string(), client.work_item_states(scope, kind)?);
    }
    Ok(Items {
        work_items,
        parents: planned.parents,
        states,
    })
}

fn state_patch(state: &str) -> Value {
    field_patch(&[("System.State", json!(state))])
}

/// The iteration covering `today` (the innermost one: a sprint wins over its PI),
/// else the one ADO marks current, else the latest past one, else the first.
pub fn pick_iteration(iterations: &[Iteration], today: &str) -> usize {
    let in_frame =
        |name: &'static str| move |iteration: &Iteration| iteration.attributes.time_frame == name;
    iterations
        .iter()
        .enumerate()
        .filter(|(_, iteration)| iteration.covers(today))
        // Latest start, then earliest finish. ISO dates compare correctly as strings.
        .max_by(|(_, a), (_, b)| {
            let a_dates = (
                &a.attributes.start_date,
                std::cmp::Reverse(&a.attributes.finish_date),
            );
            let b_dates = (
                &b.attributes.start_date,
                std::cmp::Reverse(&b.attributes.finish_date),
            );
            a_dates.cmp(&b_dates)
        })
        .map(|(index, _)| index)
        .or_else(|| iterations.iter().position(in_frame("current")))
        .or_else(|| iterations.iter().rposition(in_frame("past")))
        .unwrap_or(0)
}

/// State names ordered by category. Same-named states of different types share a
/// column. The most common type decides the order inside a category. States without
/// items get no column.
fn build_columns(states: &HashMap<String, Vec<WorkItemState>>, items: &[WorkItem]) -> Vec<String> {
    let count = |kind: &str| items.iter().filter(|item| item.kind() == kind).count();
    let mut kinds: Vec<&String> = states.keys().collect();
    kinds.sort_by_key(|kind| (std::cmp::Reverse(count(kind)), kind.as_str()));
    let mut columns: Vec<String> = Vec::new();
    for category in CATEGORIES {
        for kind in &kinds {
            for state in &states[*kind] {
                if state.category == category && !columns.contains(&state.name) {
                    columns.push(state.name.clone());
                }
            }
        }
    }
    // States missing from the type definitions still need a column.
    for item in items {
        let removed = states.get(item.kind()).is_some_and(|states| {
            states
                .iter()
                .any(|state| state.name == item.state() && state.category == REMOVED)
        });
        if !removed && !columns.iter().any(|column| column == item.state()) {
            columns.push(item.state().to_string());
        }
    }
    // Merged workflows have many states. Empty ones would only eat the width.
    columns.retain(|column| items.iter().any(|item| item.state() == column));
    columns
}

/// Previous (`step` -1) or next (+1) state in the type's workflow, `Removed` excluded.
fn adjacent_state<'a>(states: &'a [WorkItemState], current: &str, step: isize) -> Option<&'a str> {
    let valid: Vec<&WorkItemState> = states
        .iter()
        .filter(|state| state.category != REMOVED)
        .collect();
    let index = valid.iter().position(|state| state.name == current)? as isize + step;
    valid
        .get(usize::try_from(index).ok()?)
        .map(|state| state.name.as_str())
}

/// Columns that fit into `width`, scrolled just enough to keep `selected` visible.
fn column_window(selected: usize, count: usize, width: u16) -> Range<usize> {
    let visible = usize::from(width / COLUMN_WIDTH).clamp(1, count.max(1));
    let start = selected.saturating_sub(visible - 1);
    start..(start + visible).min(count)
}

fn is_mine(item: &WorkItem, context: &Context) -> bool {
    context
        .me
        .as_ref()
        .is_some_and(|me| item.assigned_to_id().eq_ignore_ascii_case(&me.id))
}

fn kind_color(kind: &str) -> Color {
    match kind {
        "User Story" | "Product Backlog Item" => Color::Blue,
        "Task" => Color::Yellow,
        "Bug" | "Defect" | "Problem" | "Issue" => Color::Red,
        "Feature" => Color::Magenta,
        "Epic" => Color::LightRed,
        _ => Color::Gray,
    }
}

fn date(value: &Option<String>) -> &str {
    value
        .as_deref()
        .map_or("?", |date| date.get(..10).unwrap_or(date))
}

fn fetch(request: Request) -> Effect {
    Effect::Fetch(app::Request::Board(request))
}

#[derive(Debug, Default)]
pub struct State {
    requested: bool,
    team: Option<String>,
    iterations: Vec<Iteration>,
    iteration: usize,
    items: Vec<WorkItem>,
    parents: HashSet<u32>,
    states: HashMap<String, Vec<WorkItemState>>,
    columns: Vec<String>,
    column: usize,
    /// Card cursor inside the selected column, plus the `/` title filter.
    nav: ListNav,
    only_mine: bool,
    hide_parents: bool,
    loading: bool,
    /// Teams for the picker, loaded on first use.
    teams: Vec<TeamChoice>,
    teams_loading: bool,
    /// Cursor of the open team popup. Opened when no team is known, or with `t`.
    team_picker: Option<usize>,
}

impl State {
    /// Loaded team names, for `:team` completion.
    pub fn team_names(&self) -> impl Iterator<Item = &str> {
        self.teams.iter().map(|team| team.name.as_str())
    }

    /// Called when the tab becomes visible or the project changed. Load data if empty.
    pub fn on_activate(&mut self, context: &Context) -> Vec<Effect> {
        if self.requested {
            return Vec::new();
        }
        if context.team.is_none() {
            // Never guess the team: membership order says nothing about which one you work in.
            self.requested = true;
            return self.open_team_picker(context);
        }
        self.load_iterations(context)
    }

    /// Shows the team popup, loading the team list on first use.
    pub fn open_team_picker(&mut self, context: &Context) -> Vec<Effect> {
        let current = context.team.as_deref();
        self.team_picker = Some(
            self.teams
                .iter()
                .position(|team| Some(team.name.as_str()) == current)
                .unwrap_or(0),
        );
        if !self.teams.is_empty() || self.teams_loading {
            return Vec::new();
        }
        let Some(scope) = context.scope() else {
            return Vec::new();
        };
        self.teams_loading = true;
        vec![fetch(Request::Teams { scope })]
    }

    fn load_iterations(&mut self, context: &Context) -> Vec<Effect> {
        let (Some(scope), Some(team)) = (context.scope(), context.team.clone()) else {
            return Vec::new();
        };
        self.requested = true;
        vec![fetch(Request::Iterations { scope, team })]
    }

    fn on_team_picker_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(selected) = &mut self.team_picker else {
            return Vec::new();
        };
        let last = self.teams.len().saturating_sub(1);
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => *selected = (*selected + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => *selected = 0,
            KeyCode::Char('G') | KeyCode::End => *selected = last,
            KeyCode::Enter => {
                if let Some(team) = self.teams.get(*selected) {
                    let team = team.name.clone();
                    self.team_picker = None;
                    return vec![Effect::SetTeam(team)];
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => self.team_picker = None,
            _ => {}
        }
        Vec::new()
    }

    fn load_items(&mut self, context: &Context) -> Vec<Effect> {
        let (Some(scope), Some(team), Some(iteration)) = (
            context.scope(),
            self.team.clone(),
            self.iterations.get(self.iteration),
        ) else {
            return Vec::new();
        };
        self.loading = true;
        vec![fetch(Request::Items {
            scope,
            team,
            iteration_id: iteration.id.clone(),
        })]
    }

    fn cards(&self, column: usize, context: &Context) -> Vec<&WorkItem> {
        let Some(name) = self.columns.get(column) else {
            return Vec::new();
        };
        self.items
            .iter()
            .filter(|item| item.state() == name)
            .filter(|item| !self.only_mine || is_mine(item, context))
            .filter(|item| !(self.hide_parents && self.parents.contains(&item.id)))
            .filter(|item| self.nav.matches(&format!("{} {}", item.id, item.title())))
            .collect()
    }

    fn selected_card(&self, context: &Context) -> Option<&WorkItem> {
        self.cards(self.column, context)
            .get(self.nav.selected)
            .copied()
    }

    /// Moves the cursor to card `id`. False if it is not shown.
    fn follow(&mut self, id: u32, context: &Context) -> bool {
        for column in 0..self.columns.len() {
            if let Some(position) = self
                .cards(column, context)
                .iter()
                .position(|item| item.id == id)
            {
                self.column = column;
                self.nav.selected = position;
                return true;
            }
        }
        false
    }

    fn select_column(&mut self, column: usize, context: &Context) {
        self.column = column.min(self.columns.len().saturating_sub(1));
        let len = self.cards(self.column, context).len();
        self.nav.clamp(len);
    }

    fn board_url(&self, scope: &Scope) -> Option<String> {
        let (team, iteration) = (self.team.as_ref()?, self.iterations.get(self.iteration)?);
        let path: Vec<String> = iteration.path.split('\\').map(encode).collect();
        Some(scope.web(&format!(
            "_sprints/taskboard/{}/{}",
            encode(team),
            path.join("/")
        )))
    }

    fn move_card(&self, step: isize, context: &Context) -> Vec<Effect> {
        let (Some(item), Some(scope)) = (self.selected_card(context), context.scope()) else {
            return Vec::new();
        };
        let states = self.states.get(item.kind()).map_or(&[][..], Vec::as_slice);
        let Some(state) = adjacent_state(states, item.state(), step) else {
            let direction = if step < 0 { "previous" } else { "next" };
            return vec![Effect::Status(format!(
                "#{} has no {direction} state",
                item.id
            ))];
        };
        vec![Effect::Confirm {
            prompt: format!("move #{} from {} to {state}?", item.id, item.state()),
            then: vec![fetch(Request::Move {
                scope,
                id: item.id,
                expected_rev: item.rev,
                state: state.to_string(),
            })],
        }]
    }

    fn switch_iteration(&mut self, step: isize, context: &Context) -> Vec<Effect> {
        let target = self.iteration as isize + step;
        if self.iterations.is_empty() || target < 0 || target as usize >= self.iterations.len() {
            let direction = if step < 0 { "previous" } else { "next" };
            return vec![Effect::Status(format!("no {direction} iteration"))];
        }
        self.iteration = target as usize;
        self.items.clear();
        self.columns.clear();
        self.column = 0;
        self.nav.selected = 0;
        self.load_items(context)
    }

    /// `None` = not consumed, `App` applies global keys (q, ?, :, 1-3, Tab).
    pub fn on_key(&mut self, key: KeyEvent, context: &Context) -> Option<Vec<Effect>> {
        if self.team_picker.is_some() {
            return Some(self.on_team_picker_key(key));
        }
        if self.nav.filtering {
            self.nav.on_key(key, 0);
            return Some(Vec::new());
        }
        if key.code == KeyCode::Char('t') {
            return Some(self.open_team_picker(context));
        }
        let scope = context.scope()?;
        let effects = match key.code {
            KeyCode::Char('h') | KeyCode::Left => {
                self.select_column(self.column.saturating_sub(1), context);
                Vec::new()
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.select_column(self.column + 1, context);
                Vec::new()
            }
            KeyCode::Char('H') => self.move_card(-1, context),
            KeyCode::Char('L') => self.move_card(1, context),
            KeyCode::Char('[') => self.switch_iteration(-1, context),
            KeyCode::Char(']') => self.switch_iteration(1, context),
            KeyCode::Char('C') => match self.selected_card(context) {
                Some(item) => vec![Effect::StartAgent(item.id)],
                None => Vec::new(),
            },
            KeyCode::Enter => match self.selected_card(context) {
                Some(item) => vec![Effect::OpenWorkItem(item.id)],
                None => Vec::new(),
            },
            KeyCode::Char('o') => self
                .board_url(&scope)
                .map(Effect::Open)
                .into_iter()
                .collect(),
            KeyCode::Char('y') => match self.selected_card(context) {
                Some(item) => vec![Effect::Yank(
                    scope.web(&format!("_workitems/edit/{}", item.id)),
                )],
                None => Vec::new(),
            },
            KeyCode::Char('m') => {
                self.only_mine = !self.only_mine;
                self.select_column(self.column, context);
                Vec::new()
            }
            KeyCode::Char('p') => {
                self.hide_parents = !self.hide_parents;
                self.select_column(self.column, context);
                Vec::new()
            }
            KeyCode::Char('r') if self.iterations.is_empty() => self.load_iterations(context),
            KeyCode::Char('r') => self.load_items(context),
            _ => {
                let len = self.cards(self.column, context).len();
                if !self.nav.on_key(key, len) {
                    return None;
                }
                Vec::new()
            }
        };
        Some(effects)
    }

    /// Every fetch may answer twice, from the cache and then live. A repeated answer
    /// keeps the iteration and the selected card.
    pub fn on_response(&mut self, response: Response, context: &Context) -> Vec<Effect> {
        match response {
            Response::Teams(Ok(teams)) => {
                self.teams_loading = false;
                let first_answer = self.teams.is_empty();
                self.teams = teams;
                if self.teams.is_empty() {
                    self.team_picker = None;
                    return vec![Effect::Status("this project has no teams".into())];
                }
                let current = context.team.as_deref();
                // The live answer after a cached one must not move the cursor.
                if let Some(selected) = self.team_picker.as_mut().filter(|_| first_answer) {
                    *selected = self
                        .teams
                        .iter()
                        .position(|team| Some(team.name.as_str()) == current)
                        .unwrap_or(0);
                }
                if let Some(selected) = &mut self.team_picker {
                    *selected = (*selected).min(self.teams.len() - 1);
                }
                Vec::new()
            }
            Response::Teams(Err(error)) => {
                self.teams_loading = false;
                vec![Effect::Status(format!("error: {error:#}"))]
            }
            // A late answer for a team that is no longer selected.
            Response::Iterations(Ok((team, _))) if context.team.as_ref() != Some(&team) => {
                Vec::new()
            }
            Response::Iterations(Ok((team, iterations))) => {
                let shown = self
                    .iterations
                    .get(self.iteration)
                    .filter(|_| self.team.as_ref() == Some(&team))
                    .and_then(|shown| iterations.iter().position(|other| other.id == shown.id));
                self.team = Some(team);
                self.iterations = iterations;
                match shown {
                    // Its items are already requested.
                    Some(index) => {
                        self.iteration = index;
                        Vec::new()
                    }
                    None => {
                        self.iteration = pick_iteration(&self.iterations, &today());
                        self.load_items(context)
                    }
                }
            }
            Response::Items {
                iteration_id,
                result: Ok(items),
            } => {
                let current = self.iterations.get(self.iteration);
                if current.is_none_or(|iteration| iteration.id != iteration_id) {
                    return Vec::new();
                }
                let selected = self.selected_card(context).map(|item| item.id);
                self.loading = false;
                self.columns = build_columns(&items.states, &items.work_items);
                self.items = items.work_items;
                self.parents = items.parents;
                self.states = items.states;
                if !selected.is_some_and(|id| self.follow(id, context)) {
                    self.select_column(self.column, context);
                }
                Vec::new()
            }
            Response::Moved {
                id,
                result: Ok(moved),
            } => {
                let state = moved.state().to_string();
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    *item = moved;
                }
                self.columns = build_columns(&self.states, &self.items);
                // Follow the card into its new column.
                if !self.follow(id, context) {
                    self.select_column(self.column, context);
                }
                vec![Effect::Status(format!("#{id} moved to {state}"))]
            }
            Response::Moved {
                result: Err(error), ..
            } => {
                let mut effects = vec![Effect::Status(app::write_error_status(&error))];
                if app::is_stale_rev(&error) {
                    effects.extend(self.load_items(context));
                }
                effects
            }
            Response::Iterations(Err(error))
            | Response::Items {
                result: Err(error), ..
            } => {
                self.loading = false;
                vec![Effect::Status(app::error_status(&error))]
            }
        }
    }

    fn title(&self, context: &Context) -> Line<'_> {
        let mut spans = vec![Span::styled(
            format!(" {} ", self.team.as_deref().unwrap_or("…")),
            Style::new().fg(ACCENT).bold(),
        )];
        if let Some(iteration) = self.iterations.get(self.iteration) {
            spans.push(Span::raw(format!("{} ", iteration.name)).bold());
            spans.push(Span::styled(
                format!(
                    "{} → {}  ({}/{})",
                    date(&iteration.attributes.start_date),
                    date(&iteration.attributes.finish_date),
                    self.iteration + 1,
                    self.iterations.len()
                ),
                Style::new().fg(MUTED),
            ));
        }
        let shown: usize = (0..self.columns.len())
            .map(|column| self.cards(column, context).len())
            .sum();
        spans.push(Span::styled(
            format!("  {shown}/{} cards", self.items.len()),
            Style::new().fg(MUTED),
        ));
        for (active, label) in [(self.only_mine, "mine"), (self.hide_parents, "no parents")] {
            if active {
                spans.push(Span::styled(
                    format!("  [{label}]"),
                    Style::new().fg(Color::Yellow),
                ));
            }
        }
        Line::from(spans)
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, context: &Context) {
        self.draw_board(frame, area, context);
        if let Some(selected) = self.team_picker {
            self.draw_team_picker(frame, area, selected);
        }
    }

    fn draw_team_picker(&self, frame: &mut Frame, area: Rect, selected: usize) {
        let height = (self.teams.len() as u16 + 2).clamp(3, area.height);
        let popup_area = popup(area, 50, height);
        frame.render_widget(Clear, popup_area);
        let block = popup_block(" choose your team (Enter) ");
        if self.teams.is_empty() {
            frame.render_widget(
                Paragraph::new("loading teams…").dim().block(block),
                popup_area,
            );
            return;
        }
        let rows = self.teams.iter().map(|team| {
            let marker = if team.mine { "member" } else { "" };
            Line::from(vec![
                Span::raw(format!("{:<38}", team.name)),
                Span::styled(marker, Style::new().fg(MUTED)),
            ])
        });
        let list = List::new(rows)
            .block(block)
            .highlight_style(SELECTED)
            .highlight_symbol("▶ ");
        let mut state = ListState::default().with_selected(Some(selected));
        frame.render_stateful_widget(list, popup_area, &mut state);
    }

    fn draw_board(&self, frame: &mut Frame, area: Rect, context: &Context) {
        let [header, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        if context.team.is_none() {
            let text = "No team selected. Press t to choose one.";
            frame.render_widget(Paragraph::new(text).dim(), body);
            return;
        }
        frame.render_widget(self.title(context), header);
        if self.columns.is_empty() {
            let text = if self.loading || self.iterations.is_empty() {
                "loading… (r reloads)"
            } else {
                "no cards in this iteration"
            };
            frame.render_widget(Paragraph::new(text).dim(), body);
            return;
        }
        let window = column_window(self.column, self.columns.len(), body.width);
        let areas = Layout::horizontal(vec![Constraint::Fill(1); window.len()]).split(body);
        for (area, column) in areas.iter().zip(window.clone()) {
            let more_left = column == window.start && column > 0;
            let more_right = column + 1 == window.end && window.end < self.columns.len();
            self.draw_column(frame, *area, column, (more_left, more_right), context);
        }
    }

    fn draw_column(
        &self,
        frame: &mut Frame,
        area: Rect,
        column: usize,
        (more_left, more_right): (bool, bool),
        context: &Context,
    ) {
        let cards = self.cards(column, context);
        let selected = column == self.column;
        let title = format!(
            "{}{} {}{}",
            if more_left { "◀ " } else { " " },
            self.columns[column],
            cards.len(),
            if more_right { " ▶" } else { " " }
        );
        let block = panel(Span::raw(title).bold(), selected);
        let width = usize::from(area.width.saturating_sub(4));
        let items: Vec<ListItem> = cards
            .iter()
            .map(|item| {
                let kind = item.kind();
                let assignee = item.assigned_to();
                let parent = if self.parents.contains(&item.id) {
                    " ▾"
                } else {
                    ""
                };
                let id = format!(" #{}{parent} ", item.id);
                let name_width = width.saturating_sub(1 + id.chars().count());
                let (name, style) = match assignee {
                    "" => ("—".to_string(), Style::new().fg(MUTED)),
                    _ if is_mine(item, context) => (
                        truncate(short_name(assignee), name_width),
                        Style::new().fg(ACCENT).bold(),
                    ),
                    _ => (
                        truncate(short_name(assignee), name_width),
                        Style::new().fg(Color::Cyan),
                    ),
                };
                let header = Line::from(vec![
                    Span::styled(
                        kind.chars().next().unwrap_or('?').to_string(),
                        Style::new().fg(kind_color(kind)).bold(),
                    ),
                    Span::raw(id),
                    Span::styled(name, style),
                ]);
                let title: String = item.title().chars().take(width).collect();
                ListItem::new(vec![header, Line::from(format!("  {title}"))])
            })
            .collect();
        let list = List::new(items).block(block);
        if selected {
            let list = list.highlight_style(SELECTED);
            let mut state = ListState::default().with_selected(Some(self.nav.selected));
            frame.render_stateful_widget(list, area, &mut state);
        } else {
            frame.render_widget(list, area);
        }
    }

    pub fn hint(&self) -> Option<String> {
        if self.team_picker.is_some() {
            return Some("j/k choose team, Enter select, Esc cancel".into());
        }
        self.nav.hint()
    }

    pub fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("h l  ← →", "previous/next column"),
            ("j k  g G", "card"),
            ("H L", "move card to previous/next state"),
            ("[ ]", "previous/next iteration"),
            ("Enter", "open work item"),
            ("C", "start agent session for the card"),
            ("o", "open taskboard in browser"),
            ("y", "copy work item URL"),
            ("m", "only my cards"),
            ("p", "hide parents (show their tasks)"),
            ("/", "filter cards by id or title"),
            ("t", "choose team (remembered per project)"),
            (":team [name]", "choose team, or switch to any team by name"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Me;
    use crate::api::board::tests::iterations;

    const ME: &str = "Doe Jane (ACME-XY)";

    fn item(id: u32, kind: &str, state: &str, title: &str, assignee: &str) -> WorkItem {
        let mut fields = serde_json::Map::new();
        fields.insert("System.WorkItemType".into(), json!(kind));
        fields.insert("System.State".into(), json!(state));
        fields.insert("System.Title".into(), json!(title));
        if !assignee.is_empty() {
            // Real ADO spelling: "Last First (Unit)", matched to `me` by id only.
            let id = if assignee == ME { "1" } else { "someone-else" };
            fields.insert(
                "System.AssignedTo".into(),
                json!({"displayName": assignee, "id": id}),
            );
        }
        WorkItem {
            id,
            rev: id * 10,
            fields,
        }
    }

    fn states(list: &[(&str, &str)]) -> Vec<WorkItemState> {
        list.iter()
            .map(|(name, category)| WorkItemState {
                name: name.to_string(),
                category: category.to_string(),
            })
            .collect()
    }

    fn type_states() -> HashMap<String, Vec<WorkItemState>> {
        HashMap::from([
            (
                "User Story".into(),
                states(&[
                    ("New", "Proposed"),
                    ("Active", "InProgress"),
                    ("Resolved", "InProgress"),
                    ("Closed", "Completed"),
                    ("Removed", "Removed"),
                ]),
            ),
            (
                "Bug".into(),
                states(&[
                    ("New", "Proposed"),
                    ("Active", "InProgress"),
                    ("Triage", "InProgress"),
                    ("Resolved", "Resolved"),
                    ("Closed", "Completed"),
                ]),
            ),
        ])
    }

    fn context() -> Context {
        Context {
            org: "acme".into(),
            project: Some("P".into()),
            team: Some("Platform Team".into()),
            me: Some(Me {
                id: "1".into(),
                name: "Jane Doe".into(),
            }),
            ..Context::default()
        }
    }

    fn scope() -> Scope {
        context().scope().unwrap()
    }

    /// Board on "Sprint B" with columns New, Active, Resolved, Triage, Closed.
    fn loaded() -> State {
        let context = context();
        let mut state = State::default();
        state.on_activate(&context);
        state.on_response(
            Response::Iterations(Ok(("Platform Team".into(), iterations()))),
            &context,
        );
        state.on_response(
            Response::Items {
                iteration_id: "b".into(),
                result: Ok(Items {
                    work_items: vec![
                        item(1, "User Story", "New", "Plan the thing", ME),
                        item(2, "User Story", "Active", "Build it", "Max Muster"),
                        item(3, "User Story", "Active", "Test it", ME),
                        item(4, "Bug", "Triage", "It broke", ""),
                        item(5, "User Story", "Removed", "Dropped", ""),
                        item(6, "Bug", "Resolved", "Fixed it", ""),
                        item(7, "User Story", "Closed", "Done", ""),
                    ],
                    parents: HashSet::from([2]),
                    states: type_states(),
                }),
            },
            &context,
        );
        state
    }

    fn press(state: &mut State, keys: &str) -> Vec<Effect> {
        keys.chars()
            .flat_map(|c| {
                let code = if c == '\n' {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(c)
                };
                state
                    .on_key(KeyEvent::from(code), &context())
                    .expect("board consumes the key")
            })
            .collect()
    }

    fn selected_id(state: &State) -> Option<u32> {
        state.selected_card(&context()).map(|item| item.id)
    }

    #[test]
    fn activation_requests_iterations_once() {
        let mut state = State::default();
        let effects = state.on_activate(&context());
        assert_eq!(
            effects,
            [fetch(Request::Iterations {
                scope: scope(),
                team: "Platform Team".into()
            })]
        );
        assert!(state.on_activate(&context()).is_empty());
    }

    fn without_team() -> Context {
        Context {
            team: None,
            ..context()
        }
    }

    fn choices() -> Vec<TeamChoice> {
        team_choices(
            vec!["Platform Team".into(), "INFRA".into()],
            vec!["Alpha".into(), "INFRA".into(), "Platform Team".into()],
        )
    }

    #[test]
    fn team_choices_put_mine_first_without_duplicates() {
        let choices = choices();
        let names: Vec<(&str, bool)> = choices
            .iter()
            .map(|team| (team.name.as_str(), team.mine))
            .collect();
        assert_eq!(
            names,
            [("Platform Team", true), ("INFRA", true), ("Alpha", false)]
        );
    }

    #[test]
    fn without_a_team_the_board_asks_instead_of_guessing() {
        let mut state = State::default();
        let effects = state.on_activate(&without_team());
        assert_eq!(effects, [fetch(Request::Teams { scope: scope() })]);
        assert_eq!(state.team_picker, Some(0));
        assert!(state.on_activate(&without_team()).is_empty());

        state.on_response(Response::Teams(Ok(choices())), &without_team());
        let effects: Vec<Effect> = [KeyCode::Char('j'), KeyCode::Enter]
            .into_iter()
            .flat_map(|code| state.on_key(KeyEvent::from(code), &without_team()).unwrap())
            .collect();
        assert_eq!(effects, [Effect::SetTeam("INFRA".into())]);
        assert_eq!(state.team_picker, None);
    }

    #[test]
    fn t_reopens_the_picker_on_the_current_team_without_refetching() {
        let mut state = State {
            teams: choices(),
            ..State::default()
        };
        let effects = state.on_key(KeyEvent::from(KeyCode::Char('t')), &context());
        assert_eq!(effects, Some(Vec::new()));
        assert_eq!(state.team_picker, Some(0));
        let effects = state.on_key(KeyEvent::from(KeyCode::Esc), &context());
        assert_eq!(effects, Some(Vec::new()));
        assert_eq!(state.team_picker, None);
    }

    #[test]
    fn iterations_of_a_previous_team_are_ignored() {
        let mut state = State::default();
        let effects = state.on_response(
            Response::Iterations(Ok(("Old Team".into(), iterations()))),
            &context(),
        );
        assert!(effects.is_empty());
        assert!(state.iterations.is_empty());
    }

    #[test]
    fn iterations_response_picks_current_and_loads_its_items() {
        let mut state = State::default();
        let effects = state.on_response(
            Response::Iterations(Ok(("Platform Team".into(), iterations()))),
            &context(),
        );
        assert_eq!(state.iteration, 1);
        assert_eq!(
            effects,
            [fetch(Request::Items {
                scope: scope(),
                team: "Platform Team".into(),
                iteration_id: "b".into()
            })]
        );
    }

    #[test]
    fn picks_latest_past_iteration_without_current() {
        let mut list = iterations();
        list[1].attributes.time_frame = "past".into();
        assert_eq!(pick_iteration(&list, "2030-01-01"), 1);
        list.iter_mut()
            .for_each(|iteration| iteration.attributes.time_frame = "future".into());
        assert_eq!(pick_iteration(&list, "2030-01-01"), 0);
    }

    #[test]
    fn date_beats_a_stale_current_label() {
        let mut list = iterations();
        // ADO marks an ended iteration current when nothing covers today.
        list[1].attributes.time_frame = "current".into();
        let covering = list
            .iter()
            .position(|iteration| iteration.covers("2026-11-20"))
            .unwrap();
        assert_ne!(covering, 1);
        assert_eq!(pick_iteration(&list, "2026-11-20"), covering);
    }

    #[test]
    fn sprint_wins_over_its_program_increment() {
        let mut list = iterations();
        let mut increment = list[1].clone();
        increment.id = "pi".into();
        increment.attributes.start_date = Some("2026-11-01T00:00:00Z".into());
        increment.attributes.finish_date = Some("2027-01-31T00:00:00Z".into());
        increment.attributes.time_frame = "past".into();
        list.insert(0, increment);
        let index = pick_iteration(&list, "2026-12-05");
        assert_eq!(
            list[index].attributes.start_date.as_deref(),
            Some("2026-12-01T00:00:00Z")
        );
    }

    #[test]
    fn columns_follow_category_order_and_merge_types() {
        let state = loaded();
        assert_eq!(
            state.columns,
            ["New", "Active", "Resolved", "Triage", "Closed"]
        );
    }

    #[test]
    fn only_states_with_items_get_a_column_removed_never() {
        let items = [
            item(1, "Task", "Doing", "", ""),
            item(2, "User Story", "Removed", "", ""),
        ];
        assert_eq!(build_columns(&type_states(), &items), ["Doing"]);
    }

    #[test]
    fn cards_are_grouped_by_state() {
        let state = loaded();
        let ids = |column| -> Vec<u32> {
            state
                .cards(column, &context())
                .iter()
                .map(|item| item.id)
                .collect()
        };
        assert_eq!(ids(0), [1]);
        assert_eq!(ids(1), [2, 3]);
        assert_eq!(ids(2), [6]);
        assert_eq!(ids(3), [4]);
        assert_eq!(ids(4), [7]);
    }

    #[test]
    fn adjacent_state_steps_within_type_and_stops_at_edges() {
        let story = &type_states()["User Story"];
        assert_eq!(adjacent_state(story, "Active", 1), Some("Resolved"));
        assert_eq!(adjacent_state(story, "Active", -1), Some("New"));
        assert_eq!(adjacent_state(story, "New", -1), None);
        assert_eq!(adjacent_state(story, "Closed", 1), None);
        assert_eq!(adjacent_state(story, "Unknown", 1), None);
        assert_eq!(adjacent_state(&[], "New", 1), None);
    }

    #[test]
    fn hjkl_move_column_and_card() {
        let mut state = loaded();
        assert_eq!(selected_id(&state), Some(1));
        press(&mut state, "l");
        assert_eq!(state.column, 1);
        press(&mut state, "j");
        assert_eq!(selected_id(&state), Some(3));
        press(&mut state, "jk");
        assert_eq!(selected_id(&state), Some(2));
        press(&mut state, "lll");
        assert_eq!(state.column, 4);
        assert_eq!(selected_id(&state), Some(7));
        press(&mut state, "hhhhhh");
        assert_eq!(state.column, 0);
    }

    #[test]
    fn shift_l_confirms_move_to_next_state_of_the_type() {
        let mut state = loaded();
        press(&mut state, "lj");
        let effects = press(&mut state, "L");
        assert_eq!(
            effects,
            [Effect::Confirm {
                prompt: "move #3 from Active to Resolved?".into(),
                then: vec![fetch(Request::Move {
                    scope: scope(),
                    id: 3,
                    expected_rev: 30,
                    state: "Resolved".into()
                })],
            }]
        );
        let Effect::Confirm { then, .. } = &press(&mut state, "llH")[0] else {
            panic!("expected confirm");
        };
        assert_eq!(
            then,
            &[fetch(Request::Move {
                scope: scope(),
                id: 4,
                expected_rev: 40,
                state: "Active".into()
            })]
        );
    }

    #[test]
    fn shift_h_on_first_state_reports_status() {
        let mut state = loaded();
        assert_eq!(
            press(&mut state, "H"),
            [Effect::Status("#1 has no previous state".into())]
        );
    }

    fn items_response(work_items: Vec<WorkItem>) -> Response {
        Response::Items {
            iteration_id: "b".into(),
            result: Ok(Items {
                work_items,
                parents: HashSet::new(),
                states: type_states(),
            }),
        }
    }

    #[test]
    fn second_iterations_response_keeps_the_shown_iteration() {
        let mut state = loaded();
        press(&mut state, "]");
        assert_eq!(state.iteration, 2);
        let effects = state.on_response(
            Response::Iterations(Ok(("Platform Team".into(), iterations()))),
            &context(),
        );
        assert!(effects.is_empty(), "no second items request");
        assert_eq!(state.iteration, 2);
    }

    #[test]
    fn second_items_response_keeps_the_selected_card() {
        let mut state = loaded();
        press(&mut state, "lj");
        assert_eq!(selected_id(&state), Some(3));
        // Live answer: a new card above it and #2 moved on.
        state.on_response(
            items_response(vec![
                item(1, "User Story", "New", "Plan the thing", ""),
                item(8, "User Story", "Active", "New card", ""),
                item(3, "User Story", "Active", "Test it", ""),
                item(2, "User Story", "Closed", "Build it", ""),
            ]),
            &context(),
        );
        assert_eq!(state.columns[state.column], "Active");
        assert_eq!(selected_id(&state), Some(3));
        // The card is gone: the cursor stays in its column, clamped.
        state.on_response(
            items_response(vec![
                item(1, "User Story", "New", "Plan the thing", ""),
                item(8, "User Story", "Active", "New card", ""),
            ]),
            &context(),
        );
        assert_eq!(selected_id(&state), Some(8));
    }

    #[test]
    fn offline_items_error_keeps_the_cached_board() {
        let mut state = loaded();
        let effects = state.on_response(
            Response::Items {
                iteration_id: "b".into(),
                result: Err(anyhow::anyhow!(
                    "offline: GET https://dev.azure.com/x: refused"
                )),
            },
            &context(),
        );
        assert_eq!(
            effects,
            [Effect::Status("offline, showing cached data".into())]
        );
        assert_eq!(state.items.len(), 7);
        assert!(!state.loading);
    }

    #[test]
    fn failed_moves_report_offline_or_reload_when_stale() {
        let mut state = loaded();
        let moved = |message: &str| Response::Moved {
            id: 1,
            result: Err(anyhow::anyhow!("{message}")),
        };
        assert_eq!(
            state.on_response(moved("offline: PATCH https://dev.azure.com/x"), &context()),
            [Effect::Status("offline: writes disabled".into())]
        );
        let effects = state.on_response(
            moved("#1 changed since it was loaded, refresh and retry"),
            &context(),
        );
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Fetch(app::Request::Board(Request::Items { .. }))
        )));
    }

    #[test]
    fn move_patch_sets_state_field() {
        assert_eq!(
            state_patch("Active"),
            json!([{"op": "add", "path": "/fields/System.State", "value": "Active"}])
        );
    }

    #[test]
    fn moved_response_follows_the_card() {
        let mut state = loaded();
        let effects = state.on_response(
            Response::Moved {
                id: 1,
                result: Ok(item(1, "User Story", "Active", "Plan the thing", ME)),
            },
            &context(),
        );
        assert_eq!(effects, [Effect::Status("#1 moved to Active".into())]);
        assert_eq!(state.columns[state.column], "Active");
        assert_eq!(selected_id(&state), Some(1));
    }

    #[test]
    fn brackets_switch_iteration_and_stop_at_edges() {
        let mut state = loaded();
        let effects = press(&mut state, "[");
        assert_eq!(state.iteration, 0);
        assert!(state.columns.is_empty());
        assert_eq!(
            effects,
            [fetch(Request::Items {
                scope: scope(),
                team: "Platform Team".into(),
                iteration_id: "a".into()
            })]
        );
        assert_eq!(
            press(&mut state, "["),
            [Effect::Status("no previous iteration".into())]
        );
        press(&mut state, "]]]");
        assert_eq!(state.iteration, 3);
        assert_eq!(
            press(&mut state, "]"),
            [Effect::Status("no next iteration".into())]
        );
    }

    #[test]
    fn stale_items_response_is_ignored() {
        let mut state = loaded();
        press(&mut state, "]");
        state.on_response(
            Response::Items {
                iteration_id: "b".into(),
                result: Ok(Items {
                    work_items: vec![item(9, "Bug", "New", "", "")],
                    parents: HashSet::new(),
                    states: type_states(),
                }),
            },
            &context(),
        );
        assert!(state.items.is_empty());
    }

    #[test]
    fn m_shows_only_my_cards_and_p_hides_parents() {
        let mut state = loaded();
        press(&mut state, "lm");
        assert_eq!(state.cards(1, &context()).len(), 1);
        assert_eq!(selected_id(&state), Some(3));
        press(&mut state, "m");
        press(&mut state, "p");
        let ids: Vec<u32> = state.cards(1, &context()).iter().map(|i| i.id).collect();
        assert_eq!(ids, [3]);
    }

    #[test]
    fn filter_matches_title() {
        let mut state = loaded();
        press(&mut state, "l/test\n");
        assert_eq!(selected_id(&state), Some(3));
        assert_eq!(state.cards(0, &context()).len(), 0);
    }

    #[test]
    fn enter_opens_item_and_y_copies_its_url() {
        let mut state = loaded();
        press(&mut state, "l");
        assert_eq!(press(&mut state, "\n"), [Effect::OpenWorkItem(2)]);
        assert_eq!(
            press(&mut state, "y"),
            [Effect::Yank(
                "https://dev.azure.com/acme/P/_workitems/edit/2".into()
            )]
        );
    }

    #[test]
    fn o_opens_encoded_taskboard() {
        let mut state = loaded();
        assert_eq!(
            press(&mut state, "o"),
            [Effect::Open(
                "https://dev.azure.com/acme/P/_sprints/taskboard/Platform%20Team/Proj/2026/Sprint%20B"
                    .into()
            )]
        );
    }

    #[test]
    fn global_keys_fall_through() {
        let mut state = loaded();
        for key in ['q', '?', ':', '2'] {
            assert!(
                state
                    .on_key(KeyEvent::from(KeyCode::Char(key)), &context())
                    .is_none()
            );
        }
    }

    #[test]
    fn column_window_keeps_selection_visible() {
        assert_eq!(column_window(0, 9, 100), 0..3);
        assert_eq!(column_window(2, 9, 100), 0..3);
        assert_eq!(column_window(3, 9, 100), 1..4);
        assert_eq!(column_window(8, 9, 100), 6..9);
        assert_eq!(column_window(1, 2, 140), 0..2);
        assert_eq!(column_window(5, 9, 10), 5..6);
        assert_eq!(column_window(0, 0, 100), 0..0);
    }

    #[test]
    fn mine_is_matched_by_id_not_by_spelling() {
        let mine = item(1, "Task", "New", "x", ME);
        let other = item(2, "Task", "New", "x", "Jane Doe");
        assert_eq!(context().me.unwrap().name, "Jane Doe");
        assert!(is_mine(&mine, &context()));
        assert!(!is_mine(&other, &context()));
    }
}
