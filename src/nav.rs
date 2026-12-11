use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

const HALF_PAGE: usize = 10;

/// Cursor + `/` filter for a vertical list. `selected` indexes the *filtered* rows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ListNav {
    pub selected: usize,
    pub filter: String,
    pub filtering: bool,
}

impl ListNav {
    /// Handles j/k/g/G/Ctrl-d/Ctrl-u/arrows and `/` filter input.
    /// `len` is the number of rows after filtering. Returns true if the key was consumed.
    pub fn on_key(&mut self, key: KeyEvent, len: usize) -> bool {
        if self.filtering {
            match key.code {
                KeyCode::Enter => self.filtering = false,
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                KeyCode::Backspace => {
                    if self.filter.pop().is_none() {
                        self.filtering = false;
                    }
                }
                KeyCode::Char(c) => self.filter.push(c),
                _ => {}
            }
            self.selected = 0;
            return true;
        }
        let last = len.saturating_sub(1);
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('d') if control => self.selected = (self.selected + HALF_PAGE).min(last),
            KeyCode::Char('u') if control => {
                self.selected = self.selected.saturating_sub(HALF_PAGE)
            }
            KeyCode::Char('j') | KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => self.selected = 0,
            KeyCode::Char('G') | KeyCode::End => self.selected = last,
            KeyCode::Char('/') => {
                self.filtering = true;
                self.filter.clear();
                self.selected = 0;
            }
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.selected = 0;
            }
            _ => return false,
        }
        true
    }

    /// Case-insensitive substring match against the current filter.
    pub fn matches(&self, text: &str) -> bool {
        self.filter.is_empty() || text.to_lowercase().contains(&self.filter.to_lowercase())
    }

    /// Indices of `rows` whose text matches the filter.
    pub fn visible<T>(&self, rows: &[T], text: impl Fn(&T) -> String) -> Vec<usize> {
        rows.iter()
            .enumerate()
            .filter(|(_, row)| self.matches(&text(row)))
            .map(|(index, _)| index)
            .collect()
    }

    /// Keeps the cursor inside the list after it shrank (refresh, filter).
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
    }

    /// Status-line hint while filtering or with an active filter.
    pub fn hint(&self) -> Option<String> {
        if self.filtering {
            Some(format!("/{}█", self.filter))
        } else if !self.filter.is_empty() {
            Some(format!("filter: {} (Esc clears)", self.filter))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    fn type_str(nav: &mut ListNav, text: &str, len: usize) {
        for c in text.chars() {
            nav.on_key(key(KeyCode::Char(c)), len);
        }
    }

    #[test]
    fn moves_within_bounds() {
        let mut nav = ListNav::default();
        type_str(&mut nav, "jjjjj", 3);
        assert_eq!(nav.selected, 2);
        type_str(&mut nav, "kkkkk", 3);
        assert_eq!(nav.selected, 0);
        type_str(&mut nav, "G", 3);
        assert_eq!(nav.selected, 2);
        type_str(&mut nav, "g", 3);
        assert_eq!(nav.selected, 0);
    }

    #[test]
    fn half_page_jumps() {
        let mut nav = ListNav::default();
        nav.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL), 50);
        assert_eq!(nav.selected, 10);
        nav.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), 50);
        assert_eq!(nav.selected, 0);
    }

    #[test]
    fn filter_typing_captures_all_keys() {
        let mut nav = ListNav::default();
        type_str(&mut nav, "/qjk", 10);
        assert!(nav.filtering);
        assert_eq!(nav.filter, "qjk");
        assert!(nav.on_key(key(KeyCode::Enter), 10));
        assert!(!nav.filtering);
        assert!(nav.matches("xxQJKxx"));
        assert!(!nav.matches("nope"));
    }

    #[test]
    fn esc_clears_filter_then_is_not_consumed() {
        let mut nav = ListNav::default();
        type_str(&mut nav, "/ab", 10);
        nav.on_key(key(KeyCode::Enter), 10);
        assert!(nav.on_key(key(KeyCode::Esc), 10));
        assert!(nav.filter.is_empty());
        assert!(!nav.on_key(key(KeyCode::Esc), 10));
    }

    #[test]
    fn visible_filters_rows() {
        let mut nav = ListNav::default();
        type_str(&mut nav, "/be", 3);
        let rows = ["alpha", "beta", "Bean"];
        assert_eq!(nav.visible(&rows, |row| row.to_string()), vec![1, 2]);
    }

    #[test]
    fn unhandled_keys_fall_through() {
        let mut nav = ListNav::default();
        assert!(!nav.on_key(key(KeyCode::Char('q')), 3));
        assert!(!nav.on_key(key(KeyCode::Enter), 3));
    }
}
