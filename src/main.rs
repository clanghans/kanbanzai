mod api;
mod app;
mod ui;

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use api::Client;
use app::{App, Effect, Request, Response};

const FRAME: Duration = Duration::from_millis(80);

fn main() -> Result<()> {
    let client = Client::from_env()?;
    let orgs = std::env::var("AZURE_DEVOPS_ORGS")
        .unwrap_or_default()
        .split([' ', ','])
        .filter(|org| !org.is_empty())
        .map(String::from)
        .collect();
    let project = std::env::var("ADO_PROJECT").ok().filter(|p| !p.is_empty());

    let terminal = ratatui::init();
    let result = run(terminal, client, orgs, project);
    ratatui::restore();
    result
}

fn run(
    mut terminal: DefaultTerminal,
    client: Client,
    orgs: Vec<String>,
    project: Option<String>,
) -> Result<()> {
    let (sender, receiver): (Sender<Response>, Receiver<Response>) = mpsc::channel();
    let (mut app, mut effects) = App::new(orgs, project);

    loop {
        for effect in effects.drain(..) {
            match effect {
                Effect::Quit => return Ok(()),
                Effect::Fetch(request) => spawn_request(&client, &sender, request),
            }
        }
        for response in receiver.try_iter() {
            app.on_response(response);
        }

        terminal.draw(|frame| ui::draw(frame, &app))?;
        app.tick = app.tick.wrapping_add(1);

        if event::poll(FRAME)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            effects = app.on_key(key);
        }
    }
}

fn spawn_request(client: &Client, sender: &Sender<Response>, request: Request) {
    let client = client.clone();
    let sender = sender.clone();
    thread::spawn(move || {
        let response = match request {
            Request::Me { org } => Response::Me(client.me(&org)),
            Request::Projects { org } => Response::Projects(client.projects(&org)),
        };
        // The receiver only disappears when the app is quitting.
        let _ = sender.send(response);
    });
}
