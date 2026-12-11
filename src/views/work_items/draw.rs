use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, List, ListState, Paragraph, Row, Table, TableState};

use super::{Detail, Pick, Picker, State};
use crate::api::work_items::ACCEPTANCE_CRITERIA;
use crate::app::Context;
use crate::cache::now;
use crate::ui::{ACCENT, MUTED, SELECTED, age, panel, popup, popup_block};

/// Inline code in Markdown text.
const CODE: Color = Color::Yellow;

impl State {
    pub fn draw(&self, frame: &mut Frame, area: Rect, context: &Context) {
        match &self.detail {
            Some(detail) => self.draw_detail(frame, area, detail, context),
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
        // The title matters most: narrow terminals drop the type, then the assignee.
        let show_type = area.width >= 100;
        let show_assignee = area.width >= 75;
        let rows = visible.iter().map(|index| {
            let item = &self.items[*index];
            let mut cells = vec![Cell::from(item.id.to_string()).fg(ACCENT)];
            if show_type {
                cells.push(Cell::from(item.kind()));
            }
            cells.push(Cell::from(item.state()));
            if show_assignee {
                cells.push(Cell::from(short_name(item.assigned_to())).fg(MUTED));
            }
            cells.push(Cell::from(item.title()));
            Row::new(cells)
        });
        let mut widths = vec![Constraint::Length(7)];
        let mut header = vec!["ID"];
        if show_type {
            widths.push(Constraint::Length(12));
            header.push("Type");
        }
        widths.push(Constraint::Length(12));
        header.push("State");
        if show_assignee {
            widths.push(Constraint::Length(20));
            header.push("Assigned to");
        }
        widths.push(Constraint::Fill(1));
        header.push("Title");
        let table = Table::new(rows, widths)
            .header(Row::new(header).bold())
            .block(block)
            .row_highlight_style(SELECTED);
        let mut state = TableState::default().with_selected(Some(self.nav.selected));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn draw_detail(&self, frame: &mut Frame, area: Rect, detail: &Detail, context: &Context) {
        let kind = detail
            .loaded
            .as_ref()
            .map(|(loaded, _)| loaded.item.kind())
            .unwrap_or("work item");
        let block = panel(Line::from(format!(" {kind} #{} ", detail.id)).bold(), true)
            .title_bottom(
                Line::from(
                    " q back  s state  a assign  c comment  e edit  C agent  o open  ]/[ comments ",
                )
                .fg(MUTED),
            );
        let inner = block.inner(area);
        detail.viewport.set((inner.width, inner.height));
        let me = context.me.as_ref().map(|me| me.id.as_str());
        let rendered = detail_lines(detail, inner.width, me, now());
        let max_scroll = rendered.lines.len().saturating_sub(inner.height.into());
        let scroll = detail.scroll.min(max_scroll as u16);
        let paragraph = Paragraph::new(rendered.lines)
            .block(block)
            .scroll((scroll, 0));
        frame.render_widget(paragraph, area);
    }
}

/// Markdown fields are kept as written, HTML is rendered to Markdown-like text.
pub(super) fn render(text: &str, markdown: bool, width: usize) -> String {
    if markdown {
        return text.to_string();
    }
    html2text::from_read(text.as_bytes(), width.max(20)).unwrap_or_else(|_| text.to_string())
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

/// Detail text wrapped to the pane, plus the row where each comment starts.
#[derive(Default)]
pub(super) struct Rendered {
    pub lines: Vec<Line<'static>>,
    pub comments: Vec<usize>,
}

/// `me` marks own comments, `now` (epoch seconds) gives relative times.
pub(super) fn detail_lines(detail: &Detail, width: u16, me: Option<&str>, now: i64) -> Rendered {
    let width = usize::from(width).max(20);
    let mut out = Rendered::default();
    let Some((loaded, comments)) = &detail.loaded else {
        out.lines.push(Line::from("loading…").dim());
        return out;
    };
    let lines = &mut out.lines;
    let item = &loaded.item;
    let muted = Style::new().fg(MUTED);
    let dot = || Span::styled(" · ", muted);
    let title = Span::styled(item.title().to_string(), Style::new().fg(ACCENT).bold());
    lines.extend(wrap(vec![title], width, &[], 0));

    let mut facts = vec![Span::styled(item.state().to_string(), Style::new().bold())];
    let iteration = item.text("System.IterationPath");
    let sprint = iteration.rsplit('\\').next().unwrap_or(iteration);
    for value in [short_name(item.assigned_to()), sprint] {
        if !value.is_empty() {
            facts.extend([dot(), Span::raw(value.to_string())]);
        }
    }
    let changed = age(item.text("System.ChangedDate"), now);
    if !changed.is_empty() {
        facts.extend([dot(), Span::styled(format!("changed {changed} ago"), muted)]);
    }
    lines.extend(wrap(facts, width, &[], 0));

    let ids = |rel: &str| {
        let ids: Vec<String> = loaded
            .linked(rel)
            .iter()
            .map(|id| format!("#{id}"))
            .collect();
        ids.join(" ")
    };
    let mut links = vec![Span::styled(
        item.text("System.AreaPath").to_string(),
        muted,
    )];
    for (arrow, rel) in [
        ("↑ parent ", "System.LinkTypes.Hierarchy-Reverse"),
        ("↓ children ", "System.LinkTypes.Hierarchy-Forward"),
    ] {
        let ids = ids(rel);
        if !ids.is_empty() {
            links.extend([dot(), Span::styled(arrow, muted), Span::raw(ids)]);
        }
    }
    lines.extend(wrap(links, width, &[], 0));

    for (title, field) in [
        ("Description", "System.Description"),
        ("Acceptance criteria", ACCEPTANCE_CRITERIA),
    ] {
        let text = item.text(field);
        if !text.is_empty() {
            rule(lines, title, width);
            let text = render(text, loaded.is_markdown(field), width);
            push_markdown(lines, &text, width, &[]);
        }
    }

    let count = match comments.len() {
        0 => "0".to_string(),
        1 => "1 comment".to_string(),
        n => format!("{n} comments, newest first"),
    };
    rule(lines, &format!("Comments · {count}"), width);
    for comment in comments {
        out.comments.push(out.lines.len());
        let lines = &mut out.lines;
        let mine = me.is_some_and(|me| me == comment.created_by.id);
        let bar = Span::styled("▎ ", Style::new().fg(if mine { ACCENT } else { MUTED }));
        let name = short_name(&comment.created_by.display_name).to_string();
        let mut header = vec![bar.clone(), Span::styled(name, Style::new().bold())];
        if mine {
            header.push(Span::styled(" (you)", Style::new().fg(ACCENT)));
        }
        let when = match age(&comment.created_date, now) {
            ago if ago.is_empty() => short_date(&comment.created_date),
            ago => format!("{ago} ago"),
        };
        let used: usize = header.iter().map(Span::width).sum();
        let gap = width.saturating_sub(used + when.chars().count()).max(2);
        header.extend([Span::raw(" ".repeat(gap)), Span::styled(when, muted)]);
        lines.push(Line::from(header));
        let text = if comment.format.eq_ignore_ascii_case("markdown") {
            unescape(&comment.text)
        } else {
            render(&comment.text, false, width - 2)
        };
        push_markdown(lines, &text, width, std::slice::from_ref(&bar));
        lines.push(Line::default());
    }
    out
}

/// `── Title ──────` across the pane, with a blank line before it.
fn rule(lines: &mut Vec<Line<'static>>, title: &str, width: usize) {
    let fill = width.saturating_sub(title.chars().count() + 4);
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled("── ", Style::new().fg(MUTED)),
        Span::styled(title.to_string(), Style::new().fg(ACCENT).bold()),
        Span::styled(format!(" {}", "─".repeat(fill)), Style::new().fg(MUTED)),
    ]));
}

fn push_markdown(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    prefix: &[Span<'static>],
) {
    let text = text.trim();
    // Collapse runs of blank lines, HTML rendering produces many.
    let mut blank = false;
    let start = lines.len();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !blank {
                lines.push(Line::from(prefix.to_vec()));
            }
            blank = true;
            continue;
        }
        let heading = line.trim_start().starts_with('#');
        if heading && !blank && lines.len() > start {
            lines.push(Line::from(prefix.to_vec()));
        }
        blank = false;
        let (spans, indent) = style_line(line);
        lines.extend(wrap(spans, width, prefix, indent));
    }
}

/// Styles one Markdown line (heading, bullet, inline bold and code) and returns the
/// hanging indent for its wrapped rows.
fn style_line(line: &str) -> (Vec<Span<'static>>, usize) {
    let trimmed = line.trim_start();
    let leading = line.len() - trimmed.len();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
        let heading = trimmed[hashes..].trim().replace("**", "");
        return (
            vec![Span::styled(heading, Style::new().fg(ACCENT).bold())],
            0,
        );
    }
    for marker in ["* ", "- ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            let mut spans = vec![Span::raw(format!("{}• ", " ".repeat(leading)))];
            spans.extend(inline(rest));
            return (spans, leading + 2);
        }
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    let indent = match trimmed[digits..].starts_with(". ") && digits > 0 {
        true => leading + digits + 2,
        false => leading,
    };
    (inline(line), indent)
}

/// `**bold**` and `` `code` ``. Unpaired markers stay literal.
fn inline(text: &str) -> Vec<Span<'static>> {
    let bold_markers = text.matches("**").count().is_multiple_of(2);
    let code_markers = text.matches('`').count().is_multiple_of(2);
    let (mut bold, mut code) = (false, false);
    let mut spans = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, spans: &mut Vec<Span<'static>>, bold: bool, code: bool| {
        if current.is_empty() {
            return;
        }
        let style = match (code, bold) {
            (true, _) => Style::new().fg(CODE),
            (false, true) => Style::new().bold(),
            (false, false) => Style::new(),
        };
        spans.push(Span::styled(std::mem::take(current), style));
    };
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if code_markers && c == '`' {
            flush(&mut current, &mut spans, bold, code);
            code = !code;
            rest = &rest[1..];
        } else if bold_markers && !code && rest.starts_with("**") {
            flush(&mut current, &mut spans, bold, code);
            bold = !bold;
            rest = &rest[2..];
        } else {
            current.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    flush(&mut current, &mut spans, bold, code);
    spans
}

/// Word wraps styled spans to `width`. Every row starts with `prefix`, rows after the
/// first are indented by `indent`. Words longer than a row are split.
fn wrap(
    spans: Vec<Span<'static>>,
    width: usize,
    prefix: &[Span<'static>],
    indent: usize,
) -> Vec<Line<'static>> {
    let prefix_width: usize = prefix.iter().map(Span::width).sum();
    let available = width.saturating_sub(prefix_width).max(10);
    let indent = indent.min(available / 2);
    let mut rows = Vec::new();
    let mut row: Vec<Span<'static>> = prefix.to_vec();
    let mut used = 0;
    for span in spans {
        for piece in span.content.split_inclusive(' ') {
            let mut piece = piece.to_string();
            loop {
                let fits = available.saturating_sub(used);
                if piece.trim_end().chars().count() <= fits {
                    used += piece.chars().count();
                    row.push(Span::styled(piece, span.style));
                    break;
                }
                if used > indent {
                    rows.push(Line::from(std::mem::replace(&mut row, prefix.to_vec())));
                    row.push(Span::raw(" ".repeat(indent)));
                    used = indent;
                    piece = piece.trim_start().to_string();
                    if piece.is_empty() {
                        break;
                    }
                    continue;
                }
                // A word longer than a whole row.
                let head: String = piece.chars().take(fits).collect();
                piece = piece.chars().skip(fits).collect();
                row.push(Span::styled(head, span.style));
                used = available;
            }
        }
    }
    rows.push(Line::from(row));
    rows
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
