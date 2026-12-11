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

    pub fn draw(&self, frame: &mut Frame, area: Rect, _context: &Context) {
        frame.render_widget(Paragraph::new("Board: not implemented yet"), area);
    }

    pub fn hint(&self) -> Option<String> {
        None
    }

    pub fn help(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }
}
