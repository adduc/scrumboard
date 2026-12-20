//! Rendering. `compute_layout` decides where everything goes (and is cached on
//! the App for mouse hit-testing); `render` draws from that cached layout.

use ratatui::layout::Flex;
use ratatui::prelude::*;
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::app::{App, ColumnView, Confirm, DragState, Field, ItemForm, LayoutCache, Modal, Mode};
use crate::editor::TextEditor;
use crate::markdown;
use crate::model::{Change, Item, ItemEvent};
use crate::search::{self, Hit, Query};
use crate::viewport::{self, CARD_HEIGHT, GUTTER};

/// (header, board, footer).
fn split3(area: Rect) -> (Rect, Rect, Rect) {
    let [header, board, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    (header, board, footer)
}

fn split(area: Rect) -> (Rect, Rect) {
    let (_, board, footer) = split3(area);
    (board, footer)
}

fn columns_area(board: Rect) -> Rect {
    Rect {
        x: board.x + GUTTER,
        width: board.width.saturating_sub(2 * GUTTER),
        ..board
    }
}

/// (width available for columns, visible cards per column) for a terminal
/// of size `area`.
pub fn metrics(area: Rect) -> (u16, usize) {
    let (board, _) = split(area);
    (
        columns_area(board).width,
        viewport::visible_cards(board.height.saturating_sub(2)),
    )
}

/// The clickable `▾`/`▸` (with a cell of padding each side) in the title of
/// a column drawn at `rect`.
fn toggle_rect(rect: Rect) -> Rect {
    Rect::new(rect.x + 1, rect.y, 3.min(rect.width.saturating_sub(2)), 1)
}

pub fn compute_layout(area: Rect, app: &App) -> LayoutCache {
    let (board, _) = split(area);
    let (avail, visible_cards) = metrics(area);
    let widths = app.col_widths();
    let shown = viewport::fit(&widths, app.board_scroll, avail);
    let mut cache = LayoutCache {
        area: board,
        visible_cards,
        col_width: viewport::MIN_COL_WIDTH,
        ..Default::default()
    };
    if app.board.is_empty() {
        return cache;
    }

    // Collapsed columns get their fixed strip; expanded ones share the rest.
    let cols = app.board_scroll..app.board_scroll + shown;
    let constraints = cols.clone().map(|c| {
        if app.board[c].column.collapsed {
            Constraint::Length(viewport::COLLAPSED_WIDTH)
        } else {
            Constraint::Fill(1)
        }
    });
    let slots = Layout::horizontal(constraints)
        .flex(Flex::Start)
        .split(columns_area(board));
    if let Some(i) = cols.clone().position(|c| !app.board[c].column.collapsed) {
        cache.col_width = slots[i].width;
    }
    for (c, &rect) in cols.zip(slots.iter()) {
        cache.columns.push((rect, c));
        cache.toggles.push((toggle_rect(rect), c));
        let col = &app.board[c];
        if col.column.collapsed {
            continue;
        }
        let body = rect.inner(Margin::new(1, 1));
        let shown = col.visible.iter().skip(col.scroll).take(visible_cards);
        for (row, &idx) in shown.enumerate() {
            let y = body.y + row as u16 * CARD_HEIGHT;
            if y + CARD_HEIGHT > body.bottom() {
                break;
            }
            cache
                .cards
                .push((Rect::new(body.x, y, body.width, CARD_HEIGHT), c, idx));
        }
    }
    cache
}

/// One frame: fit the viewport to the terminal, cache the layout for mouse
/// hit-testing, then draw.
pub fn draw(f: &mut Frame, app: &mut App) {
    let (avail, cards) = metrics(f.area());
    app.sync_viewport(avail, cards);
    app.layout = compute_layout(f.area(), app);
    match app.mode {
        Mode::Modal(Modal::Details { .. }) => app.layout.details = Some(details_area(f.area())),
        Mode::Modal(Modal::Column { .. } | Modal::BoardName { .. }) => {
            app.layout.name_dialog = Some(name_dialog_area(f.area()));
        }
        Mode::Modal(Modal::Item(_)) => {
            let (dialog, fields) = item_form_areas(f.area());
            app.layout.item_editor = Some(dialog);
            app.layout.item_fields = Some(fields);
        }
        Mode::Modal(Modal::Search { .. }) => {
            let (dialog, _, list) = search_areas(f.area());
            app.layout.search = Some((dialog, list));
        }
        _ => {}
    }
    clamp_details_scroll(f.area(), app);
    follow_search_selection(f.area(), app);
    render(f, app);
}

/// Keeps the details dialog from scrolling past its last line, so scrolling
/// back up after overshooting responds immediately.
fn clamp_details_scroll(screen: Rect, app: &mut App) {
    let Mode::Modal(Modal::Details {
        item_id, history, ..
    }) = &app.mode
    else {
        return;
    };
    let max = details_content(screen, app, *item_id, history)
        .map_or(0, |(_, p)| details_max_scroll(screen, &p));
    if let Mode::Modal(Modal::Details { scroll, .. }) = &mut app.mode {
        *scroll = (*scroll).min(max);
    }
}

/// Scrolls the search results so the highlighted one is in view.
fn follow_search_selection(screen: Rect, app: &mut App) {
    let Mode::Modal(Modal::Search { query, sel, scroll }) = &mut app.mode else {
        return;
    };
    let rows = search_areas(screen).2.height as usize;
    let n = search::search(&app.board, &query.text()).len();
    *scroll = viewport::follow(*scroll, *sel, rows, n);
}

fn render(f: &mut Frame, app: &App) {
    let (header, board, footer) = split3(f.area());
    render_header(f, app, header);
    render_board(f, app, board);
    render_footer(f, app, footer);
    match &app.mode {
        Mode::Dragging(d) => render_ghost(f, app, d),
        Mode::Modal(m) => render_modal(f, app, m),
        Mode::Confirm(c) => {
            // Keep the editor visible behind the prompt, so it's clear what
            // would be discarded.
            if let Confirm::DiscardItemEdits(form) = c {
                render_item_form(f, app, form);
            }
            render_confirm(f, c);
        }
        _ => {}
    }
}

/// Title line: the name in bold yellow (the selected-card color), no
/// background. While a filter is set, it's shown on the right, so a board
/// with cards hidden never looks like a board with cards missing.
fn render_header(f: &mut Frame, app: &App, area: Rect) {
    let mut right_spans = Vec::new();
    if app.filtering() {
        let (shown, total) = app.shown_count();
        right_spans.extend([
            Span::from(" filter ").black().on_yellow().bold(),
            Span::from(format!(" {} ", app.filter)).yellow().bold(),
            Span::from(format!("{shown} of {total} · F clear · ")).fg(MUTED_FG),
        ]);
    }
    right_spans.push(Span::from("B rename ").fg(MUTED_FG));
    let right_line = Line::from(right_spans);
    let [left, right] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(right_line.width() as u16),
    ])
    .areas(area);
    let mut name = Span::from(format!(" {}", app.display_name()))
        .bold()
        .yellow();
    if app.board_name.is_none() {
        name = name.italic(); // a fallback, not a name the user chose
    }
    f.render_widget(Line::from(name), left);
    f.render_widget(right_line, right);
}

fn render_board(f: &mut Frame, app: &App, board: Rect) {
    if app.board.is_empty() {
        let msg = Paragraph::new("No columns yet — press N to add one").centered();
        f.render_widget(msg, board.inner(Margin::new(0, board.height / 2)));
        return;
    }
    let layout = &app.layout;
    let drag = match &app.mode {
        Mode::Dragging(d) => Some(d),
        _ => None,
    };
    let grabbing = matches!(app.mode, Mode::Grab { .. });
    let drop_col = drag.and_then(|d| d.target).map(|(c, _)| c);

    // Columns
    for &(rect, c) in &layout.columns {
        let col = &app.board[c];
        let focused = c == app.sel_col;
        // Titles share the border's accent color, except on idle columns,
        // where the border recedes but the title must stay readable.
        let (border, title) = if drop_col == Some(c) {
            (Color::Yellow, Color::Yellow)
        } else if focused && grabbing && col.column.collapsed {
            // The held card is in here, hidden: show it's being carried.
            (Color::Magenta, Color::Magenta)
        } else if focused {
            (Color::Cyan, Color::Cyan)
        } else {
            (IDLE_BORDER_FG, COLUMN_TITLE_FG)
        };
        let (border, title) = (Style::new().fg(border), Style::new().fg(title));
        if col.column.collapsed {
            render_collapsed(f, rect, col, app.filtering(), focused, border, title);
            continue;
        }
        let shown = layout.cards.iter().filter(|x| x.1 == c).count();
        let above = col.scroll;
        let below = col.visible.len().saturating_sub(col.scroll + shown);
        let count = if app.filtering() {
            format!("{}/{}", col.visible.len(), col.items.len())
        } else {
            col.items.len().to_string()
        };

        let mut block = Block::bordered()
            .border_type(if focused {
                BorderType::Thick
            } else {
                BorderType::Rounded
            })
            .border_style(border)
            .title_style(title)
            .title(Line::from(format!(" ▾ {} ({count}) ", col.column.name)).bold());
        if above > 0 {
            block = block.title(Line::from(format!(" ▲ {above} ")).right_aligned());
        }
        if below > 0 {
            block = block.title_bottom(Line::from(format!(" ▼ {below} more ")).right_aligned());
        }
        if col.visible.is_empty() {
            let text = if col.items.is_empty() {
                "(empty)"
            } else {
                "(no matches)"
            };
            let hint = Paragraph::new(text).centered().fg(MUTED_FG);
            f.render_widget(hint, block.inner(rect).inner(Margin::new(0, 1)));
        }
        f.render_widget(block, rect);
    }

    // Cards
    let hovered = app
        .hover
        .filter(|_| matches!(app.mode, Mode::Normal))
        .and_then(|(x, y)| layout.card_at(x, y))
        .map(|(_, c, i)| (c, i));
    for &(rect, c, i) in &layout.cards {
        let item = &app.board[c].items[i];
        let selected = c == app.sel_col && i == app.sel_item;
        let style = if drag.is_some_and(|d| d.item_id == item.id) {
            CardStyle::Placeholder
        } else if selected && grabbing {
            CardStyle::Held
        } else if selected {
            CardStyle::Selected
        } else if hovered == Some((c, i)) {
            CardStyle::Hovered
        } else {
            CardStyle::Normal
        };
        render_card(f, rect, item, style);
    }

    // Drop marker
    if let Some(d) = drag
        && let Some((tc, slot)) = d.target
        && !app.board[tc].column.collapsed
        && let Some(crect) = layout.column_rect(tc)
    {
        let body = crect.inner(Margin::new(1, 1));
        let cards: Vec<_> = layout.cards.iter().filter(|x| x.1 == tc).collect();
        let y = cards
            .iter()
            .find(|x| x.2 == slot)
            .map(|x| x.0.y)
            .or_else(|| cards.last().map(|x| x.0.bottom()))
            .unwrap_or(body.y)
            .clamp(body.y, body.bottom().saturating_sub(1).max(body.y));
        let row = Rect::new(body.x, y, body.width, 1);
        if cards.iter().any(|x| x.0.y == y) {
            // Cards have no border to draw over: tint the target card's title
            // row instead, so the title stays readable.
            f.buffer_mut()
                .set_style(row, Style::new().bg(Color::Yellow).fg(Color::Black));
        } else {
            let marker = Paragraph::new("━".repeat(body.width as usize))
                .yellow()
                .bold();
            f.render_widget(marker, row);
        }
    }

    // Horizontal scroll indicators in the gutters
    let hidden_left = app.board_scroll;
    let hidden_right = app
        .board
        .len()
        .saturating_sub(app.board_scroll + layout.columns.len());
    render_gutter(
        f,
        Rect {
            width: GUTTER,
            ..board
        },
        "◀",
        hidden_left,
    );
    render_gutter(
        f,
        Rect {
            x: board.right().saturating_sub(GUTTER),
            width: GUTTER,
            ..board
        },
        "▶",
        hidden_right,
    );
}

/// A collapsed column: a narrow strip with `▸` in its top border, its card
/// count (with a filter: the number of matching cards, in yellow), then its
/// name written top to bottom.
fn render_collapsed(
    f: &mut Frame,
    rect: Rect,
    col: &ColumnView,
    filtering: bool,
    focused: bool,
    border: Style,
    title: Style,
) {
    let block = Block::bordered()
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(border)
        .title_style(title)
        .title(Line::from(" ▸ ").bold());
    let inner = block.inner(rect);
    let count = if filtering {
        Line::from(col.visible.len().to_string()).bold().yellow()
    } else {
        Line::from(col.items.len().to_string()).bold().cyan()
    };
    let mut lines = vec![count, Line::default()];
    let name: Vec<char> = col.column.name.chars().collect();
    let room = (inner.height as usize).saturating_sub(lines.len());
    let cut = name.len() > room;
    let keep = if cut {
        room.saturating_sub(1)
    } else {
        name.len()
    };
    lines.extend(
        name[..keep]
            .iter()
            .map(|ch| Line::from(ch.to_string()).bold()),
    );
    if cut && room > 0 {
        lines.push(Line::from("…").fg(MUTED_FG));
    }
    f.render_widget(Paragraph::new(lines).centered().block(block), rect);
}

fn render_gutter(f: &mut Frame, area: Rect, arrow: &str, hidden: usize) {
    if hidden == 0 || area.height == 0 {
        return;
    }
    let mut lines = vec![Line::from(arrow)];
    lines.extend(
        hidden
            .to_string()
            .chars()
            .map(|c| Line::from(c.to_string())),
    );
    let h = (lines.len() as u16).min(area.height);
    let y = area.y + (area.height - h) / 2;
    let p = Paragraph::new(lines).yellow().bold();
    f.render_widget(
        p,
        Rect {
            y,
            height: h,
            ..area
        },
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardStyle {
    Normal,
    /// Under the mouse pointer (and not selected).
    Hovered,
    Selected,
    /// Picked up with the keyboard.
    Held,
    /// The original slot of a card being mouse-dragged.
    Placeholder,
    /// The floating copy that follows the mouse.
    Ghost,
}

/// Secondary text (key hints, placeholders): muted but ≥ 4.5:1 on black and
/// on typical dark-theme backgrounds. A fixed 256-color gray rather than ANSI
/// `DarkGray`, whose shade varies by theme and is often ~2.5:1 or worse.
pub(crate) const MUTED_FG: Color = Color::Indexed(245);
/// Border of an unfocused column or editor field: decorative, so it recedes below text
/// contrast. A fixed gray, a shade under most themes' `DarkGray`.
const IDLE_BORDER_FG: Color = Color::Indexed(237);
/// Title of an unfocused column or editor field: a step brighter than `MUTED_FG`.
const COLUMN_TITLE_FG: Color = Color::Indexed(248);
/// Background of the selected / held / dragged card.
const ACTIVE_BG: Color = Color::Indexed(238);
/// Background of the card under the mouse: a step quieter than `ACTIVE_BG`.
const HOVER_BG: Color = Color::Indexed(236);
/// Description text on the default background: dimmer than the title.
const DESC_FG: Color = Color::Indexed(245);
/// Description text on `HOVER_BG`: lifted to keep ≥ 4.5:1 contrast.
const HOVER_DESC_FG: Color = Color::Indexed(248);
/// Description text on `ACTIVE_BG`: lifted to keep ≥ 4.5:1 contrast
/// (`DESC_FG` there is only ~2.8:1).
const ACTIVE_DESC_FG: Color = Color::Indexed(250);

/// A borderless two-line card: an accent bar in the first cell, then the bold
/// title, then the first line of the description (markdown markers stripped)
/// indented beneath it.
fn render_card(f: &mut Frame, rect: Rect, item: &Item, style: CardStyle) {
    // (accent bar, bar color, background, title color, description color)
    let (bar, accent, bg, title_fg, desc_fg) = match style {
        CardStyle::Normal => (" ", Color::Reset, Color::Reset, Color::White, DESC_FG),
        CardStyle::Hovered => ("▏", Color::Gray, HOVER_BG, Color::White, HOVER_DESC_FG),
        CardStyle::Selected => ("▌", Color::Yellow, ACTIVE_BG, Color::Yellow, ACTIVE_DESC_FG),
        CardStyle::Held => (
            "▌",
            Color::Magenta,
            ACTIVE_BG,
            Color::Magenta,
            ACTIVE_DESC_FG,
        ),
        CardStyle::Placeholder => (
            "┆",
            Color::DarkGray,
            Color::Reset,
            Color::DarkGray,
            Color::DarkGray,
        ),
        CardStyle::Ghost => (
            "▌",
            Color::Magenta,
            ACTIVE_BG,
            Color::Magenta,
            ACTIVE_DESC_FG,
        ),
    };
    let prefix = if style == CardStyle::Held { "⇄ " } else { "" };
    let desc = markdown::summary(&item.description);
    let bar = Span::styled(bar, Style::new().fg(accent));
    let lines = vec![
        Line::from(vec![
            bar.clone(),
            Span::styled(
                format!("{prefix}{}", item.title),
                Style::new().fg(title_fg).bold(),
            ),
        ]),
        Line::from(vec![
            bar,
            Span::styled(format!("  {desc}"), Style::new().fg(desc_fg)),
        ]),
    ];
    f.render_widget(Paragraph::new(lines).style(Style::new().bg(bg)), rect);
}

/// The floating card that follows the mouse during a drag.
fn render_ghost(f: &mut Frame, app: &App, d: &DragState) {
    let Some((c, i)) = app.find_item(d.item_id) else {
        return;
    };
    let screen = f.area();
    let w = app
        .layout
        .col_width
        .saturating_sub(2)
        .max(10)
        .min(screen.width);
    let h = CARD_HEIGHT.min(screen.height);
    let x = d
        .cursor
        .0
        .saturating_sub(d.grab_offset.0)
        .min(screen.right().saturating_sub(w));
    let y = d
        .cursor
        .1
        .saturating_sub(d.grab_offset.1)
        .min(screen.bottom().saturating_sub(h));
    let rect = Rect::new(x, y, w, h);
    f.render_widget(Clear, rect);
    render_card(f, rect, &app.board[c].items[i], CardStyle::Ghost);
}

/// While typing a filter, the footer is its prompt: `Filter:`, the text
/// being typed, and how many cards it shows.
fn render_filter_prompt(f: &mut Frame, app: &App, area: Rect, query: &TextEditor) {
    let (shown, total) = app.shown_count();
    // A term that can't be understood is left out; say so while typing.
    let right = match Query::new(&query.text()).errors.first() {
        Some(e) => Line::from(format!(" {e} ")).red(),
        None => {
            Line::from(format!(" {shown} of {total} cards · ⏎ apply · Esc cancel ")).fg(MUTED_FG)
        }
    };
    let label = " Filter: ";
    let [label_area, field, right_area] = Layout::horizontal([
        Constraint::Length(label.len() as u16),
        Constraint::Min(1),
        Constraint::Length(right.width() as u16),
    ])
    .areas(area);
    f.render_widget(Line::from(label).cyan().bold(), label_area);
    render_editor(f, field, query, true);
    f.render_widget(right, right_area);
}

fn render_footer(f: &mut Frame, app: &App, area: Rect) {
    if let Mode::Modal(Modal::Filter { query, .. }) = &app.mode {
        return render_filter_prompt(f, app, area, query);
    }
    let n = app.board.len();
    let shown = app.layout.columns.len();
    let right = if n > shown {
        format!(
            " cols {}–{} of {} ",
            app.board_scroll + 1,
            app.board_scroll + shown,
            n
        )
    } else {
        String::new()
    };
    let [left_area, right_area] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(right.chars().count() as u16),
    ])
    .areas(area);

    let left = match &app.status {
        Some(s) => Line::from(s.as_str()).yellow(),
        None => Line::from(hints(&app.mode)).fg(MUTED_FG),
    };
    f.render_widget(left, left_area);
    f.render_widget(Line::from(right).cyan(), right_area);
}

fn hints(mode: &Mode) -> &'static str {
    match mode {
        Mode::Normal => {
            "q quit · hjkl move · / search · f filter · ⏎ view · n new · e edit · d del · ␣ grab · H/L shift · \
             c collapse · N/R/D column · </> move col · [ ] scroll"
        }
        Mode::Grab { .. } => "GRAB · hjkl move card · ␣/⏎ drop · Esc cancel",
        Mode::Dragging(_) => "DRAG · release to drop · hold at an edge to scroll · Esc cancel",
        Mode::Panning { .. } => "PAN · drag left/right to scroll the board",
        Mode::Modal(Modal::Item(_)) => {
            "Tab/click switch field · Ctrl+S save · ⏎ in title saves · Esc cancel"
        }
        Mode::Modal(Modal::Column { .. }) => "⏎ save · Esc cancel",
        Mode::Modal(Modal::BoardName { .. }) => "⏎ save (empty = default name) · Esc cancel",
        Mode::Modal(Modal::Details { .. }) => {
            "h history · j/k PgUp/PgDn scroll · e edit · Esc close"
        }
        // Drawn by `render_filter_prompt` instead.
        Mode::Modal(Modal::Filter { .. }) => "",
        Mode::Modal(Modal::Search { .. }) => {
            "type to search · ↑↓ / Ctrl+N/P select · PgUp/PgDn page · ⏎ go to card · Esc close"
        }
        Mode::Confirm(Confirm::DiscardItemEdits(_)) => {
            "y discard changes · any other key keeps editing"
        }
        Mode::Confirm(_) => "y confirm · any other key cancels",
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn modal_block(title: String) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(Color::Cyan))
        .title(Line::from(format!(" {title} ")).bold())
}

/// The one-line name dialog (new / rename column, rename board).
fn name_dialog_area(screen: Rect) -> Rect {
    centered(screen, 50, 5)
}

fn render_modal(f: &mut Frame, app: &App, modal: &Modal) {
    let screen = f.area();
    match modal {
        Modal::Item(form) => render_item_form(f, app, form),
        Modal::Column { column_id, name } => {
            let heading = if column_id.is_some() {
                "Rename column"
            } else {
                "New column"
            };
            let area = name_dialog_area(screen);
            f.render_widget(Clear, area);
            let block = modal_block(heading.to_string());
            let inner = block.inner(area);
            f.render_widget(block, area);
            render_field(f, inner, "Name", name, true);
        }
        Modal::BoardName { name } => {
            let area = name_dialog_area(screen);
            f.render_widget(Clear, area);
            let block = modal_block("Rename board".to_string());
            let inner = block.inner(area);
            f.render_widget(block, area);
            render_field(f, inner, "Name", name, true);
        }
        Modal::Details {
            item_id,
            history,
            scroll,
        } => {
            let Some((title, p)) = details_content(screen, app, *item_id, history) else {
                return;
            };
            let area = details_area(screen);
            let max = details_max_scroll(screen, &p);
            let mut block = modal_block(title);
            if max > 0 {
                let pos = match *scroll {
                    0 => "▼ more".to_string(),
                    s if s >= max => "▲ top".to_string(),
                    s => format!("{}%", s as usize * 100 / max as usize),
                };
                block = block.title_bottom(Line::from(format!(" {pos} ")).right_aligned());
            }
            f.render_widget(Clear, area);
            f.render_widget(p.scroll((*scroll, 0)).block(block), area);
        }
        Modal::Search { query, sel, scroll } => render_search(f, app, query, *sel, *scroll),
        // Typed in the footer, so the filtered board stays in view.
        Modal::Filter { .. } => {}
    }
}

/// The search window, its query field, and its result list. Shared by
/// rendering and mouse hit-testing so the two can't drift apart.
fn search_areas(screen: Rect) -> (Rect, Rect, Rect) {
    let area = centered(screen, 72, 20);
    let inner = modal_block(String::new()).inner(area);
    let [field, list] = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(inner);
    (area, field, list)
}

fn render_search(f: &mut Frame, app: &App, query: &TextEditor, sel: usize, scroll: usize) {
    let (area, field, list) = search_areas(f.area());
    let hits = search::search(&app.board, &query.text());
    let total: usize = app.board.iter().map(|c| c.items.len()).sum();
    let count = Line::from(format!(" {} of {total} ", hits.len())).right_aligned();
    let mut block = modal_block("Search cards".into()).title_bottom(count);
    if let Some(e) = Query::new(&query.text()).errors.first() {
        block = block.title_bottom(Line::from(format!(" {e} ")).red().left_aligned());
    }
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    render_field(f, field, "Title or description", query, true);
    if hits.is_empty() {
        let msg = if total == 0 {
            "No cards yet"
        } else {
            "No cards match"
        };
        f.render_widget(Line::from(msg).fg(MUTED_FG).italic(), list);
        return;
    }
    let rows = hits
        .iter()
        .enumerate()
        .skip(scroll)
        .take(list.height as usize);
    for (row, (i, hit)) in rows.enumerate() {
        let rect = Rect::new(list.x, list.y + row as u16, list.width, 1);
        render_search_row(f, rect, app, hit, i == sel);
    }
}

/// One result: the title with its matched letters underlined, the matching
/// description line if that's where it matched, and its column on the right
/// (`▸` marks a collapsed column).
fn render_search_row(f: &mut Frame, rect: Rect, app: &App, hit: &Hit, selected: bool) {
    let col = &app.board[hit.col];
    let item = &col.items[hit.idx];
    let (bar, bg, title, muted) = if selected {
        let title = Style::new().fg(Color::Yellow).bold();
        ("▌", ACTIVE_BG, title, ACTIVE_DESC_FG)
    } else {
        (" ", Color::Reset, Style::new().fg(Color::White), DESC_FG)
    };
    let mark = title.fg(Color::Yellow).bold().underlined();

    let mut spans = vec![
        Span::styled(bar, Style::new().fg(Color::Yellow)),
        " ".into(),
    ];
    // Runs of matched / unmatched chars, each in its own style.
    let mut run = String::new();
    let mut run_marked = false;
    for (i, ch) in item.title.chars().enumerate() {
        let marked = hit.marks.binary_search(&i).is_ok();
        if marked != run_marked && !run.is_empty() {
            let style = if run_marked { mark } else { title };
            spans.push(Span::styled(std::mem::take(&mut run), style));
        }
        run_marked = marked;
        run.push(ch);
    }
    spans.push(Span::styled(run, if run_marked { mark } else { title }));
    if let Some(snippet) = &hit.snippet {
        spans.push(Span::styled(format!("  {snippet}"), Style::new().fg(muted)));
    }

    let marker = if col.column.collapsed { "▸ " } else { "" };
    let column = format!(" {marker}{} ", col.column.name);
    let [left, right] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(column.chars().count() as u16),
    ])
    .areas(rect);
    let bg = Style::new().bg(bg);
    f.render_widget(Paragraph::new(Line::from(spans)).style(bg), left);
    f.render_widget(
        Paragraph::new(Line::from(column).fg(muted)).style(bg),
        right,
    );
}

const DETAILS_SIZE: (u16, u16) = (72, 22);

fn details_area(screen: Rect) -> Rect {
    centered(screen, DETAILS_SIZE.0, DETAILS_SIZE.1)
}

/// How far the details text can scroll before its last line reaches the bottom.
fn details_max_scroll(screen: Rect, p: &Paragraph) -> u16 {
    let inner = details_area(screen).inner(Margin::new(1, 1));
    let lines = p.line_count(inner.width);
    lines
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16
}

/// (dialog title, body) for the card details dialog: fields, description,
/// then the card's history, newest first. The body has no block, so
/// `line_count` measures only the text.
fn details_content(
    screen: Rect,
    app: &App,
    item_id: i64,
    history: &[ItemEvent],
) -> Option<(String, Paragraph<'static>)> {
    let (c, i) = app.find_item(item_id)?;
    let item = &app.board[c].items[i];
    let width = details_area(screen).width.saturating_sub(2);
    let mut lines = vec![
        Line::from(vec![
            "Column:  ".fg(MUTED_FG),
            app.board[c].column.name.clone().into(),
        ]),
        Line::from(vec!["Created: ".fg(MUTED_FG), item.created.clone().into()]),
        Line::from(vec!["Updated: ".fg(MUTED_FG), item.updated.clone().into()]),
        Line::default(),
    ];
    if item.description.is_empty() {
        lines.push(Line::from("(no description)").fg(MUTED_FG).italic());
    } else {
        lines.extend(markdown::render(&item.description, width));
    }

    lines.push(Line::default());
    if app.show_history {
        let rule = "─".repeat((width as usize).saturating_sub("History ".len()));
        lines.push(Line::from(format!("History {rule}")).fg(MUTED_FG));
        if history.is_empty() {
            lines.push(Line::from("(no history)").fg(MUTED_FG).italic());
        }
        for e in history {
            let mut spans = vec![format!("{}  ", e.at).fg(MUTED_FG)];
            spans.extend(describe_change(&e.change));
            lines.push(Line::from(spans));
        }
    } else {
        let entries = match history.len() {
            1 => "1 entry".to_string(),
            n => format!("{n} entries"),
        };
        lines.push(
            Line::from(format!("History: {entries} · press h to show"))
                .fg(MUTED_FG)
                .italic(),
        );
    }
    let p = Paragraph::new(lines).wrap(Wrap { trim: false });
    Some((item.title.clone(), p))
}

fn describe_change(change: &Change) -> Vec<Span<'static>> {
    match change {
        Change::Created { column: Some(col) } => {
            vec!["Created in ".into(), col.clone().bold()]
        }
        Change::Created { column: None } => vec!["Created".into()],
        Change::Title { old, new } => vec![
            "Renamed from ".into(),
            format!("“{old}”").italic(),
            " to ".into(),
            format!("“{new}”").italic(),
        ],
        Change::Description => vec!["Description edited".into()],
        Change::Moved { from, to } => vec![
            "Moved ".into(),
            from.clone().bold(),
            " → ".fg(MUTED_FG),
            to.clone().bold(),
        ],
    }
}

fn render_field(f: &mut Frame, area: Rect, label: &str, ed: &TextEditor, focused: bool) {
    // An idle field's border recedes; its label stays readable.
    let (border, title) = if focused {
        (Color::Yellow, Color::Yellow)
    } else {
        (IDLE_BORDER_FG, COLUMN_TITLE_FG)
    };
    let block = Block::bordered()
        .border_style(Style::new().fg(border))
        .title_style(Style::new().fg(title))
        .title(format!(" {label} "));
    let inner = block.inner(area);
    f.render_widget(block, area);
    render_editor(f, inner, ed, focused);
}

/// Draws the editor, scrolling so the cursor stays visible. Multi-line editors
/// (the description) get markdown highlighting; it keeps every character, so
/// the cursor math is unaffected.
fn render_editor(f: &mut Frame, area: Rect, ed: &TextEditor, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (row, col) = ed.cursor();
    let (h, w) = (area.height as usize, area.width as usize);
    let top = row.saturating_sub(h - 1);
    let left = col.saturating_sub(w - 1);
    let source: Vec<Line> = if ed.is_multiline() {
        markdown::highlight(&ed.text())
    } else {
        ed.lines().iter().map(|l| Line::from(l.as_str())).collect()
    };
    let lines: Vec<Line> = source
        .into_iter()
        .skip(top)
        .take(h)
        .map(|l| slice_chars(l, left, w))
        .collect();
    f.render_widget(Paragraph::new(lines), area);
    if focused {
        f.set_cursor_position(Position::new(
            area.x + (col - left) as u16,
            area.y + (row - top) as u16,
        ));
    }
}

/// The `take` chars of `line` after the first `skip`, keeping their styles.
fn slice_chars(line: Line, skip: usize, take: usize) -> Line {
    let (mut skip, mut take) = (skip, take);
    let mut spans = Vec::new();
    for span in line.spans {
        let n = span.content.chars().count();
        if skip >= n {
            skip -= n;
            continue;
        }
        let part: String = span.content.chars().skip(skip).take(take).collect();
        skip = 0;
        take -= part.chars().count();
        spans.push(Span::styled(part, span.style));
        if take == 0 {
            break;
        }
    }
    Line::from(spans)
}

/// The card editor dialog, and its title and description fields within it.
/// Shared by rendering and mouse hit-testing so the two can't drift apart.
fn item_form_areas(screen: Rect) -> (Rect, (Rect, Rect)) {
    let area = centered(screen, 72, 20);
    let inner = modal_block(String::new()).inner(area);
    let [title, description] =
        Layout::vertical([Constraint::Length(3), Constraint::Min(3)]).areas(inner);
    (area, (title, description))
}

fn render_item_form(f: &mut Frame, app: &App, form: &ItemForm) {
    let col_name = app
        .board
        .iter()
        .find(|c| c.column.id == form.column_id)
        .map_or("", |c| c.column.name.as_str());
    let heading = match form.item_id {
        Some(_) => "Edit item".to_string(),
        None => format!("New item in {col_name}"),
    };
    let (area, (t_area, d_area)) = item_form_areas(f.area());
    f.render_widget(Clear, area);
    f.render_widget(modal_block(heading), area);
    render_field(f, t_area, "Title", &form.title, form.focus == Field::Title);
    render_field(
        f,
        d_area,
        "Description",
        &form.description,
        form.focus == Field::Description,
    );
}

fn render_confirm(f: &mut Frame, confirm: &Confirm) {
    let (title, msg, keys) = match confirm {
        Confirm::DeleteItem { title, .. } => (
            "Delete item",
            format!("Delete '{title}'?"),
            "y = yes, any other key = no",
        ),
        Confirm::DeleteColumn { name, .. } => (
            "Delete column",
            format!("Delete column '{name}'?"),
            "y = yes, any other key = no",
        ),
        Confirm::DiscardItemEdits(_) => (
            "Unsaved changes",
            "Discard your changes to this card?".to_string(),
            "y = discard, any other key = keep editing",
        ),
    };
    let area = centered(f.area(), 50, 5);
    f.render_widget(Clear, area);
    let p = Paragraph::new(vec![Line::from(msg), Line::from(keys).fg(MUTED_FG)])
        .centered()
        .wrap(Wrap { trim: true })
        .block(modal_block(title.to_string()).border_style(Style::new().fg(Color::Red)));
    f.render_widget(p, area);
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{
        Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    use super::*;
    use crate::db::Db;

    /// Renders one frame through the same path as `main` and returns the screen text.
    fn frame(term: &mut Terminal<TestBackend>, app: &mut App) -> String {
        term.draw(|f| draw(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn type_str(app: &mut App, s: &str) {
        s.chars().for_each(|c| key(app, KeyCode::Char(c)));
    }

    fn mouse(app: &mut App, kind: MouseEventKind, (x, y): (u16, u16)) {
        app.handle_event(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }));
    }

    fn card_center(app: &App, title: &str) -> (u16, u16) {
        let (r, ..) = app
            .layout
            .cards
            .iter()
            .find(|(_, c, i)| app.board[*c].items[*i].title == title)
            .copied()
            .expect("card visible");
        (r.x + r.width / 2, r.y + 1)
    }

    #[test]
    fn end_to_end_create_scroll_and_drag_to_offscreen_column() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = App::new(Db::open_in_memory().unwrap()).unwrap();

        // Create two cards through the modal.
        for title in ["alpha", "beta"] {
            key(&mut app, KeyCode::Char('n'));
            type_str(&mut app, title);
            key(&mut app, KeyCode::Enter);
        }
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Backlog (2)"), "{screen}");
        assert!(screen.contains("alpha") && screen.contains("beta"));
        // 100 cols fit 3 of the 4 default columns: "Done" is off-screen.
        assert!(!screen.contains("Done"), "{screen}");
        assert!(
            screen.contains('▶') && screen.contains("cols 1–3 of 4"),
            "{screen}"
        );

        // Drag "alpha" and hold it against the right edge: the board auto-scrolls.
        let start = card_center(&app, "alpha");
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start);
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            (start.0 + 2, start.1),
        );
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), (99, 5));
        for _ in 0..3 {
            app.last_autoscroll = Instant::now() - Duration::from_secs(1);
            app.tick();
            frame(&mut term, &mut app);
        }
        assert_eq!(app.board_scroll, 1);
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Done") && screen.contains('◀'), "{screen}");

        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), (99, 5));
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Done (1)"), "{screen}");
        assert!(screen.contains("Moved to Done"), "{screen}");
        let done = app.board.iter().find(|c| c.column.name == "Done").unwrap();
        assert_eq!(done.items[0].title, "alpha");
    }

    fn details_scroll(app: &App) -> u16 {
        match &app.mode {
            Mode::Modal(Modal::Details { scroll, .. }) => *scroll,
            _ => panic!("details dialog not open"),
        }
    }

    #[test]
    fn card_details_show_scrollable_history() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = App::new(Db::open_in_memory().unwrap()).unwrap();

        key(&mut app, KeyCode::Char('n'));
        type_str(&mut app, "alpha");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('e'));
        key(&mut app, KeyCode::End);
        type_str(&mut app, "!");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('L')); // Backlog → To Do

        // Hidden by default: only a count.
        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("History: 3 entries · press h to show"),
            "{screen}"
        );
        assert!(!screen.contains("Created in"), "{screen}");

        key(&mut app, KeyCode::Char('h'));
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("History ─"), "{screen}");
        assert!(screen.contains("Moved Backlog → To Do"), "{screen}");
        assert!(
            screen.contains("Renamed from “alpha” to “alpha!”"),
            "{screen}"
        );
        assert!(screen.contains("Created in Backlog"), "{screen}");
        assert!(
            screen.contains("h history · j/k PgUp/PgDn scroll"),
            "{screen}"
        );
        // Newest first.
        assert!(screen.find("Moved").unwrap() < screen.find("Created in").unwrap());
        assert_eq!(details_scroll(&app), 0, "short content: nothing to scroll");
        key(&mut app, KeyCode::Esc);

        // Enough moves to overflow the 20-line dialog body.
        for _ in 0..10 {
            key(&mut app, KeyCode::Char('L'));
            key(&mut app, KeyCode::Char('H'));
        }
        // The choice to show history sticks for the session.
        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("History ─") && screen.contains("▼ more"),
            "{screen}"
        );

        key(&mut app, KeyCode::Char('G'));
        let screen = frame(&mut term, &mut app);
        let max = details_scroll(&app);
        assert!(max > 0 && max < u16::MAX, "clamped to content: {max}");
        assert!(
            screen.contains("Created in Backlog") && screen.contains("▲ top"),
            "{screen}"
        );

        // Overshooting doesn't build up: one step back up moves immediately.
        key(&mut app, KeyCode::Char('j'));
        frame(&mut term, &mut app);
        key(&mut app, KeyCode::Char('k'));
        frame(&mut term, &mut app);
        assert_eq!(details_scroll(&app), max - 1);

        mouse(&mut app, MouseEventKind::ScrollUp, (50, 15));
        frame(&mut term, &mut app);
        assert_eq!(details_scroll(&app), max - 4);

        // Hiding it again shrinks the content; the scroll snaps back to fit.
        key(&mut app, KeyCode::Char('h'));
        let screen = frame(&mut term, &mut app);
        assert_eq!(details_scroll(&app), 0);
        assert!(screen.contains("History: 23 entries"), "{screen}");
    }

    fn click(app: &mut App, pos: (u16, u16)) {
        mouse(app, MouseEventKind::Down(MouseButton::Left), pos);
        mouse(app, MouseEventKind::Up(MouseButton::Left), pos);
    }

    fn item_focus(app: &App) -> Field {
        match &app.mode {
            Mode::Modal(Modal::Item(form)) => form.focus,
            _ => panic!("card editor not open"),
        }
    }

    #[test]
    fn clicking_an_editor_field_focuses_it() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = App::new(Db::open_in_memory().unwrap()).unwrap();
        key(&mut app, KeyCode::Char('n'));
        type_str(&mut app, "alpha");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('e'));
        frame(&mut term, &mut app);
        let (title, description) = app.layout.item_fields.expect("field rects cached");
        assert_eq!(item_focus(&app), Field::Title);

        // Click inside the description: it gets the focus, the cursor and the keys.
        click(&mut app, (description.x + 5, description.y + 3));
        assert_eq!(item_focus(&app), Field::Description);
        frame(&mut term, &mut app);
        let cursor = term.get_cursor_position().unwrap();
        assert!(
            description.contains(cursor),
            "{cursor:?} in {description:?}"
        );
        let border = term.backend().buffer()[(description.x, description.y)].fg;
        assert_eq!(border, Color::Yellow, "focused border is highlighted");
        let idle = term.backend().buffer()[(title.x, title.y)].fg;
        assert_eq!(idle, IDLE_BORDER_FG, "unfocused border recedes");
        type_str(&mut app, "notes");

        // A click on the title's border counts too.
        click(&mut app, (title.x, title.y));
        assert_eq!(item_focus(&app), Field::Title);
        type_str(&mut app, "!");

        // Clicking the dialog's own frame changes nothing.
        click(&mut app, (title.x - 1, title.y));
        assert_eq!(item_focus(&app), Field::Title);

        key(&mut app, KeyCode::Enter);
        let item = app.selected_item().unwrap();
        assert_eq!(
            (item.title.as_str(), item.description.as_str()),
            ("alpha!", "notes")
        );
        frame(&mut term, &mut app);
        assert!(
            app.layout.item_fields.is_none(),
            "cleared once the editor closes"
        );
    }

    #[test]
    fn double_click_opens_card_details() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = App::new(Db::open_in_memory().unwrap()).unwrap();
        for title in ["alpha", "beta"] {
            key(&mut app, KeyCode::Char('n'));
            type_str(&mut app, title);
            key(&mut app, KeyCode::Enter);
        }
        frame(&mut term, &mut app);
        let (alpha, beta) = (card_center(&app, "alpha"), card_center(&app, "beta"));

        // A single click only selects.
        click(&mut app, alpha);
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.selected_item().unwrap().title, "alpha");

        // Clicks on two different cards are not a double-click.
        click(&mut app, beta);
        assert!(matches!(app.mode, Mode::Normal));

        // Two clicks too far apart are not either.
        app.last_click = app
            .last_click
            .map(|(id, at)| (id, at - Duration::from_secs(1)));
        click(&mut app, beta);
        assert!(matches!(app.mode, Mode::Normal));

        // A quick second click on the same card opens its details.
        click(&mut app, beta);
        let screen = frame(&mut term, &mut app);
        assert!(
            matches!(app.mode, Mode::Modal(Modal::Details { .. })),
            "{screen}"
        );
        assert!(
            screen.contains("beta") && screen.contains("History"),
            "{screen}"
        );

        // Clicking inside the dialog keeps it open.
        click(&mut app, (50, 15));
        assert!(matches!(app.mode, Mode::Modal(Modal::Details { .. })));
        // Clicking outside it closes it, without selecting the card underneath.
        let dialog = app.layout.details.expect("dialog rect cached");
        assert!(!dialog.contains(Position::new(alpha.0, alpha.1)));
        click(&mut app, alpha);
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.selected_item().unwrap().title, "beta");
        let screen = frame(&mut term, &mut app);
        assert!(app.layout.details.is_none());
        assert!(!screen.contains("History"), "{screen}");

        // A drag in between resets it: click, drag-and-drop, click is no double-click.
        let alpha = card_center(&app, "alpha");
        click(&mut app, alpha);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), alpha);
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            (alpha.0 + 1, alpha.1),
        );
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            (alpha.0 + 1, alpha.1),
        );
        frame(&mut term, &mut app);
        let alpha = card_center(&app, "alpha");
        click(&mut app, alpha);
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn rename_board_shows_in_header_and_persists() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = App::new(Db::open_in_memory().unwrap()).unwrap();
        app.default_name = "board".into();
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.lines().next().unwrap().contains(" board "),
            "{screen}"
        );
        assert_eq!(app.window_title(), "board · scrumboard");
        // The header shows the name in bold yellow.
        let buf = term.backend().buffer();
        assert_eq!((buf[(1, 0)].symbol(), buf[(1, 0)].fg), ("b", Color::Yellow));
        assert!(buf[(1, 0)].modifier.contains(Modifier::BOLD));
        // Its shortcut hint is gray, like the footer's hints.
        let hint_x = buf.area.width - "B rename ".len() as u16;
        assert_eq!(
            (buf[(hint_x, 0)].symbol(), buf[(hint_x, 0)].fg),
            ("B", MUTED_FG)
        );

        key(&mut app, KeyCode::Char('B'));
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Rename board"), "{screen}");
        type_str(&mut app, "  Team Alpha ");
        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.lines().next().unwrap().contains(" Team Alpha "),
            "{screen}"
        );
        assert!(screen.contains("Board renamed to 'Team Alpha'"), "{screen}");
        assert_eq!(app.db.board_name().unwrap().as_deref(), Some("Team Alpha"));
        assert_eq!(app.window_title(), "Team Alpha · scrumboard");

        // Esc leaves the name alone; clearing the field reverts to the default.
        key(&mut app, KeyCode::Char('B'));
        type_str(&mut app, "xyz");
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.display_name(), "Team Alpha");
        key(&mut app, KeyCode::Char('B'));
        for _ in 0.."Team Alpha".len() {
            key(&mut app, KeyCode::Backspace);
        }
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.board_name, None);
        assert_eq!(app.display_name(), "board");
    }

    #[test]
    fn clicking_outside_name_dialogs_cancels_them() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("alpha", "");
        frame(&mut term, &mut app);
        let alpha = card_center(&app, "alpha");
        let column = app.board[0].column.name.clone();
        let board = app.display_name().to_string();

        for open in ['B', 'R'] {
            key(&mut app, KeyCode::Char(open));
            type_str(&mut app, "xyz");
            frame(&mut term, &mut app);
            let dialog = app.layout.name_dialog.expect("dialog rect cached");

            // A click inside (on its field, or its frame) keeps it open.
            click(&mut app, (dialog.x + 2, dialog.y + 2));
            click(&mut app, (dialog.x, dialog.y));
            assert!(matches!(app.mode, Mode::Modal(_)), "{open}");

            // A click outside closes it without saving, and does nothing else.
            assert!(!dialog.contains(Position::new(alpha.0, alpha.1)));
            click(&mut app, alpha);
            assert!(matches!(app.mode, Mode::Normal), "{open}");
            assert!(
                app.last_click.is_none(),
                "not the first half of a double-click"
            );
            let screen = frame(&mut term, &mut app);
            assert!(app.layout.name_dialog.is_none());
            assert!(!screen.contains("xyz"), "{screen}");
        }
        app.reload().unwrap();
        assert_eq!(app.board[0].column.name, column);
        assert_eq!(app.display_name(), board);
    }

    #[test]
    fn overfull_column_scrolls_independently() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let db = Db::open_in_memory().unwrap();
        let todo = db.load_board().unwrap()[1].0.id;
        for i in 0..30 {
            db.create_item(todo, &format!("task {i}"), "").unwrap();
        }
        let mut app = App::new(db).unwrap();
        let screen = frame(&mut term, &mut app);
        // 27 body rows / 2 per card = 13 visible, 17 hidden below.
        assert!(screen.contains("▼ 17 more"), "{screen}");

        // Wheel over To Do scrolls only that column.
        let x = app.layout.column_rect(1).unwrap().x + 5;
        mouse(&mut app, MouseEventKind::ScrollDown, (x, 10));
        mouse(&mut app, MouseEventKind::ScrollDown, (x, 10));
        let screen = frame(&mut term, &mut app);
        assert_eq!(app.board[1].scroll, 2);
        assert_eq!(app.board[0].scroll, 0);
        assert!(
            screen.contains("▲ 2") && screen.contains("▼ 15 more"),
            "{screen}"
        );

        // Keyboard selection pulls the column back so the selection is visible.
        key(&mut app, KeyCode::Char('l'));
        key(&mut app, KeyCode::Char('g'));
        frame(&mut term, &mut app);
        assert_eq!(app.board[1].scroll, 0);
    }

    #[test]
    fn collapsing_a_column_hides_its_cards_and_frees_space() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("secret task", "");
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("▾ Backlog (1)") && screen.contains("secret task"));
        assert!(
            !screen.contains("Done"),
            "only 3 of 4 columns fit: {screen}"
        );

        // `c` collapses the selected column (Backlog) to a narrow strip; the
        // space it gives up lets the off-screen "Done" column fit.
        key(&mut app, KeyCode::Char('c'));
        let screen = frame(&mut term, &mut app);
        assert!(!screen.contains("secret task"), "{screen}");
        assert!(!screen.contains("Backlog ("), "{screen}");
        assert!(
            screen.contains("Done") && !screen.contains("cols "),
            "{screen}"
        );
        assert!(
            screen.contains("Collapsed 'Backlog' (1 card hidden)"),
            "{screen}"
        );
        assert_eq!(
            app.layout.column_rect(0).unwrap().width,
            viewport::COLLAPSED_WIDTH
        );
        // The strip shows the count, then the name top to bottom.
        let strip: String = screen
            .lines()
            .map(|l| l.chars().nth(3).unwrap_or(' '))
            .collect();
        assert!(strip.contains("1 Backlog"), "{strip:?}");

        // Hidden cards can't be opened, edited, deleted or picked up, and new
        // cards can't be added until the column is expanded.
        for k in [
            KeyCode::Enter,
            KeyCode::Char('e'),
            KeyCode::Char('d'),
            KeyCode::Char(' '),
        ] {
            key(&mut app, k);
            assert!(
                matches!(app.mode, Mode::Normal),
                "{k:?} acted on a hidden card"
            );
        }
        key(&mut app, KeyCode::Char('n'));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.as_deref().unwrap().contains("collapsed"));

        // Saved: still collapsed after reloading from the database.
        app.reload().unwrap();
        assert!(app.board[0].column.collapsed);

        key(&mut app, KeyCode::Char('c'));
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("▾ Backlog (1)") && screen.contains("secret task"));
    }

    #[test]
    fn click_marker_toggles_and_cards_drop_into_collapsed_column() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("ship it", "");
        frame(&mut term, &mut app);

        // Click the ▾ in To Do's title: it collapses (and gets selected).
        let todo = app.layout.column_rect(1).unwrap();
        click(&mut app, (todo.x + 2, todo.y));
        assert!(app.board[1].column.collapsed);
        assert_eq!(app.sel_col, 1);
        assert!(
            matches!(app.mode, Mode::Normal),
            "a toggle click is not a pan"
        );
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains('▸'), "{screen}");

        // Drag a card onto the collapsed strip: it goes to the end of the column.
        let start = card_center(&app, "ship it");
        let strip = app.layout.column_rect(1).unwrap();
        let over = (strip.x + 2, strip.y + 8);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), over);
        assert!(matches!(
            app.mode,
            Mode::Dragging(DragState {
                target: Some((1, 0)),
                ..
            })
        ));
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), over);
        assert_eq!(app.board[1].items[0].title, "ship it");
        let screen = frame(&mut term, &mut app);
        assert!(
            !screen.contains("ship it"),
            "hidden in the collapsed column: {screen}"
        );

        // Click the ▸ to expand it again.
        let strip = app.layout.column_rect(1).unwrap();
        click(&mut app, (strip.x + 2, strip.y));
        let screen = frame(&mut term, &mut app);
        assert!(!app.board[1].column.collapsed);
        assert!(
            screen.contains("▾ To Do (1)") && screen.contains("ship it"),
            "{screen}"
        );
    }

    fn board_with_card(title: &str, description: &str) -> App {
        let db = Db::open_in_memory().unwrap();
        let backlog = db.load_board().unwrap()[0].0.id;
        db.create_item(backlog, title, description).unwrap();
        App::new(db).unwrap()
    }

    fn editing(app: &App) -> bool {
        matches!(app.mode, Mode::Modal(Modal::Item(_)))
    }

    fn discard_prompt(app: &App) -> bool {
        matches!(app.mode, Mode::Confirm(Confirm::DiscardItemEdits(_)))
    }

    #[test]
    fn closing_unmodified_card_editor_does_not_ask() {
        let mut app = board_with_card("alpha", "first");
        key(&mut app, KeyCode::Char('e'));
        assert!(editing(&app));
        key(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));

        // An edit that is undone, or only adds whitespace that saving trims,
        // leaves nothing to lose either.
        key(&mut app, KeyCode::Char('e'));
        type_str(&mut app, "x  ");
        key(&mut app, KeyCode::Backspace);
        key(&mut app, KeyCode::Backspace);
        key(&mut app, KeyCode::Backspace);
        type_str(&mut app, "   ");
        key(&mut app, KeyCode::Tab);
        type_str(&mut app, "\t");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn clicking_outside_card_editor_cancels_it() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("alpha", "first");
        frame(&mut term, &mut app);
        let alpha = card_center(&app, "alpha");

        // Unmodified: a click outside just closes it, like Esc, and does not
        // select or start dragging the card underneath.
        key(&mut app, KeyCode::Char('e'));
        frame(&mut term, &mut app);
        let dialog = app.layout.item_editor.expect("dialog rect cached");
        assert!(!dialog.contains(Position::new(alpha.0, alpha.1)));
        click(&mut app, alpha);
        assert!(matches!(app.mode, Mode::Normal));
        assert!(
            app.last_click.is_none(),
            "not the first half of a double-click"
        );

        // Modified: it asks first, with the editor still behind the prompt;
        // clicks while asking do nothing, and declining returns to the edits.
        key(&mut app, KeyCode::Char('e'));
        type_str(&mut app, "!");
        frame(&mut term, &mut app);
        click(&mut app, (0, 0));
        assert!(discard_prompt(&app));
        click(&mut app, (0, 0));
        assert!(discard_prompt(&app));
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("Unsaved changes") && screen.contains("alpha!"),
            "{screen}"
        );
        key(&mut app, KeyCode::Char('n'));
        let Mode::Modal(Modal::Item(form)) = &app.mode else {
            panic!("editor not reopened");
        };
        assert_eq!(form.title.text(), "alpha!");

        // Confirming discards the edits.
        frame(&mut term, &mut app);
        click(&mut app, (0, 0));
        key(&mut app, KeyCode::Char('y'));
        assert!(matches!(app.mode, Mode::Normal));
        app.reload().unwrap();
        assert_eq!(app.selected_item().unwrap().title, "alpha");
    }

    #[test]
    fn closing_modified_card_editor_asks_to_discard() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("alpha", "first");
        key(&mut app, KeyCode::Char('e'));
        key(&mut app, KeyCode::Tab);
        type_str(&mut app, " line");

        // Esc asks, with the editor still shown behind the prompt.
        key(&mut app, KeyCode::Esc);
        assert!(discard_prompt(&app));
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Unsaved changes"), "{screen}");
        assert!(screen.contains("first line"), "{screen}");
        assert!(screen.contains("y discard changes"), "{screen}");

        // Any key other than y goes back to the editor, edits and focus intact.
        key(&mut app, KeyCode::Esc);
        let Mode::Modal(Modal::Item(form)) = &app.mode else {
            panic!("editor not reopened");
        };
        assert_eq!(form.description.text(), "first line");
        assert_eq!(form.focus, Field::Description);
        type_str(&mut app, "!");

        // y discards: the card is unchanged.
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('y'));
        assert!(matches!(app.mode, Mode::Normal));
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Changes discarded"), "{screen}");
        app.reload().unwrap();
        let item = app.selected_item().unwrap();
        assert_eq!(
            (item.title.as_str(), item.description.as_str()),
            ("alpha", "first")
        );
        assert_eq!(
            app.db.item_history(item.id).unwrap().len(),
            1,
            "only 'created'"
        );
    }

    #[test]
    fn closing_new_card_with_text_asks_to_discard() {
        let mut app = App::new(Db::open_in_memory().unwrap()).unwrap();
        // Nothing typed yet: closes straight away.
        key(&mut app, KeyCode::Char('n'));
        key(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));

        key(&mut app, KeyCode::Char('n'));
        type_str(&mut app, "draft");
        key(&mut app, KeyCode::Esc);
        assert!(discard_prompt(&app));
        key(&mut app, KeyCode::Char('Y'));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.board.iter().all(|c| c.items.is_empty()));
    }

    #[test]
    fn saving_modified_card_does_not_ask() {
        let mut app = board_with_card("alpha", "");
        key(&mut app, KeyCode::Char('e'));
        type_str(&mut app, "2");
        key(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.selected_item().unwrap().title, "alpha2");
    }

    /// WCAG relative-luminance contrast ratio between two xterm grayscale-ramp
    /// colors (indices 232..=255, level 8 + 10·n).
    fn gray_contrast(a: Color, b: Color) -> f64 {
        let lum = |c: Color| {
            let Color::Indexed(i @ 232..=255) = c else {
                panic!("{c:?} is not on the grayscale ramp");
            };
            let s = f64::from(8 + 10 * (i - 232)) / 255.0;
            let lin = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            lin + 0.05
        };
        let (la, lb) = (lum(a), lum(b));
        la.max(lb) / la.min(lb)
    }

    #[test]
    fn card_descriptions_are_readable_on_highlighted_backgrounds() {
        for (bg, fg) in [(HOVER_BG, HOVER_DESC_FG), (ACTIVE_BG, ACTIVE_DESC_FG)] {
            let ratio = gray_contrast(bg, fg);
            assert!(ratio >= 4.5, "{fg:?} on {bg:?} is only {ratio:.2}:1");
        }

        // The selected card's description is drawn in the lifted color.
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("alpha", "some details");
        frame(&mut term, &mut app);
        let (r, ..) = app.layout.cards[0];
        let cell = &term.backend().buffer()[(r.x + 3, r.y + 1)];
        assert_eq!(cell.symbol(), "s");
        assert_eq!((cell.fg, cell.bg), (ACTIVE_DESC_FG, ACTIVE_BG));
    }

    #[test]
    fn column_titles_and_key_hints_are_readable() {
        // Against #1c1c1c, a typical dark-theme background (black is easier).
        let dark_bg = Color::Indexed(234);
        for fg in [MUTED_FG, COLUMN_TITLE_FG] {
            let ratio = gray_contrast(dark_bg, fg);
            assert!(ratio >= 4.5, "{fg:?} on {dark_bg:?} is only {ratio:.2}:1");
        }

        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("alpha", "");
        frame(&mut term, &mut app);
        let buf = term.backend().buffer().clone();

        // An unfocused column: dim border, readable title.
        let (r, c) = app.layout.columns[1];
        assert_ne!(c, app.sel_col);
        let name = app.board[c].column.name.chars().next().unwrap();
        let title = &buf[(r.x + 4, r.y)]; // after "╭ ▾ "
        assert_eq!(title.symbol(), name.to_string());
        assert_eq!(title.fg, COLUMN_TITLE_FG);
        assert_eq!(buf[(r.x, r.y)].fg, IDLE_BORDER_FG);

        // The footer's key hints.
        let hint = &buf[(0, buf.area.height - 1)];
        assert_eq!(hint.symbol(), "q");
        assert_eq!(hint.fg, MUTED_FG);

        // The details dialog's labels and placeholders.
        key(&mut app, KeyCode::Enter);
        frame(&mut term, &mut app);
        let buf = term.backend().buffer();
        for label in ["Column:", "Created:", "(no description)", "History:"] {
            let (x, y) = find_text(buf, label).unwrap_or_else(|| panic!("{label} not shown"));
            assert_eq!(buf[(x, y)].fg, MUTED_FG, "{label}");
        }
    }

    /// Top-left cell of the first occurrence of `text` on screen.
    fn find_text(buf: &ratatui::buffer::Buffer, text: &str) -> Option<(u16, u16)> {
        let w = buf.area.width;
        (0..buf.area.height).find_map(|y| {
            let row: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
            let col = row.find(text)?;
            Some((row[..col].chars().count() as u16, y))
        })
    }

    #[test]
    fn hovering_a_card_highlights_it() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let db = Db::open_in_memory().unwrap();
        let backlog = db.load_board().unwrap()[0].0.id;
        db.create_item(backlog, "alpha", "").unwrap();
        db.create_item(backlog, "beta", "").unwrap();
        let mut app = App::new(db).unwrap();
        frame(&mut term, &mut app);
        let (alpha, beta) = (card_center(&app, "alpha"), card_center(&app, "beta"));
        // A cell in the card's title row, past the accent bar.
        let bg = |term: &Terminal<TestBackend>, (x, y): (u16, u16)| {
            term.backend().buffer()[(x, y - 1)].bg
        };

        // Nothing hovered yet.
        assert_eq!(bg(&term, beta), Color::Reset);

        // Hovering beta (not selected) highlights it.
        mouse(&mut app, MouseEventKind::Moved, beta);
        frame(&mut term, &mut app);
        assert_eq!(bg(&term, beta), HOVER_BG);

        // Hovering the selected card keeps the selected style.
        mouse(&mut app, MouseEventKind::Moved, alpha);
        frame(&mut term, &mut app);
        assert_eq!(bg(&term, alpha), ACTIVE_BG);
        assert_eq!(bg(&term, beta), Color::Reset);

        // Any key press clears the hover.
        mouse(&mut app, MouseEventKind::Moved, beta);
        key(&mut app, KeyCode::Char('l'));
        frame(&mut term, &mut app);
        assert_eq!(bg(&term, beta), Color::Reset);

        // No hover highlight while a dialog is open.
        key(&mut app, KeyCode::Char('h'));
        key(&mut app, KeyCode::Char('n'));
        assert!(editing(&app));
        mouse(&mut app, MouseEventKind::Moved, beta);
        frame(&mut term, &mut app);
        assert!(
            app.layout
                .cards
                .iter()
                .all(|&(r, _, _)| { term.backend().buffer()[(r.x + 2, r.y)].bg != HOVER_BG })
        );
    }

    /// (x, y) of the first cell where `needle` starts on screen.
    fn find(screen: &str, needle: &str) -> (u16, u16) {
        screen
            .lines()
            .enumerate()
            .find_map(|(y, row)| {
                let b = row.find(needle)?;
                Some((row[..b].chars().count() as u16, y as u16))
            })
            .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{screen}"))
    }

    #[test]
    fn markdown_descriptions_are_summarised_rendered_and_highlighted() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = board_with_card("alpha", "## Repro\n\n- [ ] run **make**\n- see `log`");

        // Card face: the first rendered line, markers stripped.
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("  Repro") && !screen.contains("##"),
            "{screen}"
        );

        // Details view: rendered, no markers.
        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("☐ run make") && screen.contains("• see log"),
            "{screen}"
        );
        assert!(!screen.contains("**") && !screen.contains('`'), "{screen}");
        let at = find(&screen, "make");
        let cell = &term.backend().buffer()[at];
        assert!(cell.modifier.contains(Modifier::BOLD), "{cell:?}");
        key(&mut app, KeyCode::Esc);

        // Editor: the source as typed, with markers dimmed and content styled.
        key(&mut app, KeyCode::Char('e'));
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("- [ ] run **make**") && screen.contains("- see `log`"),
            "{screen}"
        );
        let buf = term.backend().buffer();
        assert_eq!(buf[find(&screen, "**make")].fg, MUTED_FG);
        let (x, y) = find(&screen, "make**");
        assert!(buf[(x, y)].modifier.contains(Modifier::BOLD));
        let (x, y) = find(&screen, "`log`");
        assert_eq!(buf[(x + 1, y)].fg, Color::Green);
    }

    /// Backlog: "Fix login bug", "Add CSV export" (description mentions
    /// reports). Done (collapsed): "Login page copy".
    fn search_board() -> App {
        let db = Db::open_in_memory().unwrap();
        let cols: Vec<i64> = db.load_board().unwrap().iter().map(|c| c.0.id).collect();
        db.create_item(cols[0], "Fix login bug", "").unwrap();
        db.create_item(cols[0], "Add CSV export", "For the **reports** page")
            .unwrap();
        db.create_item(cols[3], "Login page copy", "").unwrap();
        db.set_column_collapsed(cols[3], true).unwrap();
        App::new(db).unwrap()
    }

    /// The search window's result rows as text (the board behind it also
    /// shows card titles, so look only inside the list).
    fn result_rows(term: &Terminal<TestBackend>, app: &App) -> Vec<String> {
        let (_, list) = app.layout.search.expect("search window drawn");
        let buf = term.backend().buffer();
        (list.y..list.bottom())
            .map(|y| {
                (list.x..list.right())
                    .map(|x| buf[(x, y)].symbol())
                    .collect()
            })
            .collect()
    }

    fn searching(app: &App) -> bool {
        matches!(app.mode, Mode::Modal(Modal::Search { .. }))
    }

    fn selected_title(app: &App) -> &str {
        &app.selected_item().expect("a card is selected").title
    }

    #[test]
    fn search_window_lists_matches_and_jumps_to_one() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = search_board();

        key(&mut app, KeyCode::Char('/'));
        let screen = frame(&mut term, &mut app);
        assert!(searching(&app));
        assert!(
            screen.contains("Search cards") && screen.contains("3 of 3"),
            "{screen}"
        );

        // Best match first; the collapsed column is searched too and marked ▸.
        type_str(&mut app, "login");
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("2 of 3"), "{screen}");
        let rows = result_rows(&term, &app);
        assert!(rows[0].starts_with("▌ Fix login bug"), "{rows:?}");
        assert!(rows[1].starts_with("  Login page copy"), "{rows:?}");
        assert!(rows[1].trim_end().ends_with("▸ Done"), "{rows:?}");
        // The matched letters are underlined, the rest of the title isn't.
        let (_, list) = app.layout.search.unwrap();
        let buf = term.backend().buffer();
        let underlined = |x: u16| {
            buf[(list.x + 2 + x, list.y)]
                .modifier
                .contains(Modifier::UNDERLINED)
        };
        assert!((4..9).all(underlined) && !underlined(0) && !underlined(9));

        // Enter on the second result expands its collapsed column (saved).
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(selected_title(&app), "Login page copy");
        assert!(!app.board[3].column.collapsed);
        assert!(!app.db.load_board().unwrap()[3].0.collapsed);
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Expanded 'Done'"), "{screen}");
    }

    #[test]
    fn search_matches_descriptions_and_handles_no_results() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = search_board();
        key(&mut app, KeyCode::Char('/'));
        type_str(&mut app, "reports");
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("Add CSV export  For the reports page"),
            "{screen}"
        );

        type_str(&mut app, "zzz");
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("No cards match") && screen.contains("0 of 3"));
        key(&mut app, KeyCode::Enter); // nothing to go to: stays open
        assert!(searching(&app));
        key(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn search_typing_resets_and_clamps_the_selection() {
        let mut app = search_board();
        key(&mut app, KeyCode::Char('/'));
        for _ in 0..5 {
            key(&mut app, KeyCode::Down);
        }
        let sel = |app: &App| match &app.mode {
            Mode::Modal(Modal::Search { sel, .. }) => *sel,
            _ => panic!("search not open"),
        };
        assert_eq!(sel(&app), 2, "clamped to the last of 3 results");
        // j and k are typed, not used to move.
        type_str(&mut app, "k");
        assert_eq!(sel(&app), 0);
        let Mode::Modal(Modal::Search { query, .. }) = &app.mode else {
            unreachable!()
        };
        assert_eq!(query.text(), "k");
    }

    #[test]
    fn search_click_goes_to_a_result_and_outside_closes() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = search_board();
        key(&mut app, KeyCode::Char('/'));
        type_str(&mut app, "csv");
        frame(&mut term, &mut app);
        let (_, list) = app.layout.search.unwrap();
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            (list.x + 3, list.y),
        );
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(selected_title(&app), "Add CSV export");

        key(&mut app, KeyCode::Char('/'));
        frame(&mut term, &mut app);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), (0, 1));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(selected_title(&app), "Add CSV export", "unchanged");
    }

    #[test]
    fn search_list_scrolls_to_keep_the_selection_visible() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let db = Db::open_in_memory().unwrap();
        let col = db.load_board().unwrap()[0].0.id;
        for i in 0..40 {
            db.create_item(col, &format!("card {i:02}"), "").unwrap();
        }
        let mut app = App::new(db).unwrap();
        key(&mut app, KeyCode::Char('/'));
        key(&mut app, KeyCode::PageDown);
        key(&mut app, KeyCode::PageDown);
        frame(&mut term, &mut app);
        let rows = result_rows(&term, &app);
        assert!(rows.last().unwrap().starts_with("▌ card 20"), "{rows:?}");
        assert!(rows[0].starts_with("  card 06"), "{rows:?}");
    }

    /// Backlog: "fix login", "write docs", "login copy". To Do: "deploy",
    /// "login audit". In Progress: "refactor db".
    fn filter_board() -> App {
        let db = Db::open_in_memory().unwrap();
        let cols: Vec<i64> = db.load_board().unwrap().iter().map(|c| c.0.id).collect();
        for t in ["fix login", "write docs", "login copy"] {
            db.create_item(cols[0], t, "").unwrap();
        }
        for t in ["deploy", "login audit"] {
            db.create_item(cols[1], t, "").unwrap();
        }
        db.create_item(cols[2], "refactor db", "").unwrap();
        App::new(db).unwrap()
    }

    /// Titles in column `c`, in saved order (hidden cards included).
    fn saved_titles(app: &App, c: usize) -> Vec<String> {
        let board = app.db.load_board().unwrap();
        board[c].1.iter().map(|i| i.title.clone()).collect()
    }

    fn apply_filter(app: &mut App, text: &str) {
        key(app, KeyCode::Char('f'));
        type_str(app, text);
        key(app, KeyCode::Enter);
    }

    #[test]
    fn filter_hides_cards_as_you_type() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = filter_board();
        key(&mut app, KeyCode::Char('f'));
        type_str(&mut app, "login");
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("Filter: login"), "{screen}");
        assert!(screen.contains("3 of 6 cards"), "{screen}");
        assert!(
            !screen.contains("write docs") && !screen.contains("deploy"),
            "{screen}"
        );
        assert!(screen.contains("Backlog (2/3)") && screen.contains("To Do (1/2)"));
        assert!(screen.contains("In Progress (0/1)") && screen.contains("(no matches)"));

        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        let header = screen.lines().next().unwrap();
        assert!(
            header.contains(" filter  login 3 of 6 · F clear"),
            "{header}"
        );
        assert!(screen.contains("Showing 3 of 6 cards"), "{screen}");

        // Editing it starts from the current filter; Esc goes back to it.
        key(&mut app, KeyCode::Char('f'));
        key(&mut app, KeyCode::Backspace);
        key(&mut app, KeyCode::Backspace);
        assert_eq!(app.filter, "log", "filters as you type");
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.filter, "login");

        // F clears it; so does Esc on the board.
        key(&mut app, KeyCode::Char('F'));
        let screen = frame(&mut term, &mut app);
        assert!(
            !app.filtering() && screen.contains("write docs"),
            "{screen}"
        );
        assert!(screen.contains("Backlog (3)") && !screen.contains("filter "));
        apply_filter(&mut app, "login");
        key(&mut app, KeyCode::Esc);
        assert!(!app.filtering());
    }

    #[test]
    fn filter_navigation_skips_hidden_cards() {
        let mut app = filter_board();
        key(&mut app, KeyCode::Char('j')); // "write docs"
        apply_filter(&mut app, "login");
        assert_eq!(
            selected_title(&app),
            "login copy",
            "moved off the hidden card"
        );
        key(&mut app, KeyCode::Char('k'));
        assert_eq!(selected_title(&app), "fix login");
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('l')); // second shown row → To Do's only card
        assert_eq!(selected_title(&app), "login audit");
        key(&mut app, KeyCode::Char('l'));
        assert!(app.selected_item().is_none(), "In Progress shows no cards");
        key(&mut app, KeyCode::Char('e'));
        assert!(matches!(app.mode, Mode::Normal), "nothing to edit");
    }

    #[test]
    fn filter_keyboard_moves_keep_hidden_cards_in_place() {
        let mut app = filter_board();
        apply_filter(&mut app, "login");
        // Grab "fix login" and move it below "login copy", over the hidden
        // "write docs".
        key(&mut app, KeyCode::Char(' '));
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('j')); // already last shown: no-op
        key(&mut app, KeyCode::Char(' '));
        assert_eq!(
            saved_titles(&app, 0),
            ["write docs", "login copy", "fix login"]
        );
        assert_eq!(selected_title(&app), "fix login");

        // L puts it at the same shown position in To Do: after "login audit",
        // the only shown card there, not between it and the hidden "deploy".
        key(&mut app, KeyCode::Char('L'));
        assert_eq!(
            saved_titles(&app, 1),
            ["deploy", "login audit", "fix login"]
        );
        assert_eq!(selected_title(&app), "fix login");
    }

    #[test]
    fn filter_mouse_drop_into_column_with_no_matches_goes_to_its_end() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = filter_board();
        apply_filter(&mut app, "login");
        frame(&mut term, &mut app);
        let start = card_center(&app, "fix login");
        let target = app.layout.column_rect(2).unwrap();
        let to = (target.x + 5, target.y + 3);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), to);
        assert_eq!(saved_titles(&app, 2), ["refactor db", "fix login"]);
        let screen = frame(&mut term, &mut app);
        assert!(screen.contains("In Progress (1/2)"), "{screen}");
    }

    #[test]
    fn filter_reports_a_card_edited_out_of_view() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = filter_board();
        apply_filter(&mut app, "login");
        key(&mut app, KeyCode::Char('e'));
        for _ in 0.."fix login".len() {
            key(&mut app, KeyCode::Backspace);
        }
        type_str(&mut app, "fix auth");
        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("'fix auth' doesn't match the filter, so it's hidden"),
            "{screen}"
        );
        assert_eq!(selected_title(&app), "login copy");

        // The search window still finds it, and going there clears the filter.
        key(&mut app, KeyCode::Char('/'));
        type_str(&mut app, "auth");
        key(&mut app, KeyCode::Enter);
        assert!(!app.filtering());
        assert_eq!(selected_title(&app), "fix auth");
    }

    #[test]
    fn filter_query_syntax_uses_columns_history_and_reports_errors() {
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = filter_board();
        // Move "login audit" to In Progress: it now has a move in its history.
        key(&mut app, KeyCode::Char('l'));
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('L'));
        apply_filter(&mut app, "moved:<1h");
        assert_eq!(app.shown_count(), (1, 6));
        assert_eq!(selected_title(&app), "login audit");

        key(&mut app, KeyCode::Char('F'));
        apply_filter(&mut app, r#"login -col:"to do" -copy"#);
        let screen = frame(&mut term, &mut app);
        assert_eq!(app.shown_count(), (2, 6), "{screen}");
        assert!(screen.contains("fix login") && screen.contains("login audit"));

        // A value it can't read is shown in red while typing, and left out.
        key(&mut app, KeyCode::Char('F'));
        key(&mut app, KeyCode::Char('f'));
        type_str(&mut app, "login updated:7d");
        let screen = frame(&mut term, &mut app);
        let footer = screen.lines().last().unwrap();
        assert!(footer.contains("updated:7d? Try updated:<7d"), "{footer}");
        let (x, y) = find_text(term.backend().buffer(), "updated:7d?").unwrap();
        assert_eq!(term.backend().buffer()[(x, y)].fg, Color::Red);
        assert_eq!(app.shown_count(), (3, 6), "just `login`");
        key(&mut app, KeyCode::Enter);
        let screen = frame(&mut term, &mut app);
        assert!(
            screen.contains("Left out of the filter: updated:7d?"),
            "{screen}"
        );
    }
}
