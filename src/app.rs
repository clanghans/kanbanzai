use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::api::{Me, Project, Scope};
use std::path::PathBuf;

use crate::settings::{self, Choices, Teams};
use crate::views::{board, pull_requests, work_items};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    WorkItems,
    Board,
    PullRequests,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::WorkItems, Tab::Board, Tab::PullRequests];

    pub fn title(self) -> &'static str {
        match self {
            Tab::WorkItems => "Work items",
            Tab::Board => "Board",
            Tab::PullRequests => "Pull requests",
        }
    }

    /// For narrow terminals.
    pub fn short_title(self) -> &'static str {
        match self {
            Tab::WorkItems => "Items",
            Tab::Board => "Board",
            Tab::PullRequests => "PRs",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap()
    }

    fn cycle(self, step: isize) -> Tab {
        let count = Self::ALL.len() as isize;
        Self::ALL[(self.index() as isize + step).rem_euclid(count) as usize]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Normal,
    Help,
    Command(String),
    ProjectPicker {
        selected: usize,
    },
    /// `y` runs `then`, anything else cancels.
    Confirm {
        prompt: String,
        then: Vec<Effect>,
    },
}

/// Where the user is working. Views read it, only `App` changes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Context {
    pub org: String,
    pub project: Option<String>,
    /// Board team. `None` lets the board view pick one.
    pub team: Option<String>,
    pub me: Option<Me>,
    /// Main checkouts in the workspace, offered for ticket worktrees.
    pub repos: Vec<PathBuf>,
    /// Repo chosen last per area path, preselected in the repo picker.
    pub remembered_repos: Choices,
    /// Work item states in list order (`KZ_STATE_ORDER`). Empty means the default.
    pub state_order: Vec<String>,
}

impl Context {
    pub fn scope(&self) -> Option<Scope> {
        Some(Scope {
            org: self.org.clone(),
            project: self.project.clone()?,
        })
    }
}

/// Everything a key press or response can cause. `App` and the views stay free of
/// I/O so they are unit-testable. `main` executes the remaining effects.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Quit,
    Fetch(Request),
    /// Ask `prompt [y/N]` in the status line, run `then` on `y`. Use for every write.
    Confirm {
        prompt: String,
        then: Vec<Effect>,
    },
    /// Suspend the TUI, open `$EDITOR` on `text`, hand the result to the view
    /// that owns `purpose` via `on_edited`.
    Edit {
        text: String,
        purpose: EditPurpose,
    },
    /// Open a URL in the browser.
    Open(String),
    /// Copy text to the clipboard (OSC 52).
    Yank(String),
    /// Jump to the work items view and show this item's detail.
    OpenWorkItem(u32),
    /// Jump to the work items view, show the detail, then offer an agent session.
    StartAgent(u32),
    /// Write the ticket snapshot and run `KZ_AGENT_COMMAND` (`main` does the I/O).
    LaunchAgent(AgentLaunch),
    Status(String),
    /// Use this board team from now on and remember it for the project.
    SetTeam(String),
    /// Persist the remembered teams (`main` writes the settings file).
    SaveTeams(Teams),
    /// Persist remembered choices to this settings file.
    SaveChoices(&'static str, Choices),
}

/// A work item handed to an agent session.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentLaunch {
    pub id: u32,
    pub title: String,
    pub url: String,
    pub rev: u32,
    /// Markdown snapshot of the ticket, written to a file for the agent.
    pub ticket: String,
    pub area: String,
    /// `None` runs the agent in kz's current directory.
    pub worktree: Option<Worktree>,
}

/// Branch to check out next to a main checkout (`<repo>/<branch>`).
#[derive(Debug, Clone, PartialEq)]
pub struct Worktree {
    pub main_checkout: PathBuf,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Me { org: String },
    Projects { org: String },
    WorkItems(work_items::Request),
    Board(board::Request),
    PullRequests(pull_requests::Request),
}

/// Where a response came from. Every fetch yields at most one `Cache` response
/// (immediately, if everything was cached) followed by exactly one `Live` response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Cache { fetched_at: i64 },
    Live,
}

pub enum Response {
    Me(anyhow::Result<Me>),
    Projects(anyhow::Result<Vec<Project>>),
    WorkItems(work_items::Response),
    Board(board::Response),
    PullRequests(pull_requests::Response),
}

#[derive(Debug, Clone, PartialEq)]
pub enum EditPurpose {
    WorkItems(work_items::Edit),
    PullRequests(pull_requests::Edit),
}

/// Status line text for a failed read. Being offline is expected, the view keeps
/// showing cached data and the full URL would only be noise.
pub fn error_status(error: &anyhow::Error) -> String {
    if is_offline(error) {
        "offline, showing cached data".into()
    } else {
        format!("error: {error:#}")
    }
}

/// Status line text for a failed write.
pub fn write_error_status(error: &anyhow::Error) -> String {
    if is_offline(error) {
        "offline: writes disabled".into()
    } else {
        format!("error: {error:#}")
    }
}

fn is_offline(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.to_string().starts_with("offline:"))
}

/// A write with an expected `rev` failed because the item changed on the server.
pub fn is_stale_rev(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("changed since it was loaded")
}

pub const GLOBAL_HELP: &[(&str, &str)] = &[
    ("1 2 3  Tab", "switch view"),
    ("j k  g G", "move"),
    ("Ctrl-d Ctrl-u", "half page"),
    ("/", "filter list"),
    ("r", "refresh"),
    ("o  y", "open in browser, copy URL"),
    (":org <name>", "switch organization"),
    (":project [name]", "switch project (picker)"),
    (":team <name>", "board team"),
    (": … Tab", "complete commands, orgs, projects, teams"),
    ("?", "this help"),
    ("q  :q  Ctrl-c", "back / quit"),
];

/// Commands for `:` completion. A trailing space means the command takes an argument.
const COMMANDS: &[&str] = &["org ", "project ", "team ", "quit"];
const WORK_ITEM_COMMANDS: &[&str] = &["wiql ", "id "];

pub struct App {
    pub tab: Tab,
    pub mode: Mode,
    /// Tab completion in command mode: the text typed before the first Tab and
    /// the index of the candidate shown.
    pub completion: Option<(String, usize)>,
    pub orgs: Vec<String>,
    pub context: Context,
    pub projects: Vec<Project>,
    pub status: String,
    pub pending: usize,
    /// Set through `set_online` by `main` after every loop iteration.
    pub online: bool,
    /// `fetched_at` of the cached data currently shown, until live data replaces it.
    pub cached_at: Option<i64>,
    pub tick: usize,
    /// Bumped on org/project change. Responses from an older generation are dropped.
    pub generation: u64,
    pub work_items: work_items::State,
    pub board: board::State,
    pub pull_requests: pull_requests::State,
    /// Board team per org and project, loaded from and saved to the settings file.
    pub teams: Teams,
    /// Last project per org, opened on startup instead of the project picker.
    pub last_projects: Choices,
}

impl App {
    /// Returns the app plus the requests to fire on startup. `team` (from `ADO_TEAM`)
    /// wins over the remembered team of the start project.
    pub fn new(
        orgs: Vec<String>,
        project: Option<String>,
        team: Option<String>,
        teams: Teams,
        last_projects: Choices,
    ) -> (Self, Vec<Effect>) {
        let org = orgs.first().cloned().unwrap_or_default();
        let team = team.or_else(|| teams.get(&org, project.as_deref()?));
        let mut app = App {
            tab: Tab::WorkItems,
            mode: Mode::Normal,
            completion: None,
            orgs,
            context: Context {
                org,
                project,
                team,
                me: None,
                ..Context::default()
            },
            projects: Vec::new(),
            status: String::new(),
            pending: 0,
            online: true,
            cached_at: None,
            tick: 0,
            generation: 0,
            work_items: Default::default(),
            board: Default::default(),
            pull_requests: Default::default(),
            teams,
            last_projects,
        };
        let effects = app.connect();
        (app, effects)
    }

    fn connect(&mut self) -> Vec<Effect> {
        if self.context.org.is_empty() {
            self.status = "no organization: set AZURE_DEVOPS_ORGS or use :org <name>".into();
            return Vec::new();
        }
        let mut effects = vec![Effect::Fetch(Request::Me {
            org: self.context.org.clone(),
        })];
        let org = &self.context.org;
        if self.context.project.is_none()
            && let Some(project) = self.last_projects.get(org)
        {
            self.context.team = self.teams.get(org, project);
            self.context.project = Some(project.to_string());
            self.status = format!("project: {project} (:project to change)");
        }
        if self.context.project.is_none() {
            self.mode = Mode::ProjectPicker { selected: 0 };
            effects.push(Effect::Fetch(Request::Projects {
                org: self.context.org.clone(),
            }));
        }
        let mut effects = self.route(effects);
        // `me` may still be loading. Views must cope with `context.me == None`.
        effects.extend(self.activate());
        effects
    }

    fn reset_views(&mut self) {
        self.generation += 1;
        self.work_items = Default::default();
        self.board = Default::default();
        self.pull_requests = Default::default();
    }

    fn set_project(&mut self, project: String) -> Vec<Effect> {
        self.status = format!("project: {project}");
        self.context.team = self.teams.get(&self.context.org, &project);
        let mut effects = Vec::new();
        if self.last_projects.set(&self.context.org, &project) {
            effects.push(Effect::SaveChoices(
                settings::PROJECTS,
                self.last_projects.clone(),
            ));
        }
        self.context.project = Some(project);
        self.reset_views();
        effects.extend(self.activate());
        effects
    }

    fn set_team(&mut self, team: String) -> Vec<Effect> {
        self.status = format!("team: {team}");
        if let Some(project) = &self.context.project {
            self.teams.set(&self.context.org, project, &team);
        }
        self.context.team = Some(team);
        // No generation bump: other views keep their requests. The board drops
        // iteration answers for a team that is no longer selected.
        self.board = Default::default();
        let mut effects = vec![Effect::SaveTeams(self.teams.clone())];
        if self.tab == Tab::Board {
            effects.extend(self.activate());
        }
        effects
    }

    fn activate(&mut self) -> Vec<Effect> {
        let context = &self.context;
        let effects = match self.tab {
            Tab::WorkItems => self.work_items.on_activate(context),
            Tab::Board => self.board.on_activate(context),
            Tab::PullRequests => self.pull_requests.on_activate(context),
        };
        self.route(effects)
    }

    fn switch_tab(&mut self, tab: Tab) -> Vec<Effect> {
        self.tab = tab;
        self.activate()
    }

    /// Applies the effects `App` owns and passes the rest on to `main`.
    fn route(&mut self, effects: Vec<Effect>) -> Vec<Effect> {
        let mut out = Vec::new();
        for effect in effects {
            match effect {
                Effect::Fetch(_) => {
                    self.pending += 1;
                    out.push(effect);
                }
                Effect::Confirm { prompt, then } => self.mode = Mode::Confirm { prompt, then },
                Effect::OpenWorkItem(id) => {
                    self.tab = Tab::WorkItems;
                    let opened = self.work_items.open(id, &self.context);
                    out.extend(self.route(opened));
                }
                Effect::StartAgent(id) => {
                    self.tab = Tab::WorkItems;
                    let started = self.work_items.start_agent(id, &self.context);
                    out.extend(self.route(started));
                }
                Effect::Status(status) => self.status = status,
                Effect::SetTeam(team) => out.extend(self.set_team(team)),
                Effect::Quit
                | Effect::Edit { .. }
                | Effect::Open(_)
                | Effect::Yank(_)
                | Effect::SaveTeams(_)
                | Effect::SaveChoices(..) => out.push(effect),
                Effect::LaunchAgent(launch) => {
                    if let Some(worktree) = &launch.worktree {
                        let repos = &mut self.context.remembered_repos;
                        let repo = worktree.main_checkout.to_string_lossy();
                        if repos.set(&launch.area, &repo) {
                            out.push(Effect::SaveChoices(settings::REPOS, repos.clone()));
                        }
                    }
                    out.push(Effect::LaunchAgent(launch));
                }
            }
        }
        out
    }

    pub fn on_response(
        &mut self,
        generation: u64,
        source: Source,
        response: Response,
    ) -> Vec<Effect> {
        if source == Source::Live {
            self.pending = self.pending.saturating_sub(1);
        }
        if generation != self.generation {
            return Vec::new();
        }
        if let Source::Cache { fetched_at } = source {
            self.cached_at = Some(self.cached_at.map_or(fetched_at, |at| at.min(fetched_at)));
        }
        let context = &self.context;
        let effects = match response {
            Response::Me(Ok(me)) => {
                self.context.me = Some(me);
                // Views that need `me` (e.g. "my PRs") wait for it in `on_activate`.
                return self.activate();
            }
            Response::Projects(Ok(projects)) => {
                self.projects = projects;
                Vec::new()
            }
            Response::Me(Err(error)) | Response::Projects(Err(error)) => {
                vec![Effect::Status(error_status(&error))]
            }
            Response::WorkItems(response) => self.work_items.on_response(response, context),
            Response::Board(response) => self.board.on_response(response, context),
            Response::PullRequests(response) => self.pull_requests.on_response(response, context),
        };
        self.route(effects)
    }

    /// `main` calls this after each batch of responses. Live data replaces the
    /// cached data only once every request has finished while online.
    pub fn set_online(&mut self, online: bool) {
        self.online = online;
        if online && self.pending == 0 {
            self.cached_at = None;
        }
    }

    /// `text` is `None` when the editor failed or the user left the buffer empty/unchanged.
    pub fn on_edited(&mut self, purpose: EditPurpose, text: Option<String>) -> Vec<Effect> {
        let Some(text) = text else {
            self.status = "edit cancelled (empty or unchanged)".into();
            return Vec::new();
        };
        let context = &self.context;
        let effects = match purpose {
            EditPurpose::WorkItems(edit) => self.work_items.on_edited(edit, text, context),
            EditPurpose::PullRequests(edit) => self.pull_requests.on_edited(edit, text, context),
        };
        self.route(effects)
    }

    /// Hint from the active view (filter input, selection info) for the status line.
    pub fn view_hint(&self) -> Option<String> {
        match self.tab {
            Tab::WorkItems => self.work_items.hint(),
            Tab::Board => self.board.hint(),
            Tab::PullRequests => self.pull_requests.hint(),
        }
    }

    pub fn view_help(&self) -> &'static [(&'static str, &'static str)] {
        match self.tab {
            Tab::WorkItems => self.work_items.help(),
            Tab::Board => self.board.help(),
            Tab::PullRequests => self.pull_requests.help(),
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return vec![Effect::Quit];
        }
        if !matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            self.completion = None;
        }
        match &mut self.mode {
            Mode::Normal => self.on_normal_key(key),
            Mode::Help => {
                self.mode = Mode::Normal;
                Vec::new()
            }
            Mode::Confirm { then, .. } => {
                let then = std::mem::take(then);
                self.mode = Mode::Normal;
                if key.code == KeyCode::Char('y') {
                    self.route(then)
                } else {
                    self.status = "cancelled".into();
                    Vec::new()
                }
            }
            Mode::Command(line) if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) => {
                let (typed, index) = match self.completion.take() {
                    Some((typed, index)) => (typed, Some(index)),
                    None => (line.clone(), None),
                };
                // `:project ` completes from the project list, load it on first use.
                if typed.starts_with("project ") && self.projects.is_empty() {
                    let fetch = Effect::Fetch(Request::Projects {
                        org: self.context.org.clone(),
                    });
                    self.status = "loading projects, press Tab again".into();
                    return self.route(vec![fetch]);
                }
                let candidates = completions(&typed, &self.completion_sources());
                if candidates.is_empty() {
                    return Vec::new();
                }
                let count = candidates.len();
                let index = match (index, key.code) {
                    (None, KeyCode::Tab) => 0,
                    (None, _) => count - 1,
                    (Some(index), KeyCode::Tab) => (index + 1) % count,
                    (Some(index), _) => (index + count - 1) % count,
                };
                if let Mode::Command(line) = &mut self.mode {
                    *line = candidates[index].clone();
                }
                // A unique match is final, so hints restart from the completed text.
                self.completion = (count > 1).then_some((typed, index));
                Vec::new()
            }
            Mode::Command(line) => match key.code {
                KeyCode::Esc => {
                    self.mode = Mode::Normal;
                    Vec::new()
                }
                KeyCode::Enter => {
                    let line = std::mem::take(line);
                    self.mode = Mode::Normal;
                    self.run_command(&line)
                }
                KeyCode::Backspace => {
                    if line.pop().is_none() {
                        self.mode = Mode::Normal;
                    }
                    Vec::new()
                }
                KeyCode::Char(c) => {
                    line.push(c);
                    Vec::new()
                }
                _ => Vec::new(),
            },
            Mode::ProjectPicker { selected } => {
                let last = self.projects.len().saturating_sub(1);
                match key.code {
                    KeyCode::Char('j') | KeyCode::Down => *selected = (*selected + 1).min(last),
                    KeyCode::Char('k') | KeyCode::Up => *selected = selected.saturating_sub(1),
                    KeyCode::Char('g') | KeyCode::Home => *selected = 0,
                    KeyCode::Char('G') | KeyCode::End => *selected = last,
                    KeyCode::Enter => {
                        if let Some(project) = self.projects.get(*selected) {
                            let name = project.name.clone();
                            self.mode = Mode::Normal;
                            return self.set_project(name);
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    _ => {}
                }
                Vec::new()
            }
        }
    }

    /// Candidates for `:` completion: commands, orgs, projects and board teams.
    fn completion_sources(&self) -> Sources<'_> {
        let mut commands = COMMANDS.to_vec();
        if self.tab == Tab::WorkItems {
            commands.extend(WORK_ITEM_COMMANDS);
        }
        Sources {
            commands,
            orgs: self.orgs.iter().map(String::as_str).collect(),
            projects: self.projects.iter().map(|p| p.name.as_str()).collect(),
            teams: self.board.team_names().collect(),
        }
    }

    /// Matches shown next to the command line, and the selected one while cycling.
    pub fn command_hints(&self) -> (Vec<String>, Option<usize>) {
        let Mode::Command(line) = &self.mode else {
            return (Vec::new(), None);
        };
        match &self.completion {
            Some((typed, index)) => (completions(typed, &self.completion_sources()), Some(*index)),
            None => (completions(line, &self.completion_sources()), None),
        }
    }

    fn on_normal_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let context = &self.context;
        let consumed = match self.tab {
            Tab::WorkItems => self.work_items.on_key(key, context),
            Tab::Board => self.board.on_key(key, context),
            Tab::PullRequests => self.pull_requests.on_key(key, context),
        };
        if let Some(effects) = consumed {
            return self.route(effects);
        }
        match key.code {
            KeyCode::Char('q') => return vec![Effect::Quit],
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char(':') => self.mode = Mode::Command(String::new()),
            KeyCode::Char('1') => return self.switch_tab(Tab::WorkItems),
            KeyCode::Char('2') => return self.switch_tab(Tab::Board),
            KeyCode::Char('3') => return self.switch_tab(Tab::PullRequests),
            KeyCode::Tab => return self.switch_tab(self.tab.cycle(1)),
            KeyCode::BackTab => return self.switch_tab(self.tab.cycle(-1)),
            _ => {}
        }
        Vec::new()
    }

    fn run_command(&mut self, line: &str) -> Vec<Effect> {
        let (command, argument) = match line.trim().split_once(' ') {
            Some((command, argument)) => (command, argument.trim()),
            None => (line.trim(), ""),
        };
        match (command, argument) {
            ("q" | "quit", _) => vec![Effect::Quit],
            ("org", "") => {
                self.status = format!("orgs: {}", self.orgs.join(", "));
                Vec::new()
            }
            ("org", org) => {
                self.context = Context {
                    org: org.to_string(),
                    ..Context::default()
                };
                self.projects.clear();
                self.reset_views();
                self.connect()
            }
            ("project", "") => {
                self.mode = Mode::ProjectPicker { selected: 0 };
                if self.projects.is_empty() {
                    let fetch = Effect::Fetch(Request::Projects {
                        org: self.context.org.clone(),
                    });
                    self.route(vec![fetch])
                } else {
                    Vec::new()
                }
            }
            ("project", project) => self.set_project(project.to_string()),
            ("team", "") => {
                self.tab = Tab::Board;
                let mut effects = self.activate();
                let picker = self.board.open_team_picker(&self.context);
                effects.extend(self.route(picker));
                effects
            }
            ("team", team) => self.set_team(team.to_string()),
            ("", _) => Vec::new(),
            (unknown, _) => {
                let context = &self.context;
                let handled = match self.tab {
                    Tab::WorkItems => self.work_items.on_command(unknown, argument, context),
                    Tab::Board => None,
                    Tab::PullRequests => None,
                };
                match handled {
                    Some(effects) => self.route(effects),
                    None => {
                        self.status = format!("unknown command: {unknown}");
                        Vec::new()
                    }
                }
            }
        }
    }
}

pub struct Sources<'a> {
    pub commands: Vec<&'a str>,
    pub orgs: Vec<&'a str>,
    pub projects: Vec<&'a str>,
    pub teams: Vec<&'a str>,
}

/// Full command lines that complete `line`. Prefix matches come first, then
/// case-insensitive substring matches (`:project adap` finds `VRTE-Adaptive`).
pub fn completions(line: &str, sources: &Sources) -> Vec<String> {
    let (head, values, typed) = match line.split_once(' ') {
        None => ("", &sources.commands, line),
        Some(("org", typed)) => ("org ", &sources.orgs, typed),
        Some(("project", typed)) => ("project ", &sources.projects, typed),
        Some(("team", typed)) => ("team ", &sources.teams, typed),
        Some(_) => return Vec::new(),
    };
    let typed = typed.to_lowercase();
    let (mut prefix, mut inner): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    for value in values {
        let lower = value.to_lowercase();
        if lower.starts_with(&typed) {
            prefix.push(value);
        } else if !typed.is_empty() && lower.contains(&typed) {
            inner.push(value);
        }
    }
    prefix.sort_unstable();
    inner.sort_unstable();
    prefix
        .into_iter()
        .chain(inner)
        .filter(|value| head.is_empty() || !value.is_empty())
        .map(|value| format!("{head}{value}"))
        .filter(|candidate| candidate != line)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(app: &mut App, keys: &str) -> Vec<Effect> {
        keys.chars()
            .flat_map(|c| {
                let code = if c == '\n' {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(c)
                };
                app.on_key(KeyEvent::from(code))
            })
            .collect()
    }

    fn project(name: &str) -> Project {
        Project {
            id: name.to_lowercase(),
            name: name.into(),
        }
    }

    fn app_with_project() -> App {
        App::new(
            vec!["org-a".into()],
            Some("P".into()),
            None,
            Teams::default(),
            Choices::default(),
        )
        .0
    }

    #[test]
    fn startup_without_project_fetches_projects_and_opens_picker() {
        let (app, effects) = App::new(
            vec!["org-a".into()],
            None,
            None,
            Teams::default(),
            Choices::default(),
        );
        assert_eq!(app.mode, Mode::ProjectPicker { selected: 0 });
        assert!(effects.contains(&Effect::Fetch(Request::Projects {
            org: "org-a".into()
        })));
        assert_eq!(
            app.pending,
            effects
                .iter()
                .filter(|e| matches!(e, Effect::Fetch(_)))
                .count()
        );
    }

    #[test]
    fn startup_with_project_fetches_identity() {
        let (app, effects) = App::new(
            vec!["org-a".into()],
            Some("P".into()),
            None,
            Teams::default(),
            Choices::default(),
        );
        assert_eq!(app.mode, Mode::Normal);
        assert!(effects.contains(&Effect::Fetch(Request::Me {
            org: "org-a".into()
        })));
    }

    #[test]
    fn picker_selects_project_with_vim_keys() {
        let (mut app, _) = App::new(
            vec!["org-a".into()],
            None,
            None,
            Teams::default(),
            Choices::default(),
        );
        app.on_response(
            0,
            Source::Live,
            Response::Projects(Ok(vec![
                project("Alpha"),
                project("Beta"),
                project("Gamma"),
            ])),
        );
        press(&mut app, "jjjk\n");
        assert_eq!(app.context.project.as_deref(), Some("Beta"));
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn tabs_switch_by_number_and_cycle() {
        let mut app = app_with_project();
        press(&mut app, "3");
        assert_eq!(app.tab, Tab::PullRequests);
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.tab, Tab::WorkItems);
        app.on_key(KeyEvent::from(KeyCode::BackTab));
        assert_eq!(app.tab, Tab::PullRequests);
    }

    #[test]
    fn org_command_reconnects() {
        let mut app = app_with_project();
        let effects = press(&mut app, ":org org-b\n");
        assert_eq!(app.context.org, "org-b");
        assert_eq!(app.context.project, None);
        assert!(effects.contains(&Effect::Fetch(Request::Me {
            org: "org-b".into()
        })));
        assert_eq!(app.mode, Mode::ProjectPicker { selected: 0 });
    }

    #[test]
    fn quit_from_normal_and_command_mode() {
        let mut app = app_with_project();
        assert!(press(&mut app, "q").contains(&Effect::Quit));
        assert!(press(&mut app, ":q\n").contains(&Effect::Quit));
    }

    #[test]
    fn errors_land_in_status_line() {
        let mut app = app_with_project();
        let pending = app.pending;
        app.on_response(0, Source::Live, Response::Me(Err(anyhow::anyhow!("boom"))));
        assert_eq!(app.status, "error: boom");
        assert_eq!(app.pending, pending - 1);
    }

    #[test]
    fn stale_generation_responses_are_dropped() {
        let mut app = app_with_project();
        press(&mut app, ":org org-b\n");
        assert_eq!(app.generation, 1);
        app.on_response(
            0,
            Source::Live,
            Response::Projects(Ok(vec![project("Stale")])),
        );
        assert!(app.projects.is_empty());
    }

    #[test]
    fn confirm_runs_effects_only_on_y() {
        let mut app = app_with_project();
        let fetch = Effect::Fetch(Request::Me { org: "x".into() });
        app.route(vec![Effect::Confirm {
            prompt: "do it?".into(),
            then: vec![fetch.clone()],
        }]);
        assert!(matches!(app.mode, Mode::Confirm { .. }));
        assert_eq!(press(&mut app, "y"), vec![fetch.clone()]);
        assert_eq!(app.mode, Mode::Normal);

        app.route(vec![Effect::Confirm {
            prompt: "do it?".into(),
            then: vec![fetch],
        }]);
        assert!(press(&mut app, "n").is_empty());
        assert_eq!(app.status, "cancelled");
    }

    #[test]
    fn status_effect_sets_status() {
        let mut app = app_with_project();
        assert!(app.route(vec![Effect::Status("hi".into())]).is_empty());
        assert_eq!(app.status, "hi");
    }

    #[test]
    fn cancelled_edit_reports_status() {
        let mut app = app_with_project();
        let purpose = EditPurpose::WorkItems(work_items::Edit::Comment { id: 1 });
        assert!(app.on_edited(purpose, None).is_empty());
        assert!(app.status.starts_with("edit cancelled"));
    }

    #[test]
    fn only_live_responses_finish_a_request() {
        let mut app = app_with_project();
        let pending = app.pending;
        app.on_response(
            0,
            Source::Cache { fetched_at: 100 },
            Response::Me(Err(anyhow::anyhow!("x"))),
        );
        assert_eq!(app.pending, pending);
        assert_eq!(app.cached_at, Some(100));
        app.on_response(0, Source::Live, Response::Me(Err(anyhow::anyhow!("x"))));
        assert_eq!(app.pending, pending - 1);
    }

    #[test]
    fn offline_errors_are_short() {
        let offline = anyhow::anyhow!("offline: GET https://dev.azure.com/x: connect error");
        assert_eq!(error_status(&offline), "offline, showing cached data");
        assert_eq!(write_error_status(&offline), "offline: writes disabled");
        let other = anyhow::anyhow!("404: nope");
        assert_eq!(error_status(&other), "error: 404: nope");
        assert_eq!(write_error_status(&other), "error: 404: nope");

        let mut app = app_with_project();
        app.on_response(0, Source::Live, Response::Me(Err(offline)));
        assert_eq!(app.status, "offline, showing cached data");
    }

    #[test]
    fn cached_at_clears_once_everything_is_live() {
        let mut app = app_with_project();
        app.pending = 1;
        app.on_response(
            0,
            Source::Cache { fetched_at: 100 },
            Response::Projects(Ok(vec![])),
        );
        assert_eq!(app.cached_at, Some(100));
        app.on_response(0, Source::Live, Response::Projects(Ok(vec![])));
        app.set_online(false);
        assert_eq!(app.cached_at, Some(100), "offline keeps the cache age");
        app.set_online(true);
        assert_eq!(app.cached_at, None);
    }

    #[test]
    fn remembered_team_is_used_for_its_project() {
        let mut teams = Teams::default();
        teams.set("org-a", "P", "Platform");
        teams.set("org-a", "Q", "Quality");
        let (mut app, _) = App::new(
            vec!["org-a".into()],
            Some("P".into()),
            None,
            teams.clone(),
            Choices::default(),
        );
        assert_eq!(app.context.team.as_deref(), Some("Platform"));
        press(&mut app, ":project Q\n");
        assert_eq!(app.context.team.as_deref(), Some("Quality"));
        press(&mut app, ":project R\n");
        assert_eq!(app.context.team, None);

        let (app, _) = App::new(
            vec!["org-a".into()],
            Some("P".into()),
            Some("Env".into()),
            teams,
            Choices::default(),
        );
        assert_eq!(app.context.team.as_deref(), Some("Env"));
    }

    #[test]
    fn setting_a_team_remembers_and_saves_it() {
        let mut app = app_with_project();
        let effects = press(&mut app, ":team Platform Team\n");
        assert_eq!(app.context.team.as_deref(), Some("Platform Team"));
        assert_eq!(
            app.teams.get("org-a", "P").as_deref(),
            Some("Platform Team")
        );
        assert!(effects.contains(&Effect::SaveTeams(app.teams.clone())));
    }

    #[test]
    fn team_command_without_name_opens_the_picker_on_the_board() {
        let mut app = app_with_project();
        let effects = press(&mut app, ":team\n");
        assert_eq!(app.tab, Tab::Board);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Fetch(Request::Board(board::Request::Teams { .. }))
        )));
    }

    #[test]
    fn start_agent_switches_to_work_items_and_loads_the_detail() {
        let mut app = app_with_project();
        app.tab = Tab::Board;
        let effects = app.route(vec![Effect::StartAgent(7)]);
        assert_eq!(app.tab, Tab::WorkItems);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Fetch(Request::WorkItems(work_items::Request::Detail {
                id: 7,
                ..
            }))
        )));
    }

    #[test]
    fn launching_in_a_worktree_remembers_the_repo_per_area() {
        let mut app = app_with_project();
        let launch = AgentLaunch {
            id: 1,
            title: "t".into(),
            url: "u".into(),
            rev: 1,
            ticket: String::new(),
            area: "P\\INFRA".into(),
            worktree: Some(Worktree {
                main_checkout: "/ws/g/r/main".into(),
                branch: "feature/1-t".into(),
            }),
        };
        let effects = app.route(vec![Effect::LaunchAgent(launch.clone())]);
        let mut repos = Choices::default();
        repos.set("P\\INFRA", "/ws/g/r/main");
        assert_eq!(
            effects,
            [
                Effect::SaveChoices(settings::REPOS, repos),
                Effect::LaunchAgent(launch.clone())
            ]
        );
        // Same choice again: nothing new to save.
        assert_eq!(
            app.route(vec![Effect::LaunchAgent(launch.clone())]),
            [Effect::LaunchAgent(launch)]
        );
    }

    #[test]
    fn remembered_project_skips_the_picker_and_a_new_choice_is_saved() {
        let mut last = Choices::default();
        last.set("org-a", "P");
        let mut teams = Teams::default();
        teams.set("org-a", "P", "Platform");
        let (mut app, _) = App::new(vec!["org-a".into()], None, None, teams, last);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.context.project.as_deref(), Some("P"));
        assert_eq!(app.context.team.as_deref(), Some("Platform"));

        let effects = press(&mut app, ":project Q\n");
        let mut expected = Choices::default();
        expected.set("org-a", "Q");
        assert!(effects.contains(&Effect::SaveChoices(settings::PROJECTS, expected)));
        // Choosing the same project again saves nothing.
        let effects = press(&mut app, ":project Q\n");
        assert!(!effects.iter().any(|e| matches!(e, Effect::SaveChoices(..))));
    }

    #[test]
    fn completes_commands_then_arguments() {
        let sources = Sources {
            commands: vec!["org ", "project ", "team ", "quit"],
            orgs: vec!["acme", "beta"],
            projects: vec!["VRTE-Adaptive", "Adaptive-Tools", "Other"],
            teams: vec![],
        };
        assert_eq!(completions("pr", &sources), ["project "]);
        assert_eq!(completions("", &sources).len(), 4);
        assert_eq!(completions("org ", &sources), ["org acme", "org beta"]);
        assert_eq!(
            completions("project adap", &sources),
            ["project Adaptive-Tools", "project VRTE-Adaptive"]
        );
        assert!(completions("team x", &sources).is_empty());
        assert!(completions("wiql x", &sources).is_empty());
    }

    #[test]
    fn tab_cycles_and_typing_restarts_completion() {
        let mut app = app_with_project();
        app.projects = ["Alpha", "Beta", "Alpine"]
            .map(|name| {
                serde_json::from_value(serde_json::json!({"id": name, "name": name})).unwrap()
            })
            .into();
        let tab = |app: &mut App, code| app.on_key(KeyEvent::from(code));
        press(&mut app, ":proj");
        tab(&mut app, KeyCode::Tab);
        assert_eq!(app.mode, Mode::Command("project ".into()));
        assert_eq!(app.completion, None);
        press(&mut app, "al");
        tab(&mut app, KeyCode::Tab);
        assert_eq!(app.mode, Mode::Command("project Alpha".into()));
        tab(&mut app, KeyCode::Tab);
        assert_eq!(app.mode, Mode::Command("project Alpine".into()));
        assert_eq!(
            app.command_hints(),
            (
                vec!["project Alpha".into(), "project Alpine".into()],
                Some(1)
            )
        );
        tab(&mut app, KeyCode::BackTab);
        assert_eq!(app.mode, Mode::Command("project Alpha".into()));
        press(&mut app, "\n");
        assert_eq!(app.context.project.as_deref(), Some("Alpha"));
    }
}
