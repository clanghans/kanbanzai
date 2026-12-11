use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListState, Paragraph, Row, Table, TableState, Wrap};

use crate::api::pull_requests::{Detail, PullRequest};
use crate::api::{Client, Scope, encode};
use crate::app::{self, Context, EditPurpose, Effect};
use crate::nav::ListNav;
use crate::ui::{ACCENT, MUTED, SELECTED, panel, popup, popup_block};

const HALF_PAGE: u16 = 10;

const VOTES: [(i32, &str); 5] = [
    (10, "approve"),
    (5, "approve with suggestions"),
    (0, "reset vote"),
    (-5, "wait for author"),
    (-10, "reject"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    ToReview,
    Mine,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::ToReview => "To review",
            Section::Mine => "Mine",
        }
    }
}

#[derive(Debug, Default)]
pub struct State {
    /// Sorted by section, "To review" first.
    rows: Vec<(Section, PullRequest)>,
    /// A list request was sent for the current project.
    requested: bool,
    loaded: bool,
    nav: ListNav,
    detail: Option<DetailPane>,
    /// Cursor in the vote picker popup while it is open.
    vote_picker: Option<usize>,
}

#[derive(Debug)]
struct DetailPane {
    /// From the list until the full detail arrives.
    pull_request: PullRequest,
    detail: Option<Box<Detail>>,
    scroll: u16,
    /// Last scroll offset that still shows content, measured while drawing.
    max_scroll: Cell<u16>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    List {
        scope: Scope,
        me: String,
    },
    Detail {
        scope: Scope,
        repository: String,
        id: u32,
    },
    Vote {
        scope: Scope,
        repository: String,
        id: u32,
        reviewer: String,
        vote: i32,
    },
    Comment {
        scope: Scope,
        repository: String,
        id: u32,
        text: String,
    },
}

pub enum Response {
    List(anyhow::Result<Vec<(Section, PullRequest)>>),
    Detail(u32, anyhow::Result<Box<Detail>>),
    /// A vote or comment finished. `done` is the status message on success.
    Written {
        scope: Scope,
        repository: String,
        id: u32,
        done: String,
        result: anyhow::Result<()>,
    },
}

/// What an `$EDITOR` session was for.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Comment {
        repository: String,
        pull_request: u32,
    },
}

pub fn execute(client: &Client, request: Request) -> Response {
    match request {
        Request::List { scope, me } => Response::List(list(client, &scope, &me)),
        Request::Detail {
            scope,
            repository,
            id,
        } => Response::Detail(
            id,
            client
                .pull_request_detail(&scope, &repository, id)
                .map(Box::new),
        ),
        Request::Vote {
            scope,
            repository,
            id,
            reviewer,
            vote,
        } => {
            let result = client.vote(&scope, &repository, id, &reviewer, vote);
            Response::Written {
                done: format!("!{id}: {}", vote_label(vote)),
                scope,
                repository,
                id,
                result,
            }
        }
        Request::Comment {
            scope,
            repository,
            id,
            text,
        } => {
            let result = client.create_thread(&scope, &repository, id, &text);
            Response::Written {
                done: format!("!{id}: comment added"),
                scope,
                repository,
                id,
                result,
            }
        }
    }
}

fn list(client: &Client, scope: &Scope, me: &str) -> anyhow::Result<Vec<(Section, PullRequest)>> {
    let mut rows = Vec::new();
    for (section, criteria) in [
        (Section::ToReview, format!("reviewerId={me}")),
        (Section::Mine, format!("creatorId={me}")),
    ] {
        let pull_requests = client.pull_requests(scope, &criteria)?;
        rows.extend(pull_requests.into_iter().map(|pr| (section, pr)));
    }
    Ok(rows)
}

fn fetch(request: Request) -> Effect {
    Effect::Fetch(app::Request::PullRequests(request))
}

pub fn vote_label(vote: i32) -> &'static str {
    match vote {
        10 => "approved",
        5 => "approved with suggestions",
        0 => "no vote",
        -5 => "waiting for author",
        -10 => "rejected",
        _ => "unknown vote",
    }
}

fn vote_symbol(vote: i32) -> (&'static str, Color) {
    match vote {
        10 => ("✓", Color::Green),
        5 => ("✓~", Color::Green),
        -5 => ("⏸", Color::Yellow),
        -10 => ("✗", Color::Red),
        _ => ("·", MUTED),
    }
}

/// `approved/total`, plus the most negative vote if anyone blocks.
fn vote_summary(pull_request: &PullRequest) -> String {
    let votes = || pull_request.reviewers.iter().map(|reviewer| reviewer.vote);
    let approved = votes().filter(|vote| *vote > 0).count();
    let mut summary = format!("{approved}/{}", pull_request.reviewers.len());
    if let Some(worst) = votes().filter(|vote| *vote < 0).min() {
        summary.push(' ');
        summary.push_str(vote_symbol(worst).0);
    }
    summary
}

fn branch(reference: &str) -> &str {
    reference.strip_prefix("refs/heads/").unwrap_or(reference)
}

/// Seconds since the epoch for an ADO timestamp like `2026-12-08T14:42:52.03Z`.
fn epoch_seconds(timestamp: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| timestamp.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    // Days from civil date, Howard Hinnant's algorithm.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146097 + day_of_era - 719468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

fn age(timestamp: &str, now: i64) -> String {
    let Some(created) = epoch_seconds(timestamp) else {
        return String::new();
    };
    let seconds = (now - created).max(0);
    match seconds {
        0..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        86400..2_592_000 => format!("{}d", seconds / 86400),
        2_592_000..31_536_000 => format!("{}mo", seconds / 2_592_000),
        _ => format!("{}y", seconds / 31_536_000),
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

fn web_url(scope: &Scope, pull_request: &PullRequest) -> String {
    scope.web(&format!(
        "_git/{}/pullrequest/{}",
        encode(&pull_request.repository.name),
        pull_request.pull_request_id
    ))
}

fn row_text((_, pull_request): &(Section, PullRequest)) -> String {
    format!(
        "{} {} {} {} {}",
        pull_request.pull_request_id,
        pull_request.repository.name,
        pull_request.title,
        pull_request.created_by.display_name,
        branch(&pull_request.target_ref_name)
    )
}

impl State {
    pub fn on_activate(&mut self, context: &Context) -> Vec<Effect> {
        if self.requested {
            return Vec::new();
        }
        self.load(context)
    }

    fn load(&mut self, context: &Context) -> Vec<Effect> {
        let (Some(scope), Some(me)) = (context.scope(), &context.me) else {
            // `App` calls `on_activate` again once `me` arrives.
            return Vec::new();
        };
        self.requested = true;
        vec![fetch(Request::List {
            scope,
            me: me.id.clone(),
        })]
    }

    fn visible(&self) -> Vec<usize> {
        self.nav.visible(&self.rows, row_text)
    }

    fn selected(&self) -> Option<&PullRequest> {
        let index = *self.visible().get(self.nav.selected)?;
        Some(&self.rows[index].1)
    }

    /// The PR that `v`, `c`, `o`, `y` act on: the open detail, else the list selection.
    fn current(&self) -> Option<&PullRequest> {
        match &self.detail {
            Some(pane) => Some(&pane.pull_request),
            None => self.selected(),
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, context: &Context) -> Option<Vec<Effect>> {
        if let Some(cursor) = self.vote_picker.as_mut() {
            return Some(match key.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    *cursor = (*cursor + 1).min(VOTES.len() - 1);
                    Vec::new()
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    *cursor = cursor.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::Enter => {
                    let vote = VOTES[*cursor].0;
                    self.vote_picker = None;
                    self.confirm_vote(vote, context)
                }
                _ => {
                    self.vote_picker = None;
                    Vec::new()
                }
            });
        }
        if self.detail.is_some() {
            if let Some(effects) = self.on_detail_key(key) {
                return Some(effects);
            }
        } else if self.nav.on_key(key, self.visible().len()) {
            return Some(Vec::new());
        }
        let effects = match key.code {
            KeyCode::Enter if self.detail.is_none() => {
                let pull_request = self.selected()?.clone();
                let scope = context.scope()?;
                let request = Request::Detail {
                    scope,
                    repository: pull_request.repository.id.clone(),
                    id: pull_request.pull_request_id,
                };
                self.detail = Some(DetailPane {
                    pull_request,
                    detail: None,
                    scroll: 0,
                    max_scroll: Cell::new(0),
                });
                vec![fetch(request)]
            }
            KeyCode::Char('s') if self.detail.is_none() => {
                self.jump_section();
                Vec::new()
            }
            KeyCode::Char('r') => self.refresh(context),
            KeyCode::Char('v') => {
                self.current()?;
                if context.me.is_none() {
                    return Some(vec![Effect::Status("identity not loaded yet".into())]);
                }
                self.vote_picker = Some(0);
                Vec::new()
            }
            KeyCode::Char('c') => {
                let pull_request = self.current()?;
                vec![Effect::Edit {
                    text: String::new(),
                    purpose: EditPurpose::PullRequests(Edit::Comment {
                        repository: pull_request.repository.id.clone(),
                        pull_request: pull_request.pull_request_id,
                    }),
                }]
            }
            KeyCode::Char('o') => vec![Effect::Open(web_url(&context.scope()?, self.current()?))],
            KeyCode::Char('y') => vec![Effect::Yank(web_url(&context.scope()?, self.current()?))],
            _ => return None,
        };
        Some(effects)
    }

    fn on_detail_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let pane = self.detail.as_mut()?;
        let max = pane.max_scroll.get();
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.detail = None,
            KeyCode::Char('d') if control => pane.scroll = (pane.scroll + HALF_PAGE).min(max),
            KeyCode::Char('u') if control => pane.scroll = pane.scroll.saturating_sub(HALF_PAGE),
            KeyCode::Char('j') | KeyCode::Down => pane.scroll = (pane.scroll + 1).min(max),
            KeyCode::Char('k') | KeyCode::Up => pane.scroll = pane.scroll.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => pane.scroll = 0,
            KeyCode::Char('G') | KeyCode::End => pane.scroll = max,
            _ => return None,
        }
        Some(Vec::new())
    }

    fn jump_section(&mut self) {
        let visible = self.visible();
        let Some(current) = visible.get(self.nav.selected) else {
            return;
        };
        let section = self.rows[*current].0;
        let next = visible
            .iter()
            .position(|index| self.rows[*index].0 != section)
            .unwrap_or(0);
        self.nav.selected = next;
    }

    /// Reloads the list, and the open detail.
    fn refresh(&mut self, context: &Context) -> Vec<Effect> {
        let mut effects = self.load(context);
        if let (Some(pane), Some(scope)) = (&self.detail, context.scope()) {
            effects.push(fetch(Request::Detail {
                scope,
                repository: pane.pull_request.repository.id.clone(),
                id: pane.pull_request.pull_request_id,
            }));
        }
        effects
    }

    fn confirm_vote(&self, vote: i32, context: &Context) -> Vec<Effect> {
        let (Some(pull_request), Some(scope), Some(me)) =
            (self.current(), context.scope(), &context.me)
        else {
            return Vec::new();
        };
        let label = VOTES
            .iter()
            .find(|(value, _)| *value == vote)
            .map_or("vote", |(_, label)| label);
        vec![Effect::Confirm {
            prompt: format!(
                "{label} !{} {}?",
                pull_request.pull_request_id, pull_request.title
            ),
            then: vec![fetch(Request::Vote {
                scope,
                repository: pull_request.repository.id.clone(),
                id: pull_request.pull_request_id,
                reviewer: me.id.clone(),
                vote,
            })],
        }]
    }

    /// Every fetch may answer twice, from the cache and then live. A repeated answer
    /// keeps the selected row and the open detail with its scroll.
    pub fn on_response(&mut self, response: Response, context: &Context) -> Vec<Effect> {
        match response {
            Response::List(Ok(mut rows)) => {
                let key = |(section, pull_request): &(Section, PullRequest)| {
                    (*section, pull_request.pull_request_id)
                };
                let selected = self
                    .visible()
                    .get(self.nav.selected)
                    .map(|index| key(&self.rows[*index]));
                rows.sort_by_key(|(section, _)| *section == Section::Mine);
                self.rows = rows;
                self.loaded = true;
                let visible = self.visible();
                if let Some(position) = selected.and_then(|selected| {
                    visible
                        .iter()
                        .position(|index| key(&self.rows[*index]) == selected)
                }) {
                    self.nav.selected = position;
                }
                self.nav.clamp(visible.len());
                Vec::new()
            }
            Response::Detail(id, Ok(detail)) => {
                if let Some(pane) = self
                    .detail
                    .as_mut()
                    .filter(|pane| pane.pull_request.pull_request_id == id)
                {
                    pane.pull_request = detail.pull_request.clone();
                    pane.detail = Some(detail);
                }
                Vec::new()
            }
            Response::Written {
                scope,
                repository,
                id,
                done,
                result: Ok(()),
            } => {
                let mut effects = vec![Effect::Status(done)];
                effects.extend(self.load(context));
                if self
                    .detail
                    .as_ref()
                    .is_some_and(|pane| pane.pull_request.pull_request_id == id)
                {
                    effects.push(fetch(Request::Detail {
                        scope,
                        repository,
                        id,
                    }));
                }
                effects
            }
            Response::List(Err(error)) => {
                self.loaded = true;
                vec![Effect::Status(app::error_status(&error))]
            }
            Response::Detail(_, Err(error)) => vec![Effect::Status(app::error_status(&error))],
            Response::Written {
                result: Err(error), ..
            } => vec![Effect::Status(app::write_error_status(&error))],
        }
    }

    pub fn on_edited(&mut self, edit: Edit, text: String, context: &Context) -> Vec<Effect> {
        let Edit::Comment {
            repository,
            pull_request,
        } = edit;
        let Some(scope) = context.scope() else {
            return Vec::new();
        };
        vec![Effect::Confirm {
            prompt: format!("post comment on !{pull_request}?"),
            then: vec![fetch(Request::Comment {
                scope,
                repository,
                id: pull_request,
                text,
            })],
        }]
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, context: &Context) {
        match &self.detail {
            Some(pane) => draw_detail(frame, area, pane),
            None => self.draw_list(frame, area, context),
        }
        if let Some(cursor) = self.vote_picker {
            let popup_area = popup(area, 34, VOTES.len() as u16 + 2);
            frame.render_widget(Clear, popup_area);
            let list = List::new(VOTES.iter().map(|(_, label)| *label))
                .block(popup_block(" vote "))
                .highlight_style(SELECTED)
                .highlight_symbol("▶ ");
            let mut state = ListState::default().with_selected(Some(cursor));
            frame.render_stateful_widget(list, popup_area, &mut state);
        }
    }

    fn draw_list(&self, frame: &mut Frame, area: Rect, context: &Context) {
        let block = panel(Line::from(" pull requests ").bold(), false);
        if !self.loaded {
            let text = if context.me.is_none() {
                "waiting for identity…"
            } else {
                "loading…"
            };
            frame.render_widget(Paragraph::new(text).dim().block(block.clone()), area);
            return;
        }
        let me = context.me.as_ref().map(|me| me.id.as_str()).unwrap_or("");
        let now = now();
        let visible = self.visible();
        let mut rows = Vec::new();
        let mut selected_row = None;
        let mut previous = None;
        for (position, index) in visible.iter().enumerate() {
            let (section, pull_request) = &self.rows[*index];
            if previous != Some(*section) {
                previous = Some(*section);
                let count = visible
                    .iter()
                    .filter(|index| self.rows[**index].0 == *section)
                    .count();
                rows.push(
                    Row::new(["──".to_string(), format!("{} ({count})", section.title())])
                        .style(Style::new().fg(ACCENT).bold()),
                );
            }
            if position == self.nav.selected {
                selected_row = Some(rows.len());
            }
            let (mine, color) = pull_request.vote_of(me).map_or(("", MUTED), vote_symbol);
            rows.push(Row::new([
                Line::from(pull_request.pull_request_id.to_string()),
                Line::from(pull_request.repository.name.as_str()),
                Line::from(pull_request.title.as_str()),
                Line::from(pull_request.created_by.display_name.as_str()),
                Line::from(branch(&pull_request.target_ref_name)),
                Line::from(Span::styled(mine, Style::new().fg(color))),
                Line::from(vote_summary(pull_request)),
                Line::from(if pull_request.is_draft { "draft" } else { "" }).fg(MUTED),
                Line::from(age(&pull_request.creation_date, now)),
            ]));
        }
        if rows.is_empty() {
            let text = if self.rows.is_empty() {
                "no active pull requests for you"
            } else {
                "no match"
            };
            frame.render_widget(Paragraph::new(text).dim().block(block.clone()), area);
            return;
        }
        let widths = [
            Constraint::Length(6),
            Constraint::Max(24),
            Constraint::Fill(1),
            Constraint::Max(24),
            Constraint::Max(20),
            Constraint::Length(4),
            Constraint::Length(6),
            Constraint::Length(5),
            Constraint::Length(4),
        ];
        let header = Row::new([
            "id", "repo", "title", "author", "target", "me", "votes", "", "age",
        ])
        .style(Style::new().fg(MUTED).add_modifier(Modifier::UNDERLINED));
        let table = Table::new(rows, widths)
            .block(block)
            .header(header)
            .row_highlight_style(SELECTED);
        let mut state = TableState::default().with_selected(selected_row);
        frame.render_stateful_widget(table, area, &mut state);
    }

    pub fn hint(&self) -> Option<String> {
        if self.vote_picker.is_some() {
            return Some("j/k pick vote, Enter choose, Esc cancel".into());
        }
        if self.detail.is_some() {
            return None;
        }
        self.nav.hint()
    }

    pub fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("Enter", "PR detail (q/Esc back)"),
            ("s", "jump to other section"),
            ("v", "vote"),
            ("c", "comment in $EDITOR"),
        ]
    }
}

fn draw_detail(frame: &mut Frame, area: Rect, pane: &DetailPane) {
    let lines = detail_lines(&pane.pull_request, pane.detail.as_deref(), now());
    let paragraph = Paragraph::new(lines.clone())
        .block(panel(
            format!(
                " !{} {} ",
                pane.pull_request.pull_request_id, pane.pull_request.repository.name
            ),
            true,
        ))
        .wrap(Wrap { trim: false });
    // Rows after wrapping, estimated by character width.
    let width = area.width.saturating_sub(2).max(1) as usize;
    let rows: usize = lines
        .iter()
        .map(|line| line.width().div_ceil(width).max(1))
        .sum();
    let height = area.height.saturating_sub(2) as usize;
    let max = rows.saturating_sub(height) as u16;
    pane.max_scroll.set(max);
    frame.render_widget(paragraph.scroll((pane.scroll.min(max), 0)), area);
}

fn heading(text: &str) -> Line<'static> {
    Line::from(text.to_string()).fg(ACCENT).bold()
}

fn detail_lines(
    pull_request: &PullRequest,
    detail: Option<&Detail>,
    now: i64,
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(pull_request.title.clone()).bold(),
        Line::from(vec![
            Span::raw(format!(
                "{} → {}",
                branch(&pull_request.source_ref_name),
                branch(&pull_request.target_ref_name)
            )),
            Span::styled(
                format!(
                    "  by {}, {} ago{}",
                    pull_request.created_by.display_name,
                    age(&pull_request.creation_date, now),
                    if pull_request.is_draft { ", draft" } else { "" }
                ),
                Style::new().fg(MUTED),
            ),
        ]),
        Line::default(),
        heading("Reviewers"),
    ];
    for reviewer in &pull_request.reviewers {
        let (symbol, color) = vote_symbol(reviewer.vote);
        lines.push(Line::from(vec![
            Span::styled(format!("  {symbol:<3}"), Style::new().fg(color)),
            Span::raw(format!("{:<26}", vote_label(reviewer.vote))),
            Span::raw(reviewer.display_name.clone()),
            Span::styled(
                if reviewer.is_required {
                    " (required)"
                } else {
                    ""
                },
                Style::new().fg(MUTED),
            ),
        ]));
    }
    lines.push(Line::default());
    lines.push(heading("Description"));
    lines.extend(
        pull_request
            .description
            .lines()
            .map(|line| Line::from(format!("  {line}"))),
    );
    let Some(detail) = detail else {
        lines.push(Line::default());
        lines.push(Line::from("loading files and threads…").fg(MUTED));
        return lines;
    };
    lines.push(Line::default());
    lines.push(heading(&format!("Files ({})", detail.changes.len())));
    for change in &detail.changes {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {:<8}", change.change_type),
                Style::new().fg(MUTED),
            ),
            Span::raw(change.item.path.clone()),
        ]));
    }
    lines.push(Line::default());
    lines.push(heading(&format!("Threads ({})", detail.threads.len())));
    for thread in &detail.threads {
        let status = thread.status.clone().unwrap_or_default();
        let color = if status == "active" {
            Color::Yellow
        } else {
            MUTED
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  [{status}] "), Style::new().fg(color)),
            Span::raw(thread.location().unwrap_or_else(|| "(pull request)".into())),
        ]));
        for comment in thread.human_comments() {
            let mut content = comment.content.lines();
            lines.push(Line::from(vec![
                Span::styled(
                    format!("    {}: ", comment.author.display_name),
                    Style::new().fg(Color::Cyan),
                ),
                Span::raw(content.next().unwrap_or("").to_string()),
            ]));
            lines.extend(content.map(|line| Line::from(format!("      {line}"))));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ListResponse;
    use crate::api::Me;
    use crate::api::pull_requests::Thread;
    use crate::api::pull_requests::tests::{LIST, THREADS};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    fn context(me: bool) -> Context {
        Context {
            org: "acme".into(),
            project: Some("P".into()),
            team: None,
            me: me.then(|| Me {
                id: "me-1".into(),
                name: "Roe Rick".into(),
            }),
            ..Context::default()
        }
    }

    fn scope() -> Scope {
        context(true).scope().unwrap()
    }

    fn pull_request(id: u32) -> PullRequest {
        let list: ListResponse<PullRequest> = serde_json::from_str(LIST).unwrap();
        let mut pull_request = list.value[0].clone();
        pull_request.pull_request_id = id;
        pull_request
    }

    fn loaded_state() -> State {
        let mut state = State::default();
        let context = context(true);
        state.on_activate(&context);
        state.on_response(
            Response::List(Ok(vec![
                (Section::Mine, pull_request(3)),
                (Section::ToReview, pull_request(1)),
                (Section::ToReview, pull_request(2)),
            ])),
            &context,
        );
        state
    }

    fn press(state: &mut State, code: KeyCode) -> Option<Vec<Effect>> {
        state.on_key(key(code), &context(true))
    }

    #[test]
    fn waits_for_identity_before_loading() {
        let mut state = State::default();
        assert!(state.on_activate(&context(false)).is_empty());
        let effects = state.on_activate(&context(true));
        assert_eq!(
            effects,
            vec![fetch(Request::List {
                scope: scope(),
                me: "me-1".into()
            })]
        );
        assert!(state.on_activate(&context(true)).is_empty());
    }

    #[test]
    fn sorts_sections_and_navigates() {
        let mut state = loaded_state();
        let ids = |state: &State| -> Vec<u32> {
            state
                .rows
                .iter()
                .map(|(_, pr)| pr.pull_request_id)
                .collect()
        };
        assert_eq!(ids(&state), vec![1, 2, 3]);
        press(&mut state, KeyCode::Char('j'));
        assert_eq!(state.selected().unwrap().pull_request_id, 2);
        press(&mut state, KeyCode::Char('s'));
        assert_eq!(state.selected().unwrap().pull_request_id, 3);
        press(&mut state, KeyCode::Char('s'));
        assert_eq!(state.selected().unwrap().pull_request_id, 1);
    }

    #[test]
    fn enter_opens_detail_and_q_closes_it() {
        let mut state = loaded_state();
        let effects = press(&mut state, KeyCode::Enter).unwrap();
        assert_eq!(
            effects,
            vec![fetch(Request::Detail {
                scope: scope(),
                repository: "repo-1".into(),
                id: 1
            })]
        );
        assert!(state.detail.is_some());
        assert_eq!(press(&mut state, KeyCode::Char('q')), Some(Vec::new()));
        assert!(state.detail.is_none());
        assert_eq!(press(&mut state, KeyCode::Char('q')), None);
    }

    #[test]
    fn detail_response_for_other_pull_request_is_ignored() {
        let mut state = loaded_state();
        press(&mut state, KeyCode::Enter);
        let detail = Detail {
            pull_request: pull_request(9),
            changes: Vec::new(),
            threads: Vec::new(),
        };
        state.on_response(Response::Detail(9, Ok(Box::new(detail))), &context(true));
        assert!(state.detail.as_ref().unwrap().detail.is_none());
    }

    #[test]
    fn vote_picker_confirms_put_for_me() {
        let mut state = loaded_state();
        press(&mut state, KeyCode::Char('v'));
        assert_eq!(state.vote_picker, Some(0));
        press(&mut state, KeyCode::Char('j'));
        press(&mut state, KeyCode::Char('j'));
        press(&mut state, KeyCode::Char('j'));
        let effects = press(&mut state, KeyCode::Enter).unwrap();
        assert_eq!(state.vote_picker, None);
        let [Effect::Confirm { prompt, then }] = effects.as_slice() else {
            panic!("expected confirm, got {effects:?}");
        };
        assert!(prompt.starts_with("wait for author !1"));
        assert_eq!(
            then,
            &vec![fetch(Request::Vote {
                scope: scope(),
                repository: "repo-1".into(),
                id: 1,
                reviewer: "me-1".into(),
                vote: -5
            })]
        );
    }

    #[test]
    fn vote_picker_cancels_on_esc() {
        let mut state = loaded_state();
        press(&mut state, KeyCode::Char('v'));
        assert_eq!(press(&mut state, KeyCode::Esc), Some(Vec::new()));
        assert_eq!(state.vote_picker, None);
    }

    #[test]
    fn comment_goes_through_editor_then_confirm() {
        let mut state = loaded_state();
        let edit = Edit::Comment {
            repository: "repo-1".into(),
            pull_request: 1,
        };
        assert_eq!(
            press(&mut state, KeyCode::Char('c')),
            Some(vec![Effect::Edit {
                text: String::new(),
                purpose: EditPurpose::PullRequests(edit.clone()),
            }])
        );
        let effects = state.on_edited(edit, "nice".into(), &context(true));
        assert_eq!(
            effects,
            vec![Effect::Confirm {
                prompt: "post comment on !1?".into(),
                then: vec![fetch(Request::Comment {
                    scope: scope(),
                    repository: "repo-1".into(),
                    id: 1,
                    text: "nice".into()
                })],
            }]
        );
    }

    #[test]
    fn successful_write_refreshes_list_and_open_detail() {
        let mut state = loaded_state();
        press(&mut state, KeyCode::Enter);
        let effects = state.on_response(
            Response::Written {
                scope: scope(),
                repository: "repo-1".into(),
                id: 1,
                done: "!1: approved".into(),
                result: Ok(()),
            },
            &context(true),
        );
        assert_eq!(
            effects,
            vec![
                Effect::Status("!1: approved".into()),
                fetch(Request::List {
                    scope: scope(),
                    me: "me-1".into()
                }),
                fetch(Request::Detail {
                    scope: scope(),
                    repository: "repo-1".into(),
                    id: 1
                }),
            ]
        );
    }

    #[test]
    fn errors_become_status() {
        let mut state = State::default();
        let effects =
            state.on_response(Response::List(Err(anyhow::anyhow!("boom"))), &context(true));
        assert_eq!(effects, vec![Effect::Status("error: boom".into())]);
    }

    #[test]
    fn second_list_response_keeps_the_selected_pull_request() {
        let mut state = loaded_state();
        press(&mut state, KeyCode::Char('j'));
        assert_eq!(state.selected().unwrap().pull_request_id, 2);
        state.on_response(
            Response::List(Ok(vec![
                (Section::ToReview, pull_request(9)),
                (Section::ToReview, pull_request(1)),
                (Section::ToReview, pull_request(2)),
            ])),
            &context(true),
        );
        assert_eq!(state.selected().unwrap().pull_request_id, 2);
        state.on_response(
            Response::List(Ok(vec![(Section::ToReview, pull_request(9))])),
            &context(true),
        );
        assert_eq!(state.selected().unwrap().pull_request_id, 9);
    }

    #[test]
    fn second_detail_response_keeps_pane_and_scroll() {
        let mut state = loaded_state();
        press(&mut state, KeyCode::Enter);
        let detail = || {
            Response::Detail(
                1,
                Ok(Box::new(Detail {
                    pull_request: pull_request(1),
                    changes: Vec::new(),
                    threads: Vec::new(),
                })),
            )
        };
        state.on_response(detail(), &context(true));
        state.detail.as_mut().unwrap().scroll = 4;
        state.on_response(detail(), &context(true));
        let pane = state.detail.as_ref().unwrap();
        assert_eq!(pane.scroll, 4);
        assert!(pane.detail.is_some());
        let effects = state.on_response(
            Response::Detail(
                1,
                Err(anyhow::anyhow!("offline: GET https://dev.azure.com/x")),
            ),
            &context(true),
        );
        assert_eq!(
            effects,
            [Effect::Status("offline, showing cached data".into())]
        );
        assert!(state.detail.as_ref().unwrap().detail.is_some());
    }

    #[test]
    fn offline_errors_keep_the_list_and_refuse_writes() {
        let mut state = loaded_state();
        let effects = state.on_response(
            Response::List(Err(anyhow::anyhow!("offline: GET https://dev.azure.com/x"))),
            &context(true),
        );
        assert_eq!(
            effects,
            [Effect::Status("offline, showing cached data".into())]
        );
        assert_eq!(state.rows.len(), 3);
        let effects = state.on_response(
            Response::Written {
                scope: scope(),
                repository: "repo-1".into(),
                id: 1,
                done: "done".into(),
                result: Err(anyhow::anyhow!("offline: PUT https://dev.azure.com/x")),
            },
            &context(true),
        );
        assert_eq!(effects, [Effect::Status("offline: writes disabled".into())]);
    }

    #[test]
    fn open_and_yank_use_encoded_repo_name() {
        let mut state = loaded_state();
        let url = "https://dev.azure.com/acme/P/_git/release%20docs/pullrequest/1";
        assert_eq!(
            press(&mut state, KeyCode::Char('o')),
            Some(vec![Effect::Open(url.into())])
        );
        assert_eq!(
            press(&mut state, KeyCode::Char('y')),
            Some(vec![Effect::Yank(url.into())])
        );
    }

    #[test]
    fn filter_captures_keys() {
        let mut state = loaded_state();
        for c in "/v".chars() {
            assert_eq!(press(&mut state, KeyCode::Char(c)), Some(Vec::new()));
        }
        assert_eq!(state.vote_picker, None);
    }

    #[test]
    fn labels_votes() {
        assert_eq!(vote_label(10), "approved");
        assert_eq!(vote_label(5), "approved with suggestions");
        assert_eq!(vote_label(0), "no vote");
        assert_eq!(vote_label(-5), "waiting for author");
        assert_eq!(vote_label(-10), "rejected");
        assert_eq!(vote_summary(&pull_request(1)), "1/2 ⏸");
    }

    #[test]
    fn formats_branch_and_age() {
        assert_eq!(branch("refs/heads/feature/x"), "feature/x");
        assert_eq!(epoch_seconds("1970-01-02T00:00:01.5Z"), Some(86401));
        assert_eq!(epoch_seconds("2000-03-01T00:00:00Z"), Some(951_868_800));
        let now = epoch_seconds("2026-12-11T14:42:52Z").unwrap();
        assert_eq!(age("2026-12-08T14:42:52.0398148Z", now), "3d");
        assert_eq!(age("2026-12-11T12:00:00Z", now), "2h");
        assert_eq!(age("2022-10-26T14:42:52Z", now), "4y");
        assert_eq!(age("garbage", now), "");
    }

    #[test]
    fn detail_lines_show_threads_with_location() {
        let threads: ListResponse<Thread> = serde_json::from_str(THREADS).unwrap();
        let detail = Detail {
            pull_request: pull_request(1),
            changes: Vec::new(),
            threads: threads.value.into_iter().filter(Thread::is_human).collect(),
        };
        let text: Vec<String> = detail_lines(&detail.pull_request, Some(&detail), 0)
            .iter()
            .map(|line| line.to_string())
            .collect();
        assert!(text.contains(&"  [active] /docs/notes.md:79".to_string()));
        assert!(text.contains(&"    Roe Rick: done".to_string()));
        assert!(text.iter().any(|line| line.contains("(required)")));
        assert!(!text.iter().any(|line| line.contains("voted 10")));
    }
}
