use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, List, ListState, Paragraph, Row, Table, TableState, Wrap};

use super::{Detail, Pick, Picker, State};
use crate::api::work_items::ACCEPTANCE_CRITERIA;
use crate::app::Context;
use crate::ui::{ACCENT, MUTED, SELECTED, panel, popup, popup_block};

/// Wrap width for HTML fields. The paragraph re-wraps to the pane width.
const TEXT_WIDTH: usize = 100;

impl State {
    pub fn draw(&self, frame: &mut Frame, area: Rect, _context: &Context) {
        match &self.detail {
            Some(detail) => self.draw_detail(frame, area, detail),
            None => self.draw_list(frame, area),
        }
        if let Some(picker) = &self.picker {
            draw_picker(frame, area, picker);
        }
    }

    fn draw_list(&self, frame: &mut Frame, area: Rect) {
        let visible = self.visible();
        let block = panel(
            Line::from(format!(" {} ({}) ", self.query_title(), visible.len())).bold(),
            false,
        )
        .title_bottom(Line::from(" p preset  :wiql  Enter detail  n new ").fg(MUTED));
        if visible.is_empty() {
            let text = if self.loading {
                "loading…"
            } else {
                "no work items"
            };
            frame.render_widget(Paragraph::new(text).dim().block(block), area);
            return;
        }
        let rows = visible.iter().map(|index| {
            let item = &self.items[*index];
            Row::new([
                Cell::from(item.id.to_string()).fg(ACCENT),
                Cell::from(item.kind()),
                Cell::from(item.state()),
                Cell::from(short_name(item.assigned_to())).fg(MUTED),
                Cell::from(item.title()),
            ])
        });
        let widths = [
            Constraint::Length(7),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(20),
            Constraint::Fill(1),
        ];
        let table = Table::new(rows, widths)
            .header(Row::new(["ID", "Type", "State", "Assigned to", "Title"]).bold())
            .block(block)
            .row_highlight_style(SELECTED);
        let mut state = TableState::default().with_selected(Some(self.nav.selected));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn draw_detail(&self, frame: &mut Frame, area: Rect, detail: &Detail) {
        let kind = detail
            .loaded
            .as_ref()
            .map(|(loaded, _)| loaded.item.kind())
            .unwrap_or("work item");
        let block = panel(Line::from(format!(" {kind} #{} ", detail.id)).bold(), true)
            .title_bottom(
                Line::from(" q back  s state  a assign  c comment  e edit  C agent  o open ")
                    .fg(MUTED),
            );
        let paragraph = Paragraph::new(detail_lines(detail))
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((detail.scroll, 0));
        frame.render_widget(paragraph, area);
    }
}

/// Markdown fields are shown as written, HTML is rendered to text.
pub(super) fn render(text: &str, markdown: bool) -> String {
    if markdown {
        return text.to_string();
    }
    html2text::from_read(text.as_bytes(), TEXT_WIDTH).unwrap_or_else(|_| text.to_string())
}

/// ADO stores Markdown comments with HTML entities escaped.
pub(super) fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

pub(super) use crate::ui::short_name;

/// `2026-07-14T08:24:27.057Z` to `2026-07-14 08:24`.
pub(super) fn short_date(date: &str) -> String {
    date.chars()
        .take(16)
        .map(|c| if c == 'T' { ' ' } else { c })
        .collect()
}

pub(super) fn detail_lines(detail: &Detail) -> Vec<Line<'static>> {
    let Some((loaded, comments)) = &detail.loaded else {
        return vec![Line::from("loading…").dim()];
    };
    let item = &loaded.item;
    let mut lines = vec![Line::from(item.title().to_string()).fg(ACCENT).bold()];
    let ids = |rel: &str| {
        loaded
            .linked(rel)
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let fields = [
        ("State", item.state().to_string()),
        ("Assigned to", item.assigned_to().to_string()),
        ("Area", item.text("System.AreaPath").to_string()),
        ("Iteration", item.text("System.IterationPath").to_string()),
        ("Changed", short_date(item.text("System.ChangedDate"))),
        ("Parent", ids("System.LinkTypes.Hierarchy-Reverse")),
        ("Children", ids("System.LinkTypes.Hierarchy-Forward")),
    ];
    lines.push(Line::default());
    for (name, value) in fields {
        if !value.is_empty() {
            lines.push(Line::from(vec![
                Span::styled(format!("{name:>12}  "), Style::new().fg(MUTED)),
                Span::raw(value),
            ]));
        }
    }
    for (title, field) in [
        ("Description", "System.Description"),
        ("Acceptance criteria", ACCEPTANCE_CRITERIA),
    ] {
        let text = item.text(field);
        if !text.is_empty() {
            section(&mut lines, title.to_string());
            push_text(&mut lines, &render(text, loaded.is_markdown(field)));
        }
    }
    section(&mut lines, format!("Comments ({})", comments.len()));
    for comment in comments {
        lines.push(Line::from(vec![
            Span::styled(comment.created_by.display_name.clone(), Style::new().bold()),
            Span::styled(
                format!("  {}", short_date(&comment.created_date)),
                Style::new().fg(MUTED),
            ),
        ]));
        let text = if comment.format.eq_ignore_ascii_case("markdown") {
            unescape(&comment.text)
        } else {
            render(&comment.text, false)
        };
        push_text(&mut lines, &text);
        lines.push(Line::default());
    }
    lines
}

fn section(lines: &mut Vec<Line<'static>>, title: String) {
    lines.push(Line::default());
    lines.push(Line::from(title).fg(ACCENT).bold().underlined());
}

fn push_text(lines: &mut Vec<Line<'static>>, text: &str) {
    lines.extend(
        text.trim_end()
            .lines()
            .map(|line| Line::from(line.to_string())),
    );
}

fn draw_picker(frame: &mut Frame, area: Rect, picker: &Picker) {
    let title = match picker.purpose {
        Pick::State { id } => format!(" state of #{id} "),
        Pick::NewItemType => " new work item ".to_string(),
        Pick::Repo { id } => format!(" worktree for #{id} "),
    };
    let widest = picker
        .options
        .iter()
        .map(|option| option.chars().count())
        .max();
    let width = (widest.unwrap_or(0) as u16 + 6).clamp(36, area.width);
    let height = (picker.options.len() as u16 + 2).min(area.height);
    let popup_area = popup(area, width, height);
    frame.render_widget(Clear, popup_area);
    let list = List::new(picker.options.iter().map(String::as_str))
        .block(popup_block(title))
        .highlight_style(SELECTED)
        .highlight_symbol("▶ ");
    let mut state = ListState::default().with_selected(Some(picker.selected));
    frame.render_stateful_widget(list, popup_area, &mut state);
}
