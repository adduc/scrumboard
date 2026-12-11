//! A tiny single/multi-line text editor for modal forms. The cursor column is
//! measured in chars (not bytes) so non-ASCII input is safe.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone)]
pub struct TextEditor {
    lines: Vec<String>,
    row: usize,
    col: usize,
    multiline: bool,
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Word characters for Ctrl+arrow motion; everything else (whitespace,
/// punctuation) separates words.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextEditor {
    /// Creates an editor holding `text`, with the cursor at the end.
    pub fn new(text: &str, multiline: bool) -> Self {
        let lines: Vec<String> = if multiline {
            text.split('\n').map(String::from).collect()
        } else {
            vec![text.replace('\n', " ")]
        };
        let row = lines.len() - 1;
        let col = char_len(&lines[row]);
        Self {
            lines,
            row,
            col,
            multiline,
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// (row, col) of the cursor, col in chars.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    fn line_len(&self) -> usize {
        char_len(&self.lines[self.row])
    }

    fn byte_idx(&self) -> usize {
        let line = &self.lines[self.row];
        line.char_indices()
            .nth(self.col)
            .map_or(line.len(), |(i, _)| i)
    }

    /// Ctrl+Left: moves to the start of the current or previous word, wrapping
    /// to the end of the previous line when already at column 0.
    fn word_left(&mut self) {
        if self.col == 0 {
            if self.row > 0 {
                self.row -= 1;
                self.col = self.line_len();
            }
            return;
        }
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut col = self.col;
        while col > 0 && !is_word_char(chars[col - 1]) {
            col -= 1;
        }
        while col > 0 && is_word_char(chars[col - 1]) {
            col -= 1;
        }
        self.col = col;
    }

    /// Ctrl+Right: moves to the end of the current or next word (the GTK/Qt
    /// convention), wrapping to the start of the next line at end of line.
    fn word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        if self.col >= chars.len() {
            if self.row + 1 < self.lines.len() {
                self.row += 1;
                self.col = 0;
            }
            return;
        }
        let mut col = self.col;
        while col < chars.len() && !is_word_char(chars[col]) {
            col += 1;
        }
        while col < chars.len() && is_word_char(chars[col]) {
            col += 1;
        }
        self.col = col;
    }

    /// Applies an editing key. Returns false if the key wasn't handled.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let modified = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Char(c) if !modified => {
                let b = self.byte_idx();
                self.lines[self.row].insert(b, c);
                self.col += 1;
            }
            KeyCode::Enter if self.multiline => {
                let b = self.byte_idx();
                let rest = self.lines[self.row].split_off(b);
                self.lines.insert(self.row + 1, rest);
                self.row += 1;
                self.col = 0;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    self.col -= 1;
                    let b = self.byte_idx();
                    self.lines[self.row].remove(b);
                } else if self.row > 0 {
                    let cur = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.line_len();
                    self.lines[self.row].push_str(&cur);
                }
            }
            KeyCode::Delete => {
                if self.col < self.line_len() {
                    let b = self.byte_idx();
                    self.lines[self.row].remove(b);
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                }
            }
            KeyCode::Left if key.modifiers.contains(KeyModifiers::CONTROL) => self.word_left(),
            KeyCode::Right if key.modifiers.contains(KeyModifiers::CONTROL) => self.word_right(),
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.line_len();
                }
            }
            KeyCode::Right => {
                if self.col < self.line_len() {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up if self.row > 0 => {
                self.row -= 1;
                self.col = self.col.min(self.line_len());
            }
            KeyCode::Down if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.col = self.col.min(self.line_len());
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.line_len(),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn type_str(ed: &mut TextEditor, s: &str) {
        for c in s.chars() {
            ed.handle_key(key(if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            }));
        }
    }

    #[test]
    fn multiline_editing() {
        let mut ed = TextEditor::new("", true);
        type_str(&mut ed, "héllo\nworld");
        assert_eq!(ed.text(), "héllo\nworld");
        ed.handle_key(key(KeyCode::Home));
        ed.handle_key(key(KeyCode::Backspace)); // join lines
        assert_eq!(ed.text(), "hélloworld");
        assert_eq!(ed.cursor(), (0, 5));
    }

    #[test]
    fn ctrl_arrows_move_by_word() {
        let ctrl = |code| KeyEvent::new(code, KeyModifiers::CONTROL);
        let mut ed = TextEditor::new("fix the  café-bug\nnext line", true);
        ed.handle_key(key(KeyCode::Up));
        ed.handle_key(key(KeyCode::End));
        assert_eq!(ed.cursor(), (0, 17));

        // Leftward: start of each word, punctuation and runs of spaces skipped.
        for want in [14, 9, 4, 0] {
            ed.handle_key(ctrl(KeyCode::Left));
            assert_eq!(ed.cursor(), (0, want));
        }
        // Rightward: end of each word.
        for want in [3, 7, 13, 17] {
            ed.handle_key(ctrl(KeyCode::Right));
            assert_eq!(ed.cursor(), (0, want));
        }
        // Wraps across lines in both directions.
        ed.handle_key(ctrl(KeyCode::Right));
        assert_eq!(ed.cursor(), (1, 0));
        ed.handle_key(ctrl(KeyCode::Left));
        assert_eq!(ed.cursor(), (0, 17));

        // Edits land at the word-motion cursor.
        ed.handle_key(ctrl(KeyCode::Left));
        type_str(&mut ed, "x");
        assert_eq!(ed.text(), "fix the  café-xbug\nnext line");
    }

    #[test]
    fn single_line_ignores_enter() {
        let mut ed = TextEditor::new("ab", false);
        assert!(!ed.handle_key(key(KeyCode::Enter)));
        ed.handle_key(key(KeyCode::Left));
        type_str(&mut ed, "X");
        assert_eq!(ed.text(), "aXb");
    }
}
