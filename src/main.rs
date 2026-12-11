mod api;
mod app;
mod cache;
mod mcp;
mod nav;
mod settings;
mod sync;
mod ui;
mod views;

use std::collections::VecDeque;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use api::Client;
use app::{App, Effect, Request, Response, Source};
use views::{board, pull_requests, work_items};

const FRAME: Duration = Duration::from_millis(80);

const USAGE: &str = "usage: kz [sync | mcp]
  kz        terminal UI
  kz sync   prefetch work items, boards and pull requests into the cache
  kz mcp    MCP server on stdio (claude mcp add kanbanzai -- kz mcp)";

fn main() -> Result<()> {
    let command = std::env::args().nth(1);
    if matches!(command.as_deref(), Some("-h" | "--help" | "help")) {
        println!("{USAGE}");
        return Ok(());
    }
    let client = Client::from_env()?;
    let orgs: Vec<String> = std::env::var("AZURE_DEVOPS_ORGS")
        .unwrap_or_default()
        .split([' ', ','])
        .filter(|org| !org.is_empty())
        .map(String::from)
        .collect();
    let env = |name| {
        std::env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };

    match command.as_deref() {
        None => {}
        Some("sync") => return sync::run(&client, &orgs, env("ADO_PROJECT"), env("ADO_TEAM")),
        Some("mcp") => return mcp::run(&client, &orgs, env("ADO_PROJECT")),
        Some(other) => bail!("unknown command {other:?}\n{USAGE}"),
    }

    let terminal = ratatui::init();
    let result = run(terminal, client, orgs, env("ADO_PROJECT"), env("ADO_TEAM"));
    ratatui::restore();
    result
}

fn run(
    mut terminal: DefaultTerminal,
    client: Client,
    orgs: Vec<String>,
    project: Option<String>,
    team: Option<String>,
) -> Result<()> {
    let (sender, receiver) = mpsc::channel::<(u64, Source, Response)>();
    let (mut app, effects) = App::new(orgs, project, team, settings::Teams::load());
    let mut queue = VecDeque::from(effects);

    loop {
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::Quit => return Ok(()),
                Effect::Fetch(request) => spawn(&client, &sender, app.generation, request),
                Effect::Edit { text, purpose } => {
                    let edited = edit_in_editor(&mut terminal, &text);
                    if let Err(error) = &edited {
                        app.status = format!("error: {error:#}");
                    }
                    queue.extend(app.on_edited(purpose, edited.ok().flatten()));
                }
                Effect::Open(url) => {
                    if let Err(error) = open_in_browser(&url) {
                        app.status = format!("error: {error:#}");
                    }
                }
                Effect::SaveTeams(teams) => {
                    if let Err(error) = teams.save() {
                        app.status = format!("error: team not remembered: {error:#}");
                    }
                }
                Effect::Yank(text) => {
                    copy_to_clipboard(&text)?;
                    app.status = format!("copied {text}");
                }
                // `App::route` consumes these before they reach the loop.
                Effect::Confirm { .. }
                | Effect::OpenWorkItem(_)
                | Effect::Status(_)
                | Effect::SetTeam(_) => {}
            }
        }
        for (generation, source, response) in receiver.try_iter() {
            queue.extend(app.on_response(generation, source, response));
        }
        app.set_online(client.online());
        if !queue.is_empty() {
            continue;
        }

        terminal.draw(|frame| ui::draw(frame, &app))?;
        app.tick = app.tick.wrapping_add(1);

        if event::poll(FRAME)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            queue.extend(app.on_key(key));
        }
    }
}

/// Stale-while-revalidate: answer from the cache first (only if every read of the
/// request is cached), then from ADO.
fn spawn(
    client: &Client,
    sender: &Sender<(u64, Source, Response)>,
    generation: u64,
    request: Request,
) {
    let client = client.clone();
    let sender = sender.clone();
    thread::spawn(move || {
        let probe = client.cache_only();
        let cached = execute(&probe, request.clone());
        // Sends fail only when the receiver is gone, i.e. the app is quitting.
        if probe.misses() == 0
            && let Some(fetched_at) = probe.oldest_hit()
        {
            let _ = sender.send((generation, Source::Cache { fetched_at }, cached));
        }
        let _ = sender.send((generation, Source::Live, execute(&client, request)));
    });
}

pub fn execute(client: &Client, request: Request) -> Response {
    match request {
        Request::Me { org } => Response::Me(client.me(&org)),
        Request::Projects { org } => Response::Projects(client.projects(&org)),
        Request::WorkItems(request) => Response::WorkItems(work_items::execute(client, request)),
        Request::Board(request) => Response::Board(board::execute(client, request)),
        Request::PullRequests(request) => {
            Response::PullRequests(pull_requests::execute(client, request))
        }
    }
}

/// Suspends the TUI and edits `text` in `$VISUAL`/`$EDITOR` (fallback `vi`).
/// Returns `None` if the result is empty or unchanged.
fn edit_in_editor(terminal: &mut DefaultTerminal, text: &str) -> Result<Option<String>> {
    let path = std::env::temp_dir().join(format!("kanbanzai-{}.md", std::process::id()));
    std::fs::write(&path, text)?;
    ratatui::restore();
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    // Through `sh` so `EDITOR="code --wait"` works.
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status();
    *terminal = ratatui::init();
    terminal.clear()?;
    let edited = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    if !status
        .with_context(|| format!("starting {editor}"))?
        .success()
    {
        bail!("{editor} exited with an error");
    }
    let edited = edited?.trim_end().to_string();
    Ok((!edited.is_empty() && edited != text.trim_end()).then_some(edited))
}

fn open_in_browser(url: &str) -> Result<()> {
    Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("xdg-open")?;
    Ok(())
}

/// OSC 52: the terminal (also through tmux/ssh) puts the text on the clipboard.
fn copy_to_clipboard(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout();
    write!(stdout, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    stdout.flush()?;
    Ok(())
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_rfc4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in cases {
            assert_eq!(super::base64(input.as_bytes()), expected);
        }
    }
}
