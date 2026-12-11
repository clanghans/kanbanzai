use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListState, Paragraph, Tabs};

use crate::api;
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
    let titles = |title: fn(Tab) -> &'static str| -> Vec<String> {
        Tab::ALL
            .iter()
            .enumerate()
            .map(|(index, tab)| format!("{} {}", index + 1, title(*tab)))
            .collect()
    };
    // Brand, plus one space of padding on each side of a title and one divider.
    let width_of = |brand: &str, titles: &[String]| {
        brand.len() + titles.iter().map(|title| title.len() + 3).sum::<usize>()
    };
    let (badge, badge_color) = badge(app.online, app.cached_at.map(api::age), app.pending);
    let project = app.context.project.as_deref().unwrap_or("<no project>");
    // Narrow terminals drop the org, then shorten the tabs, then the brand.
    let mut brand = BRAND;
    let mut titles_shown = titles(Tab::title);
    let mut location = format!("  {} / {project} ", app.context.org);
    let available = usize::from(area.width).saturating_sub(badge.chars().count());
    let fits = |brand: &str, titles: &[String], location: &str| {
        width_of(brand, titles) + location.chars().count() <= available
    };
    if !fits(brand, &titles_shown, &location) {
        location = format!("  {project} ");
    }
    if !fits(brand, &titles_shown, &location) {
        titles_shown = titles(Tab::short_title);
    }
    if !fits(brand, &titles_shown, &location) {
        brand = " kz ";
    }
    let titles = titles_shown;
    let right = Line::from(vec![
        Span::styled(badge, Style::new().fg(badge_color)),
        Span::raw(location).dim(),
    ]);
    let [left, right_area] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(right.width() as u16),
    ])
    .areas(area);

    let selected = Tab::ALL.iter().position(|tab| *tab == app.tab);
    let tabs = Tabs::new(titles)
        .select(selected)
        .highlight_style(Style::new().fg(ACCENT).bold())
        .divider("│");
    let [brand_area, tabs_area] =
        Layout::horizontal([Constraint::Length(brand.len() as u16), Constraint::Fill(1)])
            .areas(left);
    let brand = Span::styled(brand, Style::new().bg(ACCENT).fg(Color::Black).bold());
    frame.render_widget(brand, brand_area);
    frame.render_widget(tabs, tabs_area);
    frame.render_widget(right.right_aligned(), right_area);
}

const BRAND: &str = " kanbanzai ";

/// Connection badge: live, offline (with the age of the cached data shown), or
/// cached data that is still being refreshed. `cache_age` is in seconds.
fn badge(online: bool, cache_age: Option<i64>, pending: usize) -> (String, Color) {
    match (online, cache_age) {
        (false, Some(age)) => (
            format!("○ offline · cached {} ago", short_age(age)),
            Color::Yellow,
        ),
        (false, None) => ("○ offline".into(), Color::Red),
        (true, Some(age)) if pending > 0 => {
            (format!("↻ cached {} ago", short_age(age)), Color::Cyan)
        }
        (true, _) => ("● live".into(), MUTED),
    }
}

/// `42s`, `14m`, `3h`, `2d`.
fn short_age(seconds: i64) -> String {
    match seconds {
        ..60 => format!("{}s", seconds.max(0)),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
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
        let mut spans = vec![Span::raw(format!(":{line}█"))];
        let (hints, selected) = app.command_hints();
        if !hints.is_empty() {
            spans.push(Span::styled("   Tab ", Style::new().fg(MUTED)));
        }
        for (index, hint) in hints.iter().enumerate() {
            // Show only the part being completed, e.g. the project name.
            let word = hint.split_once(' ').map_or(hint.as_str(), |(_, rest)| rest);
            let word = if word.is_empty() {
                hint.trim_end()
            } else {
                word
            };
            let style = match Some(index) == selected {
                true => SELECTED,
                false => Style::new().fg(MUTED),
            };
            spans.extend([Span::styled(word.to_string(), style), Span::raw("  ")]);
        }
        frame.render_widget(Line::from(spans), area);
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

/// Drops the org unit suffix: `Doe Jane (ACME-XY)` to `Doe Jane`.
pub fn short_name(name: &str) -> &str {
    name.split(" (").next().unwrap_or(name)
}

/// Cuts `text` to `width` characters, marking the cut with `…`.
pub fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let kept: String = text.chars().take(width.saturating_sub(1)).collect();
    format!("{kept}…")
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

/// Seconds since the epoch for an ADO timestamp like `2026-12-08T14:42:52.03Z`.
pub fn epoch_seconds(timestamp: &str) -> Option<i64> {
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

/// Compact age like `5m`, `3d`, empty for unparsable timestamps.
pub fn age(timestamp: &str, now: i64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_short_ages() {
        assert_eq!(short_age(-5), "0s");
        assert_eq!(short_age(42), "42s");
        assert_eq!(short_age(14 * 60 + 59), "14m");
        assert_eq!(short_age(3 * 3600), "3h");
        assert_eq!(short_age(2 * 86400 + 5), "2d");
    }

    #[test]
    fn badge_shows_connection_and_cache_age() {
        assert_eq!(badge(true, None, 0), ("● live".into(), MUTED));
        assert_eq!(badge(true, Some(120), 0).0, "● live");
        assert_eq!(badge(true, Some(120), 2).0, "↻ cached 2m ago");
        assert_eq!(badge(false, Some(840), 0).0, "○ offline · cached 14m ago");
        assert_eq!(badge(false, None, 3).0, "○ offline");
    }

    #[test]
    fn header_fits_100_columns_offline() {
        let (mut app, _) = App::new(
            vec!["bosch-denso-common".into()],
            Some("VRTE-Adaptive".into()),
            None,
            Default::default(),
            Default::default(),
        );
        app.online = false;
        app.cached_at = Some(crate::cache::now() - 840);
        let backend = ratatui::backend::TestBackend::new(100, 1);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw_header(frame, frame.area(), &app))
            .unwrap();
        let line: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(line.contains("3 Pull requests"), "{line}");
        assert!(
            line.contains("○ offline · cached 14m ago  VRTE-Adaptive"),
            "{line}"
        );
    }

    #[test]
    fn truncate_marks_cut_text() {
        assert_eq!(truncate("Langhans Chris", 20), "Langhans Chris");
        assert_eq!(truncate("Langhans Chris", 8), "Langhan…");
        assert_eq!(truncate("ab", 0), "…");
    }

    #[test]
    fn ages_from_ado_timestamps() {
        assert_eq!(epoch_seconds("1970-01-02T00:00:01.5Z"), Some(86401));
        assert_eq!(epoch_seconds("2000-03-01T00:00:00Z"), Some(951_868_800));
        let now = epoch_seconds("2026-12-11T14:42:52Z").unwrap();
        assert_eq!(age("2026-12-08T14:42:52.0398148Z", now), "3d");
        assert_eq!(age("2026-12-11T12:00:00Z", now), "2h");
        assert_eq!(age("2022-10-26T14:42:52Z", now), "4y");
        assert_eq!(age("garbage", now), "");
    }
}
