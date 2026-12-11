use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::api::{Me, Project};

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

    fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap()
    }

    fn cycle(self, step: isize) -> Tab {
        let count = Self::ALL.len() as isize;
        Self::ALL[(self.index() as isize + step).rem_euclid(count) as usize]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Help,
    Command(String),
    ProjectPicker { selected: usize },
}

/// Work for the main loop. `App` stays free of I/O so key handling is unit-testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Quit,
    Fetch(Request),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Me { org: String },
    Projects { org: String },
}

pub enum Response {
    Me(anyhow::Result<Me>),
    Projects(anyhow::Result<Vec<Project>>),
}

pub struct App {
    pub tab: Tab,
    pub mode: Mode,
    pub orgs: Vec<String>,
    pub org: String,
    pub project: Option<String>,
    pub me: Option<Me>,
    pub projects: Vec<Project>,
    pub status: String,
    pub pending: usize,
    pub tick: usize,
}

impl App {
    /// Returns the app plus the requests to fire on startup.
    pub fn new(orgs: Vec<String>, project: Option<String>) -> (Self, Vec<Effect>) {
        let org = orgs.first().cloned().unwrap_or_default();
        let mut app = App {
            tab: Tab::WorkItems,
            mode: Mode::Normal,
            orgs,
            org,
            project,
            me: None,
            projects: Vec::new(),
            status: String::new(),
            pending: 0,
            tick: 0,
        };
        let effects = app.connect();
        (app, effects)
    }

    fn connect(&mut self) -> Vec<Effect> {
        if self.org.is_empty() {
            self.status = "no organization: set AZURE_DEVOPS_ORGS or use :org <name>".into();
            return Vec::new();
        }
        let mut effects = vec![self.fetch(Request::Me {
            org: self.org.clone(),
        })];
        if self.project.is_none() {
            self.mode = Mode::ProjectPicker { selected: 0 };
            effects.push(self.fetch(Request::Projects {
                org: self.org.clone(),
            }));
        }
        effects
    }

    fn fetch(&mut self, request: Request) -> Effect {
        self.pending += 1;
        Effect::Fetch(request)
    }

    pub fn on_response(&mut self, response: Response) {
        self.pending = self.pending.saturating_sub(1);
        match response {
            Response::Me(Ok(me)) => self.me = Some(me),
            Response::Projects(Ok(projects)) => self.projects = projects,
            Response::Me(Err(error)) | Response::Projects(Err(error)) => {
                self.status = format!("error: {error:#}");
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return vec![Effect::Quit];
        }
        match &mut self.mode {
            Mode::Normal => self.on_normal_key(key),
            Mode::Help => {
                self.mode = Mode::Normal;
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
                            self.project = Some(project.name.clone());
                            self.status = format!("project: {}", project.name);
                            self.mode = Mode::Normal;
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
                    _ => {}
                }
                Vec::new()
            }
        }
    }

    fn on_normal_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('q') => return vec![Effect::Quit],
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char(':') => self.mode = Mode::Command(String::new()),
            KeyCode::Char('1') => self.tab = Tab::WorkItems,
            KeyCode::Char('2') => self.tab = Tab::Board,
            KeyCode::Char('3') => self.tab = Tab::PullRequests,
            KeyCode::Tab => self.tab = self.tab.cycle(1),
            KeyCode::BackTab => self.tab = self.tab.cycle(-1),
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
                self.org = org.to_string();
                self.project = None;
                self.me = None;
                self.projects.clear();
                self.connect()
            }
            ("project", "") => {
                self.mode = Mode::ProjectPicker { selected: 0 };
                if self.projects.is_empty() {
                    vec![self.fetch(Request::Projects {
                        org: self.org.clone(),
                    })]
                } else {
                    Vec::new()
                }
            }
            ("project", project) => {
                self.project = Some(project.to_string());
                self.status = format!("project: {project}");
                Vec::new()
            }
            ("", _) => Vec::new(),
            (unknown, _) => {
                self.status = format!("unknown command: {unknown}");
                Vec::new()
            }
        }
    }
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

    #[test]
    fn startup_without_project_fetches_projects_and_opens_picker() {
        let (app, effects) = App::new(vec!["org-a".into()], None);
        assert_eq!(app.mode, Mode::ProjectPicker { selected: 0 });
        assert_eq!(app.pending, 2);
        assert!(effects.contains(&Effect::Fetch(Request::Projects {
            org: "org-a".into()
        })));
    }

    #[test]
    fn startup_with_project_only_fetches_identity() {
        let (app, effects) = App::new(vec!["org-a".into()], Some("P".into()));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(
            effects,
            vec![Effect::Fetch(Request::Me {
                org: "org-a".into()
            })]
        );
    }

    #[test]
    fn picker_selects_project_with_vim_keys() {
        let (mut app, _) = App::new(vec!["org-a".into()], None);
        app.on_response(Response::Projects(Ok(vec![
            project("Alpha"),
            project("Beta"),
            project("Gamma"),
        ])));
        press(&mut app, "jjjk\n");
        assert_eq!(app.project.as_deref(), Some("Beta"));
        assert_eq!(app.mode, Mode::Normal);
    }

    #[test]
    fn tabs_switch_by_number_and_cycle() {
        let (mut app, _) = App::new(vec!["org-a".into()], Some("P".into()));
        press(&mut app, "3");
        assert_eq!(app.tab, Tab::PullRequests);
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.tab, Tab::WorkItems);
        app.on_key(KeyEvent::from(KeyCode::BackTab));
        assert_eq!(app.tab, Tab::PullRequests);
    }

    #[test]
    fn org_command_reconnects() {
        let (mut app, _) = App::new(vec!["org-a".into()], Some("P".into()));
        let effects = press(&mut app, ":org org-b\n");
        assert_eq!(app.org, "org-b");
        assert_eq!(app.project, None);
        assert!(effects.contains(&Effect::Fetch(Request::Me {
            org: "org-b".into()
        })));
        assert_eq!(app.mode, Mode::ProjectPicker { selected: 0 });
    }

    #[test]
    fn quit_from_normal_and_command_mode() {
        let (mut app, _) = App::new(vec!["org-a".into()], Some("P".into()));
        assert_eq!(press(&mut app, "q"), vec![Effect::Quit]);
        assert_eq!(press(&mut app, ":q\n"), vec![Effect::Quit]);
    }

    #[test]
    fn errors_land_in_status_line() {
        let (mut app, _) = App::new(vec!["org-a".into()], Some("P".into()));
        app.on_response(Response::Me(Err(anyhow::anyhow!("boom"))));
        assert_eq!(app.status, "error: boom");
        assert_eq!(app.pending, 0);
    }
}
