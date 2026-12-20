//! Matching cards against a query, for the search window (`/`) and the
//! board filter (`f`).
//!
//! A query is a list of terms separated by spaces; a card must match all of
//! them. `"double quotes"` keep spaces inside a term, and a leading `-` turns
//! a term around (`-col:done`: not in Done).
//!
//! | Term | Matches cards |
//! |---|---|
//! | `word`, `"a phrase"` | with it in the title or description |
//! | `#tag` | with the tag `#tag` in the title or description (not `#tagged`) |
//! | `col:name` | in a column whose name contains `name` |
//! | `has:todo` / `has:tasks` / `has:desc` | with an unchecked task / any task / a description |
//! | `created:`, `updated:`, `moved:` + `<7d` / `>2w` / `<12h` | at most / more than that long ago |
//! | ... + `2026-12-01` / `2026-12` / `2026` | on that day / month / year (local time) |
//! | ... + `>2026-12-01`, `<`, `>=`, `<=` | after, before, ... that date |
//!
//! `moved:` is the last time the card moved to another column; cards that
//! never moved don't match it. Anything else with a colon (`a:b`) is a word.
//!
//! Words match, from best to worst:
//!
//! 1. in the title, at the start of a word (`log` in *Fix login bug*);
//! 2. anywhere in the title (`gin`);
//! 3. in the description, as typed (the line it's on is shown as a snippet);
//! 4. in the title, as letters in order with gaps (`flb` → *F*ix *l*ogin *b*ug).
//!
//! The search window ranks cards by their total score; equal scores keep
//! board order (left to right, top to bottom). The filter only asks whether a
//! card matches, and skips (4): a card shown because of scattered letters is
//! more surprising there than useful. Smart case: words with no capitals
//! ignore case. Tags, column names and keys always ignore case.

use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::app::ColumnView;
use crate::markdown;
use crate::model::Item;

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

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    /// A word or quoted phrase, folded for comparison.
    Text(Vec<char>),
    /// A tag, lowercase, without its `#`.
    Tag(String),
    /// Part of a column name, lowercase.
    Column(String),
    Has(Has),
    Time(Stamp, When),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Has {
    Todo,
    Tasks,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stamp {
    Created,
    Updated,
    Moved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum When {
    /// At most this many seconds ago.
    Within(i64),
    /// More than this many seconds ago.
    Before(i64),
    /// Compared with the local date, cut to the date's length (so `2026-12`
    /// compares months).
    Date(DateOp, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateOp {
    On,
    After,
    Before,
    OnOrAfter,
    OnOrBefore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cond {
    term: Term,
    negated: bool,
}

/// A parsed query.
pub struct Query {
    conds: Vec<Cond>,
    case_sensitive: bool,
    /// What couldn't be understood, one message per term, for the user.
    /// Those terms are left out, so the rest of the query still works.
    pub errors: Vec<String>,
}

/// The current time in Unix seconds, for `created:<7d` and the like.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Query {
    pub fn new(text: &str) -> Self {
        let mut raw = Vec::new();
        let mut errors = Vec::new();
        for token in tokenize(text) {
            match parse_cond(token) {
                Ok(Some(c)) => raw.push(c),
                Ok(None) => {}
                Err(e) => errors.push(e),
            }
        }
        // Smart case looks at the words only: `col:Done` shouldn't make them
        // case-sensitive.
        let case_sensitive = raw.iter().any(|(_, t)| match t {
            RawTerm::Text(s) => s.chars().any(char::is_uppercase),
            _ => false,
        });
        let conds = raw
            .into_iter()
            .map(|(negated, t)| Cond {
                negated,
                term: match t {
                    RawTerm::Text(s) => Term::Text(fold(&s, case_sensitive)),
                    RawTerm::Other(term) => term,
                },
            })
            .collect();
        Self {
            conds,
            case_sensitive,
            errors,
        }
    }

    /// No terms: everything matches.
    pub fn is_empty(&self) -> bool {
        self.conds.is_empty()
    }

    /// Whether `item`, in the column named `column`, matches, for the filter:
    /// words must appear as typed. `now` is the time in Unix seconds.
    pub fn matches(&self, item: &Item, column: &str, now: i64) -> bool {
        self.match_card(item, column, now, false).is_some()
    }

    /// (score, title marks, description snippet), or `None` if a term
    /// doesn't match. `fuzzy` allows title letters in order with gaps.
    fn match_card(
        &self,
        item: &Item,
        column: &str,
        now: i64,
        fuzzy: bool,
    ) -> Option<(u32, Vec<usize>, Option<String>)> {
        let cs = self.case_sensitive;
        let title = fold(&item.title, cs);
        let (mut score, mut marks, mut snippet) = (0, Vec::new(), None);
        for cond in &self.conds {
            let Term::Text(word) = &cond.term else {
                if term_holds(&cond.term, item, column, now) == cond.negated {
                    return None;
                }
                continue;
            };
            if cond.negated {
                let in_desc = || find(&fold(&item.description, cs), word).is_some();
                if find(&title, word).is_some() || in_desc() {
                    return None;
                }
                continue;
            }
            if let Some(at) = find(&title, word) {
                let word_start = at == 0 || !title[at - 1].is_alphanumeric();
                score += if word_start {
                    TITLE_WORD_START
                } else {
                    TITLE_SUBSTRING
                };
                marks.extend(at..at + word.len());
            } else if let Some(line) = item
                .description
                .lines()
                .find(|l| find(&fold(l, cs), word).is_some())
            {
                score += DESCRIPTION;
                // Only the search window shows snippets; don't render Markdown for the filter.
                if fuzzy {
                    snippet.get_or_insert_with(|| markdown::summary(line.trim()));
                }
            } else if fuzzy {
                // The last resort: no match here means the card doesn't match.
                marks.extend(subsequence(&title, word)?);
                score += TITLE_FUZZY;
            } else {
                return None;
            }
        }
        marks.sort_unstable();
        marks.dedup();
        Some((score, marks, snippet))
    }
}

/// Whether a term other than a word holds for a card.
fn term_holds(term: &Term, item: &Item, column: &str, now: i64) -> bool {
    match term {
        Term::Text(_) => unreachable!("words are matched by match_card"),
        Term::Tag(tag) => has_tag(&item.title, tag) || has_tag(&item.description, tag),
        Term::Column(name) => column.to_lowercase().contains(name.as_str()),
        Term::Has(Has::Desc) => !item.description.trim().is_empty(),
        Term::Has(has) => {
            let (open, done) = markdown::task_counts(&item.description);
            match has {
                Has::Todo => open > 0,
                _ => open + done > 0,
            }
        }
        Term::Time(stamp, when) => {
            let (unix, local) = match stamp {
                Stamp::Created => (item.created_at, item.created.as_str()),
                Stamp::Updated => (item.updated_at, item.updated.as_str()),
                Stamp::Moved => match (item.moved_at, &item.moved) {
                    (Some(at), Some(local)) => (at, local.as_str()),
                    _ => return false,
                },
            };
            match when {
                When::Within(secs) => now - unix <= *secs,
                When::Before(secs) => now - unix > *secs,
                When::Date(op, date) => {
                    let ours = local.get(..date.len()).unwrap_or(local);
                    match op {
                        DateOp::On => ours == date,
                        DateOp::After => ours > date.as_str(),
                        DateOp::Before => ours < date.as_str(),
                        DateOp::OnOrAfter => ours >= date.as_str(),
                        DateOp::OnOrBefore => ours <= date.as_str(),
                    }
                }
            }
        }
    }
}

/// Whether `text` has `#tag` as a whole tag: not inside a word before it
/// (`a#tag`), and not followed by more of a tag (`#tagged`, `#tag-2`).
fn has_tag(text: &str, tag: &str) -> bool {
    let text = text.to_lowercase();
    let is_tag_char = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let needle = format!("#{tag}");
    text.match_indices(&needle).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + needle.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(is_tag_char)
    })
}

/// One space-separated piece of a query, with its quotes removed.
#[derive(Debug, PartialEq, Eq)]
struct Token {
    text: String,
    /// Char index in `text` of where the first quoted part began, if any:
    /// a colon or `#` after it is just text.
    quote: Option<usize>,
}

/// Splits on spaces outside double quotes. An unclosed quote runs to the end.
fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let (mut quote, mut in_quotes, mut started) = (None, false, false);
    for c in text.chars() {
        match c {
            '"' => {
                quote.get_or_insert(cur.chars().count());
                in_quotes = !in_quotes;
                started = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if started {
                    tokens.push(Token {
                        text: std::mem::take(&mut cur),
                        quote: quote.take(),
                    });
                }
                started = false;
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        tokens.push(Token { text: cur, quote });
    }
    tokens
}

/// A term before words are folded (smart case needs all of them first).
enum RawTerm {
    Text(String),
    Other(Term),
}

/// (negated, term) for a token; `Ok(None)` for one that asks nothing (`""`).
fn parse_cond(token: Token) -> Result<Option<(bool, RawTerm)>, String> {
    let Token {
        mut text,
        mut quote,
    } = token;
    let mut negated = false;
    if text.starts_with('-') && text.len() > 1 && quote != Some(0) {
        negated = true;
        text.remove(0);
        quote = quote.map(|q| q - 1);
    }
    let unquoted = |end: usize| quote.is_none_or(|q| end <= q);
    if let Some(colon) = text.find(':')
        && unquoted(text[..colon].chars().count())
    {
        let (key, value) = (&text[..colon], &text[colon + 1..]);
        if let Some(term) = parse_key(&key.to_lowercase(), value) {
            return term.map(|t| Some((negated, RawTerm::Other(t))));
        }
    }
    if let Some(tag) = text.strip_prefix('#')
        && quote.is_none()
    {
        if tag.is_empty() {
            return Err("# needs a tag name, like #bug".into());
        }
        return Ok(Some((
            negated,
            RawTerm::Other(Term::Tag(tag.to_lowercase())),
        )));
    }
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some((negated, RawTerm::Text(text))))
}

/// The term for `key:value`; `None` if `key` isn't one we know, so the
/// whole thing is a word (a URL, say).
fn parse_key(key: &str, value: &str) -> Option<Result<Term, String>> {
    let stamp = match key {
        "col" | "column" => {
            return Some(if value.is_empty() {
                Err(format!(
                    "{key}: needs part of a column name, like {key}:done"
                ))
            } else {
                Ok(Term::Column(value.to_lowercase()))
            });
        }
        "has" => {
            return Some(match value.to_lowercase().as_str() {
                "todo" => Ok(Term::Has(Has::Todo)),
                "tasks" | "task" => Ok(Term::Has(Has::Tasks)),
                "desc" | "description" => Ok(Term::Has(Has::Desc)),
                _ => Err(format!("has:{value}? Try has:todo, has:tasks or has:desc")),
            });
        }
        "created" => Stamp::Created,
        "updated" => Stamp::Updated,
        "moved" => Stamp::Moved,
        _ => return None,
    };
    Some(
        parse_when(value)
            .map(|w| Term::Time(stamp, w))
            .ok_or_else(|| {
                format!(
                    "{key}:{value}? Try {key}:<7d (h, d or w), {key}:2026-12-01 or {key}:>2026-12"
                )
            }),
    )
}

/// `<7d`, `>12h`, `2026-12-01`, `>=2026-12`, ...
fn parse_when(value: &str) -> Option<When> {
    let (op, rest) = [
        (">=", DateOp::OnOrAfter),
        ("<=", DateOp::OnOrBefore),
        (">", DateOp::After),
        ("<", DateOp::Before),
    ]
    .into_iter()
    .find_map(|(p, op)| value.strip_prefix(p).map(|r| (op, r)))
    .unwrap_or((DateOp::On, value));

    if let Some(secs) = parse_age(rest) {
        // "Newer than 7 days ago" vs "older than": an age needs < or >.
        return match op {
            DateOp::Before | DateOp::OnOrBefore => Some(When::Within(secs)),
            DateOp::After | DateOp::OnOrAfter => Some(When::Before(secs)),
            DateOp::On => None,
        };
    }
    is_date(rest).then(|| When::Date(op, rest.to_string()))
}

/// Seconds in an age like `12h`, `7d` or `2w`.
fn parse_age(s: &str) -> Option<i64> {
    let unit = match s.chars().last()? {
        'h' => 3600,
        'd' => 86_400,
        'w' => 7 * 86_400,
        _ => return None,
    };
    let n: i64 = s[..s.len() - 1].parse().ok()?;
    n.checked_mul(unit)
}

/// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, all digits.
fn is_date(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [4, 2, 2];
    !parts.is_empty()
        && parts.len() <= 3
        && parts
            .iter()
            .zip(lens)
            .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Every card matching `query`, best first. An empty query lists every card,
/// in board order. Cards in collapsed columns are included, and so are cards
/// the board filter hides.
pub fn search(board: &[ColumnView], query: &str) -> Vec<Hit> {
    search_at(board, &Query::new(query), now())
}

/// `search`, at time `now` (Unix seconds).
fn search_at(board: &[ColumnView], query: &Query, now: i64) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (col, view) in board.iter().enumerate() {
        for (idx, item) in view.items.iter().enumerate() {
            if let Some((score, marks, snippet)) =
                query.match_card(item, &view.column.name, now, true)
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

    const DAY: i64 = 86_400;
    /// "Now" in these tests: 2026-12-20 12:00 UTC.
    const NOW: i64 = 1_797_768_000;

    fn item(id: i64, title: &str, description: &str) -> Item {
        Item {
            id,
            title: title.to_string(),
            description: description.to_string(),
            created: "2026-12-20 12:00:00".into(),
            updated: "2026-12-20 12:00:00".into(),
            created_at: NOW,
            updated_at: NOW,
            moved: None,
            moved_at: None,
        }
    }

    fn view(name: &str, items: Vec<Item>) -> ColumnView {
        ColumnView {
            column: Column {
                id: 0,
                name: name.into(),
                collapsed: false,
            },
            visible: (0..items.len()).collect(),
            items,
            scroll: 0,
        }
    }

    fn board(cols: &[&[(&str, &str)]]) -> Vec<ColumnView> {
        cols.iter()
            .enumerate()
            .map(|(c, items)| {
                let items = items
                    .iter()
                    .enumerate()
                    .map(|(i, (t, d))| item((c * 100 + i) as i64, t, d))
                    .collect();
                view(&format!("col {c}"), items)
            })
            .collect()
    }

    fn titles<'a>(board: &'a [ColumnView], hits: &[Hit]) -> Vec<&'a str> {
        hits.iter()
            .map(|h| board[h.col].items[h.idx].title.as_str())
            .collect()
    }

    /// Titles of the cards the filter `query` shows, at `NOW`.
    fn filtered<'a>(board: &'a [ColumnView], query: &str) -> Vec<&'a str> {
        let q = Query::new(query);
        assert_eq!(q.errors, Vec::<String>::new(), "{query:?}");
        board
            .iter()
            .flat_map(|c| c.items.iter().map(move |i| (c, i)))
            .filter(|(c, i)| q.matches(i, &c.column.name, NOW))
            .map(|(_, i)| i.title.as_str())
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
        // Keys and their values don't count.
        assert_eq!(
            filtered(&b, "bug col:COL"),
            ["Bug in parser", "debug output"]
        );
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
    fn filter_matching_skips_letters_with_gaps() {
        let b = board(&[&[("Fix login bug", "see the reports page")]]);
        for (query, matches) in [
            ("", true),
            ("login", true),
            ("LOGIN", false),
            ("reports fix", true),
            ("flb", false),
            ("login zzz", false),
        ] {
            assert_eq!(filtered(&b, query).len(), matches as usize, "{query:?}");
        }
        assert_eq!(search(&b, "flb").len(), 1, "the search window still does");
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

    #[test]
    fn tokenize_quotes_and_spaces() {
        let t = |s: &str| -> Vec<(String, Option<usize>)> {
            tokenize(s).into_iter().map(|t| (t.text, t.quote)).collect()
        };
        assert_eq!(t("  a   b "), [("a".into(), None), ("b".into(), None)]);
        assert_eq!(
            t(r#"col:"in progress" -"two words""#),
            [
                ("col:in progress".into(), Some(4)),
                ("-two words".into(), Some(1))
            ]
        );
        assert_eq!(
            t(r#""unclosed quote"#),
            [("unclosed quote".into(), Some(0))]
        );
        assert_eq!(t(r#""""#), [(String::new(), Some(0))]);
    }

    #[test]
    fn phrases_and_negation() {
        let b = board(&[&[
            ("login page copy", ""),
            ("page about login", ""),
            ("logout", ""),
        ]]);
        assert_eq!(filtered(&b, r#""login page""#), ["login page copy"]);
        assert_eq!(filtered(&b, "-login"), ["logout"]);
        assert_eq!(
            filtered(&b, r#"-"login page""#),
            ["page about login", "logout"]
        );
        // A quoted colon or # is just text; so is an unknown key.
        let b = board(&[&[("see col:x", ""), ("http://example.com #1", "")]]);
        assert_eq!(filtered(&b, r#""col:x""#), ["see col:x"]);
        assert_eq!(filtered(&b, "http://example"), ["http://example.com #1"]);
        assert_eq!(filtered(&b, "\"#1\""), ["http://example.com #1"]);
        assert_eq!(
            filtered(&b, r#""""#).len(),
            2,
            "an empty phrase asks nothing"
        );
        assert_eq!(filtered(&b, "-").len(), 0, "a lone - is a word");
    }

    #[test]
    fn tags_match_whole_tags() {
        let b = board(&[&[
            ("Crash on save #bug", ""),
            ("Tidy up", "labels: #BUG, #ui"),
            ("Release", "#bugfix #bug-2 and a#bug"),
        ]]);
        assert_eq!(filtered(&b, "#bug"), ["Crash on save #bug", "Tidy up"]);
        assert_eq!(filtered(&b, "#ui"), ["Tidy up"]);
        assert_eq!(filtered(&b, "-#bug"), ["Release"]);
        assert_eq!(filtered(&b, "#bug-2"), ["Release"]);
        assert_eq!(Query::new("#").errors.len(), 1);
    }

    #[test]
    fn column_and_has() {
        let mut b = vec![
            view("To Do", vec![item(1, "a", "- [ ] one\n- [x] two")]),
            view(
                "In Progress",
                vec![item(2, "b", "- [x] done"), item(3, "c", "")],
            ),
            view("Done", vec![item(4, "d", "```\n- [ ] in code\n```")]),
        ];
        assert_eq!(filtered(&b, "col:do"), ["a", "d"], "To Do and Done");
        assert_eq!(filtered(&b, r#"col:"in prog""#), ["b", "c"]);
        assert_eq!(filtered(&b, "-col:done"), ["a", "b", "c"]);
        assert_eq!(filtered(&b, "has:todo"), ["a"]);
        assert_eq!(filtered(&b, "has:tasks"), ["a", "b"]);
        assert_eq!(filtered(&b, "has:desc"), ["a", "b", "d"]);
        assert_eq!(filtered(&b, "-has:desc"), ["c"]);
        b[0].items[0].title = "A".into();
        assert_eq!(
            filtered(&b, "COLUMN:TO HAS:TODO"),
            ["A"],
            "keys ignore case"
        );
    }

    #[test]
    fn dates_and_ages() {
        let at = |id, title: &str, days_ago: i64, local: &str| Item {
            created_at: NOW - days_ago * DAY,
            created: local.into(),
            updated_at: NOW - days_ago * DAY,
            updated: local.into(),
            ..item(id, title, "")
        };
        let mut moved = at(3, "old", 400, "2025-11-15 09:00:00");
        (moved.moved_at, moved.moved) = (Some(NOW - 2 * DAY), Some("2026-12-18 10:00:00".into()));
        let b = vec![view(
            "c",
            vec![
                at(1, "today", 0, "2026-12-20 12:00:00"),
                at(2, "last week", 6, "2026-12-14 08:30:00"),
                moved,
            ],
        )];
        assert_eq!(filtered(&b, "created:<1d"), ["today"]);
        assert_eq!(filtered(&b, "created:<1w"), ["today", "last week"]);
        assert_eq!(filtered(&b, "updated:>1w"), ["old"]);
        assert_eq!(filtered(&b, "created:<=24h"), ["today"]);
        assert_eq!(filtered(&b, "created:2026-12-14"), ["last week"]);
        assert_eq!(filtered(&b, "created:2026-12"), ["today", "last week"]);
        assert_eq!(filtered(&b, "created:<2026"), ["old"]);
        assert_eq!(filtered(&b, "created:>=2026-12-14"), ["today", "last week"]);
        assert_eq!(filtered(&b, "created:>2026-12-14"), ["today"]);
        assert_eq!(filtered(&b, "moved:<3d"), ["old"]);
        assert_eq!(filtered(&b, "-moved:<3d"), ["today", "last week"]);
    }

    #[test]
    fn bad_values_are_errors_and_left_out() {
        let b = board(&[&[("a", ""), ("b", "")]]);
        for bad in [
            "created:7d",
            "updated:<7x",
            "moved:2026-1",
            "has:nope",
            "col:",
        ] {
            let q = Query::new(&format!("a {bad}"));
            assert_eq!(q.errors.len(), 1, "{bad}");
            let hits = search_at(&b, &q, NOW);
            assert_eq!(titles(&b, &hits), ["a"], "the rest still applies: {bad}");
        }
    }
}
