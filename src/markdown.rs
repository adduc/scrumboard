//! Markdown in card descriptions, shown three ways:
//!
//! - [`highlight`] for the editor: every source character is kept and only
//!   coloured, so the editor's one-char-per-cell cursor math still holds.
//! - [`render`] for the details view: markers are hidden, lists get bullets,
//!   code gets a gutter, links show their URL.
//! - [`summary`] for the card face: the first rendered line as plain text.
//!
//! Descriptions are stored as typed; this is display only. A soft line break
//! is shown as a line break (as in GitHub/GitLab comments), so plain-text
//! descriptions look the same as before.

use std::mem;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::prelude::*;

use crate::ui::MUTED_FG;

const HEADING: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const CODE: Style = Style::new().fg(Color::Green);
const LINK: Style = Style::new()
    .fg(Color::Blue)
    .add_modifier(Modifier::UNDERLINED);
const BULLET: Style = Style::new().fg(Color::Yellow);
/// Syntax the reader doesn't need: `**`, `#`, `` ` ``, a link's `](url)`, … Muted
/// like other secondary text (not `DarkGray`, which is unreadable in many themes).
const MARKER: Style = Style::new().fg(MUTED_FG);

fn options() -> Options {
    Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// The style a tag adds to the text inside it.
fn tag_style(tag: &Tag) -> Style {
    match tag {
        Tag::Heading { .. } => HEADING,
        Tag::Emphasis | Tag::BlockQuote(_) => Style::new().italic(),
        Tag::Strong => Style::new().bold(),
        Tag::Strikethrough => Style::new().crossed_out(),
        Tag::Link { .. } | Tag::Image { .. } => LINK,
        Tag::CodeBlock(_) => CODE,
        _ => Style::new(),
    }
}

/// Highlights `text` for the editor: one `Line` per `\n`-separated source line,
/// holding exactly that line's characters.
pub fn highlight(text: &str) -> Vec<Line<'static>> {
    let n = text.len();
    let mut style = vec![Style::new(); n];
    // Bytes of reader-visible text (not markup), and bytes with a fixed style.
    let mut content = vec![false; n];
    let mut fixed: Vec<Option<Style>> = vec![None; n];

    for (event, range) in Parser::new_ext(text, options()).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                let s = tag_style(&tag);
                style[range.clone()]
                    .iter_mut()
                    .for_each(|x| *x = x.patch(s));
                if let Tag::Item = tag {
                    // The bullet: "-", "*", "1." … up to the first space.
                    let len = text[range.clone()]
                        .find(char::is_whitespace)
                        .unwrap_or(range.len());
                    fixed[range.start..range.start + len].fill(Some(BULLET));
                }
            }
            Event::Text(_) | Event::Html(_) | Event::InlineHtml(_) => {
                content[range].fill(true);
            }
            Event::Code(_) => {
                // The range includes the backtick fences; only the inside is code.
                let src = &text[range.clone()];
                let open = src.len() - src.trim_start_matches('`').len();
                let close = src.len() - src.trim_end_matches('`').len();
                let inner = range.start + open..range.end - close;
                if inner.start < inner.end {
                    content[inner.clone()].fill(true);
                    style[inner].iter_mut().for_each(|x| *x = x.patch(CODE));
                }
            }
            Event::TaskListMarker(_) => fixed[range].fill(Some(BULLET)),
            _ => {}
        }
    }

    let byte_style = |i: usize| {
        fixed[i].unwrap_or(if content[i] || text.as_bytes()[i].is_ascii_whitespace() {
            style[i]
        } else {
            MARKER
        })
    };
    let mut lines = Vec::new();
    let mut start = 0;
    for src in text.split('\n') {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut run = String::new();
        let mut run_style = Style::new();
        for (i, c) in src.char_indices() {
            let s = byte_style(start + i);
            if s != run_style && !run.is_empty() {
                spans.push(Span::styled(mem::take(&mut run), run_style));
            }
            run_style = s;
            run.push(c);
        }
        if !run.is_empty() {
            spans.push(Span::styled(run, run_style));
        }
        lines.push(Line::from(spans));
        start += src.len() + 1;
    }
    lines
}

/// Renders `text` for reading, `width` cells wide (used for rules).
pub fn render(text: &str, width: u16) -> Vec<Line<'static>> {
    let mut r = Renderer {
        width: width as usize,
        ..Renderer::default()
    };
    for event in Parser::new_ext(text, options()) {
        r.event(event);
    }
    r.flush();
    r.lines
}

/// (unchecked, checked) task list items (`- [ ]`, `- [x]`) in `text`. Uses
/// the Markdown parser, so a `[ ]` inside a code block doesn't count.
pub fn task_counts(text: &str) -> (usize, usize) {
    Parser::new_ext(text, options()).fold((0, 0), |(open, done), e| match e {
        Event::TaskListMarker(false) => (open + 1, done),
        Event::TaskListMarker(true) => (open, done + 1),
        _ => (open, done),
    })
}

/// The first line of the rendered description, as plain text (for card faces).
pub fn summary(text: &str) -> String {
    render(text, 0)
        .first()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .unwrap_or_default()
}

#[derive(Default)]
struct Renderer {
    width: usize,
    lines: Vec<Line<'static>>,
    /// The line being built, and whether it holds anything past its prefix.
    cur: Vec<Span<'static>>,
    open: bool,
    has_content: bool,
    /// A blank line goes before the next block.
    pending_blank: bool,
    styles: Vec<Style>,
    quote: usize,
    /// Per open list: the next number (ordered) or None (bullets).
    lists: Vec<Option<u64>>,
    /// Per open list item: the width of its bullet, so continuation lines and
    /// nested lists line up under the item's text.
    indents: Vec<usize>,
    /// Index in `cur` of the current item's bullet, for task-list markers.
    bullet: Option<usize>,
    /// Per open link: (URL, link text so far).
    links: Vec<(String, String)>,
    in_code: bool,
}

impl Renderer {
    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or_default()
    }

    fn prefix(&self) -> Vec<Span<'static>> {
        let mut p = Vec::new();
        if self.quote > 0 {
            p.push(Span::styled("▎ ".repeat(self.quote), MARKER));
        }
        let indent: usize = self.indents.iter().sum();
        if indent > 0 {
            p.push(Span::raw(" ".repeat(indent)));
        }
        p
    }

    fn ensure_line(&mut self) {
        if !self.open {
            self.cur = self.prefix();
            self.open = true;
            self.has_content = false;
        }
    }

    fn flush(&mut self) {
        if self.open {
            self.lines.push(Line::from(mem::take(&mut self.cur)));
            self.open = false;
        }
    }

    fn push(&mut self, s: Span<'static>) {
        self.ensure_line();
        self.cur.push(s);
        self.has_content = true;
    }

    /// Starts a block. A block that opens a list item continues the item's
    /// bullet line instead of starting a new one.
    fn block_start(&mut self) {
        if self.open && !self.has_content {
            return;
        }
        self.flush();
        if mem::take(&mut self.pending_blank) && !self.lines.is_empty() {
            self.lines.push(Line::from(self.prefix()));
        }
    }

    fn block_end(&mut self) {
        self.flush();
        self.pending_blank = true;
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) if self.in_code => {
                for l in t.lines() {
                    self.push(Span::styled("│ ", MARKER));
                    self.push(Span::styled(l.to_string(), CODE));
                    self.flush();
                }
            }
            Event::Text(t) => {
                if let Some((_, text)) = self.links.last_mut() {
                    text.push_str(&t);
                }
                let s = self.style();
                self.push(Span::styled(t.into_string(), s));
            }
            Event::Code(t) => {
                let s = self.style().patch(CODE);
                self.push(Span::styled(t.into_string(), s));
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                for (i, l) in t.split('\n').enumerate() {
                    if i > 0 {
                        self.flush();
                    }
                    if !l.is_empty() {
                        self.push(Span::styled(l.to_string(), MARKER));
                    }
                }
            }
            Event::SoftBreak | Event::HardBreak => self.flush(),
            Event::Rule => {
                self.block_start();
                let n = self
                    .width
                    .saturating_sub(self.prefix().iter().map(Span::width).sum());
                self.push(Span::styled("─".repeat(n.max(3)), MARKER));
                self.block_end();
            }
            Event::TaskListMarker(done) => {
                let mark = if done {
                    Span::styled("☑ ", Style::new().fg(Color::Green))
                } else {
                    Span::styled("☐ ", BULLET)
                };
                match self.bullet {
                    Some(i) if i < self.cur.len() => self.cur[i] = mark,
                    _ => self.push(mark),
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        let s = self.style().patch(tag_style(&tag));
        match tag {
            Tag::Paragraph | Tag::Heading { .. } => self.block_start(),
            Tag::BlockQuote(_) => {
                self.block_start();
                self.quote += 1;
            }
            Tag::CodeBlock(kind) => {
                self.block_start();
                self.in_code = true;
                if let CodeBlockKind::Fenced(lang) = kind
                    && !lang.is_empty()
                {
                    self.push(Span::styled(format!("╭ {lang}"), MARKER));
                    self.flush();
                }
            }
            Tag::List(first) => {
                if self.lists.is_empty() {
                    self.block_start();
                }
                self.lists.push(first);
            }
            Tag::Item => {
                self.block_start();
                self.flush();
                let bullet = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => "• ".to_string(),
                };
                self.ensure_line();
                self.bullet = Some(self.cur.len());
                let w = bullet.chars().count();
                self.cur.push(Span::styled(bullet, BULLET));
                self.indents.push(w);
            }
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((dest_url.into_string(), String::new()));
            }
            _ => {}
        }
        self.styles.push(s);
    }

    fn end(&mut self, tag: TagEnd) {
        self.styles.pop();
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.block_end(),
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote -= 1;
                self.pending_blank = true;
            }
            TagEnd::CodeBlock => {
                self.in_code = false;
                self.block_end();
            }
            TagEnd::List(_) => {
                self.lists.pop();
                if self.lists.is_empty() {
                    self.block_end();
                }
            }
            TagEnd::Item => {
                self.flush();
                self.indents.pop();
                self.bullet = None;
            }
            TagEnd::Link | TagEnd::Image => {
                if let Some((url, text)) = self.links.pop()
                    && !url.is_empty()
                    && url != text
                {
                    self.push(Span::styled(format!(" ({url})"), MARKER));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    /// The style of the first occurrence of `needle` in a line.
    fn style_of(line: &Line, needle: &str) -> Style {
        line.spans
            .iter()
            .find(|s| s.content.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} not in {line:?}"))
            .style
    }

    #[test]
    fn highlight_keeps_every_character() {
        let src = "# Title\n\nSome **bold** and `code`.\n- [ ] task\n  1. nested\n\n```rs\nfn x() {}\n```\nä ö 💡 [link](http://x)";
        let lines = highlight(src);
        assert_eq!(text(&lines), src.split('\n').collect::<Vec<_>>());
    }

    #[test]
    fn highlight_dims_markers_and_styles_content() {
        let lines = highlight("# Head\nSome **bold** and `code` [l](u)\n- [ ] item");
        assert_eq!(style_of(&lines[0], "#"), MARKER);
        assert_eq!(style_of(&lines[0], "Head"), HEADING);
        assert_eq!(style_of(&lines[1], "**"), MARKER);
        assert!(
            style_of(&lines[1], "bold")
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(style_of(&lines[1], "code"), CODE);
        assert_eq!(style_of(&lines[1], "](u)").fg, Some(MUTED_FG));
        assert_eq!(style_of(&lines[2], "-"), BULLET);
        assert_eq!(style_of(&lines[2], "[ ]"), BULLET);
        assert_eq!(style_of(&lines[2], "item"), Style::new());
    }

    #[test]
    fn highlight_handles_empty_and_plain_text() {
        assert_eq!(text(&highlight("")), vec![""]);
        let lines = highlight("just words\nmore");
        assert_eq!(text(&lines), vec!["just words", "more"]);
        assert!(
            lines
                .iter()
                .flat_map(|l| &l.spans)
                .all(|s| s.style == Style::new())
        );
    }

    #[test]
    fn render_plain_text_is_unchanged() {
        let lines = render("Repro on staging\nthen reload\n\nSecond para", 40);
        assert_eq!(
            text(&lines),
            vec!["Repro on staging", "then reload", "", "Second para"]
        );
    }

    #[test]
    fn render_hides_markers() {
        let lines = render(
            "## Steps\n\nRun **now**, see `log` and [docs](http://d).",
            40,
        );
        assert_eq!(
            text(&lines),
            vec!["Steps", "", "Run now, see log and docs (http://d)."]
        );
        assert_eq!(style_of(&lines[0], "Steps"), HEADING);
        assert!(
            style_of(&lines[2], "now")
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(style_of(&lines[2], "log"), CODE);
        assert_eq!(style_of(&lines[2], "docs"), LINK);
    }

    #[test]
    fn render_lists_and_tasks() {
        let src = "- one\n  wrapped\n- [x] done\n- [ ] todo\n  1. first\n  2. second\n\nafter";
        assert_eq!(
            text(&render(src, 40)),
            vec![
                "• one",
                "  wrapped",
                "☑ done",
                "☐ todo",
                "  1. first",
                "  2. second",
                "",
                "after",
            ]
        );
    }

    #[test]
    fn render_code_quotes_and_rules() {
        let src = "```sh\nmake\nmake test\n```\n> quoted\n\n---";
        assert_eq!(
            text(&render(src, 10)),
            vec![
                "╭ sh",
                "│ make",
                "│ make test",
                "",
                "▎ quoted",
                "",
                "──────────"
            ]
        );
    }

    #[test]
    fn autolinks_do_not_repeat_the_url() {
        assert_eq!(text(&render("<http://x.y>", 40)), vec!["http://x.y"]);
    }

    #[test]
    fn summary_is_first_rendered_line() {
        assert_eq!(summary("## Repro steps\n\n1. open"), "Repro steps");
        assert_eq!(summary("- [ ] **ship** it"), "☐ ship it");
        assert_eq!(summary("plain\nsecond"), "plain");
        assert_eq!(summary(""), "");
    }
}
