use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListState, Paragraph, Tabs};

use crate::app::{App, GLOBAL_HELP, Mode, Tab};

/// Shared palette for views. Keep the TUI on these so it reads as one app.
pub const ACCENT: Color = Color::Magenta;
pub const MUTED: Color = Color::DarkGray;
pub const SELECTED: Style = Style::new()
    .fg(ACCENT)
    .add_modifier(Modifier::BOLD.union(Modifier::REVERSED));
const SPINNER: [char; 8] = ['⣾', '⣽', '⣻', '⢿', '⡿', '⣟', '⣯', '⣷'];

pub fn draw(frame: &mut Frame, app: &App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    draw_header(frame, header, app);
    draw_body(frame, body, app);
    draw_footer(frame, footer, app);

    match &app.mode {
        Mode::Help => draw_help(frame, app),
        Mode::ProjectPicker { selected } => draw_project_picker(frame, app, *selected),
        Mode::Normal | Mode::Command(_) | Mode::Confirm { .. } => {}
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let location = format!(
        "{} / {} ",
        app.context.org,
        app.context.project.as_deref().unwrap_or("<no project>")
    );
    let [left, right] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(location.chars().count() as u16),
    ])
    .areas(area);

    let titles = Tab::ALL
        .iter()
        .enumerate()
        .map(|(index, tab)| format!("{} {}", index + 1, tab.title()));
    let selected = Tab::ALL.iter().position(|tab| *tab == app.tab);
    let tabs = Tabs::new(titles)
        .select(selected)
        .highlight_style(Style::new().fg(ACCENT).bold())
        .divider("│");
    let brand = Span::styled(
        " kanbanzai ",
        Style::new().bg(ACCENT).fg(Color::Black).bold(),
    );
    let [brand_area, tabs_area] =
        Layout::horizontal([Constraint::Length(11), Constraint::Fill(1)]).areas(left);
    frame.render_widget(brand, brand_area);
    frame.render_widget(tabs, tabs_area);
    frame.render_widget(Line::from(location).dim().right_aligned(), right);
}

fn draw_body(frame: &mut Frame, area: Rect, app: &App) {
    let context = &app.context;
    if context.project.is_none() {
        let hint = Paragraph::new("No project selected. Use :project to pick one.").dim();
        frame.render_widget(hint, area);
        return;
    }
    match app.tab {
        Tab::WorkItems => app.work_items.draw(frame, area, context),
        Tab::Board => app.board.draw(frame, area, context),
        Tab::PullRequests => app.pull_requests.draw(frame, area, context),
    }
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    if let Mode::Command(line) = &app.mode {
        frame.render_widget(Line::from(format!(":{line}█")), area);
        return;
    }
    if let Mode::Confirm { prompt, .. } = &app.mode {
        let line = Line::from(format!("{prompt} [y/N]"))
            .fg(Color::Yellow)
            .bold();
        frame.render_widget(line, area);
        return;
    }
    let mut spans = Vec::new();
    if app.pending > 0 {
        spans.push(Span::styled(
            format!("{} ", SPINNER[app.tick % SPINNER.len()]),
            Style::new().fg(ACCENT),
        ));
    }
    if let Some(me) = &app.context.me {
        spans.push(Span::styled(
            format!("{} ", me.name),
            Style::new().fg(Color::Cyan),
        ));
    }
    let status_style = if app.status.starts_with("error") {
        Style::new().fg(Color::Red)
    } else {
        Style::new()
    };
    spans.push(Span::styled(app.status.as_str(), status_style));
    if let Some(hint) = app.view_hint() {
        spans.push(Span::styled(
            format!("  {hint}"),
            Style::new().fg(Color::Yellow),
        ));
    }
    frame.render_widget(Line::from(spans), area);
    frame.render_widget(Line::from("? help ").dim().right_aligned(), area);
}

fn draw_help(frame: &mut Frame, app: &App) {
    let lines: Vec<Line> = app
        .view_help()
        .iter()
        .chain(GLOBAL_HELP)
        .map(|(keys, action)| {
            Line::from(vec![
                Span::styled(format!("{keys:>16}  "), Style::new().fg(ACCENT).bold()),
                Span::raw(*action),
            ])
        })
        .collect();
    let area = popup(frame.area(), 64, lines.len() as u16 + 2);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(popup_block(" keys (any key closes) ")),
        area,
    );
}

fn draw_project_picker(frame: &mut Frame, app: &App, selected: usize) {
    let area = popup(frame.area(), 50, 20);
    frame.render_widget(Clear, area);
    let block = popup_block(format!(" {} projects ", app.context.org));
    if app.projects.is_empty() {
        let text = if app.pending > 0 {
            "loading…"
        } else {
            "no projects"
        };
        frame.render_widget(Paragraph::new(text).dim().block(block), area);
        return;
    }
    let list = List::new(app.projects.iter().map(|project| project.name.as_str()))
        .block(block)
        .highlight_style(SELECTED)
        .highlight_symbol("▶ ");
    let mut state = ListState::default().with_selected(Some(selected));
    frame.render_stateful_widget(list, area, &mut state);
}

/// Frame for a view's main pane. Accent border when it has focus.
pub fn panel<'a>(title: impl Into<Line<'a>>, focused: bool) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { ACCENT } else { MUTED }))
        .title(title)
}

pub fn popup_block<'a>(title: impl Into<Line<'a>>) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(title)
}

/// Centered rect, clamped to `area`.
pub fn popup(area: Rect, width: u16, height: u16) -> Rect {
    let [area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(area);
    let [area] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    area
}
