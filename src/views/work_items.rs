use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;

use crate::api::Client;
use crate::app::{Context, Effect};

#[derive(Debug, Default)]
pub struct State {}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {}

pub enum Response {}

/// What an `$EDITOR` session was for.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Comment { id: u32 },
}

pub fn execute(_client: &Client, request: Request) -> Response {
    match request {}
}

impl State {
    /// Called when the tab becomes visible or the project changed. Load data if empty.
    pub fn on_activate(&mut self, _context: &Context) -> Vec<Effect> {
        Vec::new()
    }

    /// `None` = not consumed, `App` applies global keys (q, ?, :, 1-3, Tab).
    pub fn on_key(&mut self, _key: KeyEvent, _context: &Context) -> Option<Vec<Effect>> {
        None
    }

    pub fn on_response(&mut self, response: Response, _context: &Context) -> Vec<Effect> {
        match response {}
    }

    pub fn on_edited(&mut self, _edit: Edit, _text: String, _context: &Context) -> Vec<Effect> {
        Vec::new()
    }

    /// `:<command> <argument>` that `App` does not know. `None` = unknown.
    pub fn on_command(
        &mut self,
        _command: &str,
        _argument: &str,
        _context: &Context,
    ) -> Option<Vec<Effect>> {
        None
    }

    /// Show the detail of one item (also used by the board's Enter).
    pub fn open(&mut self, id: u32, _context: &Context) -> Vec<Effect> {
        vec![Effect::Status(format!(
            "work item {id}: not implemented yet"
        ))]
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, _context: &Context) {
        frame.render_widget(Paragraph::new("Work items: not implemented yet"), area);
    }

    pub fn hint(&self) -> Option<String> {
        None
    }

    pub fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }
}
