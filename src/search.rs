//! Matching for the search window (`/`): which cards match a query, best first.
//!
//! The query is split on whitespace and every word must match the card, in
//! any order. A word matches, from best to worst:
//!
//! 1. in the title, at the start of a word (`log` in *Fix login bug*);
//! 2. anywhere in the title (`gin`);
//! 3. in the description, as typed (the line it's on is shown as a snippet);
//! 4. in the title, as letters in order with gaps (`flb` → *F*ix *l*ogin *b*ug).
//!
//! Cards are ranked by their total score; equal scores keep board order (left
//! to right, top to bottom). Smart case: a query with no capitals ignores case.

use std::cmp::Reverse;

use crate::app::ColumnView;
use crate::markdown;

const TITLE_WORD_START: u32 = 30;
const TITLE_SUBSTRING: u32 = 20;
const DESCRIPTION: u32 = 5;
const TITLE_FUZZY: u32 = 4;

/// One matching card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Where the card is: column index, then index within the column.
    pub col: usize,
    pub idx: usize,
    /// Indices of the title's chars that matched, ascending, for highlighting.
    pub marks: Vec<usize>,
    /// For a card that matched in its description: the first such line, as
    /// plain text (Markdown markers stripped).
    pub snippet: Option<String>,
}

/// Every card matching `query`, best first. An empty query lists every card,
/// in board order. Cards in collapsed columns are included.
pub fn search(board: &[ColumnView], query: &str) -> Vec<Hit> {
    let case_sensitive = query.chars().any(char::is_uppercase);
    let words: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|w| fold(w, case_sensitive))
        .collect();
    let mut hits = Vec::new();
    for (col, view) in board.iter().enumerate() {
        for (idx, item) in view.items.iter().enumerate() {
            if let Some((score, marks, snippet)) =
                match_card(&words, &item.title, &item.description, case_sensitive)
            {
                let hit = Hit {
                    col,
                    idx,
                    marks,
                    snippet,
                };
                hits.push((score, hit));
            }
        }
    }
    // A stable sort, so equal scores stay in board order.
    hits.sort_by_key(|&(score, _)| Reverse(score));
    hits.into_iter().map(|(_, h)| h).collect()
}

/// (score, title marks, description snippet), or `None` if a word doesn't match.
fn match_card(
    words: &[Vec<char>],
    title: &str,
    description: &str,
    case_sensitive: bool,
) -> Option<(u32, Vec<usize>, Option<String>)> {
    let title = fold(title, case_sensitive);
    let (mut score, mut marks, mut snippet) = (0, Vec::new(), None);
    for word in words {
        if let Some(at) = find(&title, word) {
            let word_start = at == 0 || !title[at - 1].is_alphanumeric();
            score += if word_start {
                TITLE_WORD_START
            } else {
                TITLE_SUBSTRING
            };
            marks.extend(at..at + word.len());
        } else if let Some(line) = description
            .lines()
            .find(|l| find(&fold(l, case_sensitive), word).is_some())
        {
            score += DESCRIPTION;
            snippet.get_or_insert_with(|| markdown::summary(line.trim()));
        } else {
            // The last resort: no match here means the card doesn't match.
            marks.extend(subsequence(&title, word)?);
            score += TITLE_FUZZY;
        }
    }
    marks.sort_unstable();
    marks.dedup();
    Some((score, marks, snippet))
}

/// `s` as chars, lowercased unless the search is case-sensitive. Each char
/// folds to exactly one char, so indices still point into the original text.
fn fold(s: &str, case_sensitive: bool) -> Vec<char> {
    s.chars()
        .map(|c| {
            if case_sensitive {
                c
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        })
        .collect()
}

/// Index of the first occurrence of `needle` in `hay`.
fn find(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Indices in `hay` of `needle`'s chars, in order, taking the first possible
/// each time; `None` if they don't all appear in order.
fn subsequence(hay: &[char], needle: &[char]) -> Option<Vec<usize>> {
    let mut at = Vec::with_capacity(needle.len());
    let mut from = 0;
    for &c in needle {
        let i = from + hay[from..].iter().position(|&h| h == c)?;
        at.push(i);
        from = i + 1;
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Column, Item};

    fn board(cols: &[&[(&str, &str)]]) -> Vec<ColumnView> {
        cols.iter()
            .enumerate()
            .map(|(c, items)| ColumnView {
                column: Column {
                    id: c as i64,
                    name: format!("col {c}"),
                    collapsed: false,
                },
                items: items
                    .iter()
                    .enumerate()
                    .map(|(i, (title, description))| Item {
                        id: (c * 100 + i) as i64,
                        title: title.to_string(),
                        description: description.to_string(),
                        created: String::new(),
                        updated: String::new(),
                    })
                    .collect(),
                scroll: 0,
            })
            .collect()
    }

    fn titles<'a>(board: &'a [ColumnView], hits: &[Hit]) -> Vec<&'a str> {
        hits.iter()
            .map(|h| board[h.col].items[h.idx].title.as_str())
            .collect()
    }

    #[test]
    fn empty_query_lists_every_card_in_board_order() {
        let b = board(&[&[("a", ""), ("b", "")], &[], &[("c", "")]]);
        assert_eq!(titles(&b, &search(&b, "")), ["a", "b", "c"]);
        assert_eq!(titles(&b, &search(&b, "   ")), ["a", "b", "c"]);
    }

    #[test]
    fn ranks_word_start_then_substring_then_description_then_fuzzy() {
        let b = board(&[
            &[("plugin work", ""), ("Fix lxoxgxin", "")],
            &[("misc", "see the login page"), ("Fix login bug", "")],
        ]);
        let hits = search(&b, "login");
        assert_eq!(
            titles(&b, &hits),
            ["Fix login bug", "misc", "Fix lxoxgxin"],
            "plugin work has no 'login' at all"
        );
        assert_eq!(hits[0].marks, [4, 5, 6, 7, 8]);
        assert_eq!(hits[1].snippet.as_deref(), Some("see the login page"));
        assert_eq!(hits[2].marks, [4, 6, 8, 10, 11]);

        let b = board(&[&[("ugly login", ""), ("plugin", "")]]);
        assert_eq!(titles(&b, &search(&b, "gin")), ["ugly login", "plugin"]);
        let b = board(&[&[("plugin", ""), ("ginger", "")]]);
        assert_eq!(titles(&b, &search(&b, "gin")), ["ginger", "plugin"]);
    }

    #[test]
    fn every_word_must_match_in_any_order() {
        let b = board(&[&[("export CSV", "reports page"), ("export PDF", "")]]);
        assert_eq!(titles(&b, &search(&b, "reports export")), ["export CSV"]);
        assert!(search(&b, "export zzz").is_empty());
    }

    #[test]
    fn smart_case() {
        let b = board(&[&[("Bug in parser", ""), ("debug output", "")]]);
        assert_eq!(
            titles(&b, &search(&b, "bug")),
            ["Bug in parser", "debug output"]
        );
        assert_eq!(titles(&b, &search(&b, "Bug")), ["Bug in parser"]);
    }

    #[test]
    fn snippet_strips_markdown() {
        let b = board(&[&[("t", "intro\n## Repro steps\n- [ ] ship it")]]);
        let hits = search(&b, "repro");
        assert_eq!(hits[0].snippet.as_deref(), Some("Repro steps"));
        let hits = search(&b, "ship");
        assert_eq!(hits[0].snippet.as_deref(), Some("☐ ship it"));
    }

    #[test]
    fn marks_index_chars_not_bytes() {
        let b = board(&[&[("Café menu", "")]]);
        assert_eq!(search(&b, "menu")[0].marks, [5, 6, 7, 8]);
        assert_eq!(
            search(&b, "CAFÉ").len(),
            0,
            "smart case: capitals are exact"
        );
        assert_eq!(search(&b, "café")[0].marks, [0, 1, 2, 3]);
    }
}
