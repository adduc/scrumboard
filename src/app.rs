//! Application state. Event handling lives in `input.rs`; rendering in `ui.rs`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::layout::{Position, Rect};

use crate::db::Db;
use crate::editor::TextEditor;
use crate::model::{Column, Item, ItemEvent};
use crate::search::{self, Query};
use crate::viewport;

/// Minimum time between auto-scroll steps while a card is held at an edge.
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(150);
/// Horizontal edge zone (cells) that scrolls the board while dragging.
const H_EDGE: u16 = 3;
/// Vertical edge zone (rows) that scrolls a column while dragging.
const V_EDGE: u16 = 2;
/// Two clicks on the same card within this interval count as a double-click.
pub(crate) const DOUBLE_CLICK: Duration = Duration::from_millis(400);

pub struct ColumnView {
    pub column: Column,
    /// Every card in the column, in saved order, whether the filter shows it or not.
    pub items: Vec<Item>,
    /// Indices into `items` of the cards the filter shows, ascending (all of
    /// them when no filter is set). Rebuilt by `App::refilter` whenever
    /// `items` or the filter changes.
    pub visible: Vec<usize>,
    /// First shown card, as a position in `visible`; each column scrolls
    /// independently.
    pub scroll: usize,
}

impl ColumnView {
    /// Position of card `idx` among the shown cards; `None` if hidden.
    pub fn row_of(&self, idx: usize) -> Option<usize> {
        self.visible.binary_search(&idx).ok()
    }

    /// Where in `items` a card goes to be shown at position `row`: just
    /// before the card shown there, else just after the last shown card.
    /// Hidden cards keep their places around it.
    pub fn slot_for_row(&self, row: usize) -> usize {
        match self.visible.get(row) {
            Some(&i) => i,
            None => self.visible.last().map_or(self.items.len(), |&i| i + 1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragState {
    pub item_id: i64,
    /// (column, index) the card was picked up from.
    pub origin: (usize, usize),
    pub cursor: (u16, u16),
    /// Where inside the card the mouse grabbed it, so the ghost doesn't jump.
    pub grab_offset: (u16, u16),
    /// (column, insertion slot) — slot counts positions *including* the dragged card.
    pub target: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Description,
}

/// The card editor's state: the fields being edited, plus the text they held
/// when the editor opened so unsaved changes can be detected.
pub struct ItemForm {
    /// `None` for a new card.
    pub item_id: Option<i64>,
    pub column_id: i64,
    pub title: TextEditor,
    pub description: TextEditor,
    pub focus: Field,
    initial_title: String,
    initial_description: String,
}

impl ItemForm {
    pub fn new(item_id: Option<i64>, column_id: i64, title: &str, description: &str) -> Self {
        Self {
            item_id,
            column_id,
            title: TextEditor::new(title, false),
            description: TextEditor::new(description, true),
            focus: Field::Title,
            initial_title: title.to_string(),
            initial_description: description.to_string(),
        }
    }

    /// The title and description as they would be saved.
    pub fn values(&self) -> (String, String) {
        (
            self.title.text().trim().to_string(),
            self.description.text().trim_end().to_string(),
        )
    }

    /// Whether saving would change anything. Compares the values as they
    /// would be saved, so whitespace that saving trims doesn't count.
    pub fn is_modified(&self) -> bool {
        self.values()
            != (
                self.initial_title.trim().to_string(),
                self.initial_description.trim_end().to_string(),
            )
    }
}

pub enum Modal {
    Item(ItemForm),
    Column {
        column_id: Option<i64>,
        name: TextEditor,
    },
    BoardName {
        name: TextEditor,
    },
    Details {
        item_id: i64,
        /// Loaded once when the dialog opens (the screen redraws every 50 ms).
        history: Vec<ItemEvent>,
        /// First visible line; clamped to the content height on every frame.
        scroll: u16,
    },
    /// The search window (`/`). Results are recomputed from the board and
    /// `query` whenever needed, so they can't go stale.
    Search {
        query: TextEditor,
        /// Index of the highlighted result.
        sel: usize,
        /// First result shown; adjusted every frame to keep `sel` in view.
        scroll: usize,
    },
    /// Typing a filter (`f`) in the footer. The board is filtered as it's
    /// typed; `previous` is the filter to go back to on Esc.
    Filter {
        query: TextEditor,
        previous: String,
    },
}

pub enum Confirm {
    DeleteItem {
        id: i64,
        title: String,
    },
    DeleteColumn {
        id: i64,
        name: String,
    },
    /// Closing the card editor with unsaved changes. Holds the form so that
    /// declining returns to it exactly as it was.
    DiscardItemEdits(ItemForm),
}

pub enum Mode {
    Normal,
    /// Keyboard drag: the card is moved in the in-memory board until dropped.
    Grab {
        item_id: i64,
        origin: (usize, usize),
    },
    /// Mouse drag: the board is untouched until release.
    Dragging(DragState),
    /// Mouse drag on empty space slides the board horizontally.
    Panning {
        anchor_x: u16,
        start_scroll: usize,
    },
    Modal(Modal),
    Confirm(Confirm),
}

/// A left-button press that may turn into a drag or pan once the mouse moves.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PressTarget {
    Card {
        col: usize,
        idx: usize,
        offset: (u16, u16),
    },
    Board,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Press {
    pub pos: (u16, u16),
    pub target: PressTarget,
}

/// Screen geometry from the last rendered frame, used for mouse hit-testing.
#[derive(Debug, Default, Clone)]
pub struct LayoutCache {
    /// Whole board area, including the scroll-indicator gutters.
    pub area: Rect,
    /// (rect, column index) for each visible column, left to right.
    pub columns: Vec<(Rect, usize)>,
    /// (rect, column index) for each visible column's collapse / expand
    /// marker (`▾` / `▸` in its title).
    pub toggles: Vec<(Rect, usize)>,
    /// (rect, column index, item index) for each visible card.
    pub cards: Vec<(Rect, usize, usize)>,
    pub visible_cards: usize,
    pub col_width: u16,
    /// The card details dialog, while it is open.
    pub details: Option<Rect>,
    /// The column / board name dialog, while it is open.
    pub name_dialog: Option<Rect>,
    /// The card editor dialog, while it is open.
    pub item_editor: Option<Rect>,
    /// The card editor's title and description fields (borders included),
    /// while it is open.
    pub item_fields: Option<(Rect, Rect)>,
    /// The search window and its result list, while it is open.
    pub search: Option<(Rect, Rect)>,
}

impl LayoutCache {
    pub fn column_at(&self, x: u16) -> Option<usize> {
        self.columns
            .iter()
            .find(|(r, _)| x >= r.x && x < r.right())
            .map(|&(_, c)| c)
    }

    /// Like `column_at`, but positions left/right of all columns (the gutters,
    /// or beyond) snap to the first/last visible column. Used while dragging.
    pub fn drop_column_at(&self, x: u16) -> Option<usize> {
        let (first, last) = (self.columns.first()?, self.columns.last()?);
        if x < first.0.x {
            Some(first.1)
        } else if x >= last.0.right() {
            Some(last.1)
        } else {
            self.column_at(x)
        }
    }

    pub fn column_rect(&self, col: usize) -> Option<Rect> {
        self.columns
            .iter()
            .find(|&&(_, c)| c == col)
            .map(|&(r, _)| r)
    }

    /// Width available for columns: the board minus its scroll gutters.
    pub fn columns_width(&self) -> u16 {
        self.area.width.saturating_sub(2 * viewport::GUTTER)
    }

    pub fn toggle_at(&self, x: u16, y: u16) -> Option<usize> {
        self.toggles
            .iter()
            .find(|(r, _)| r.contains(Position::new(x, y)))
            .map(|&(_, c)| c)
    }

    pub fn card_at(&self, x: u16, y: u16) -> Option<(Rect, usize, usize)> {
        self.cards
            .iter()
            .find(|(r, _, _)| r.contains(Position::new(x, y)))
            .copied()
    }

    /// Insertion slot in `col` for a cursor at row `y`: before the first
    /// visible card whose vertical midpoint is below the cursor. `fallback`
    /// is the slot when the column shows no cards.
    pub fn insertion_index(&self, col: usize, y: u16, fallback: usize) -> usize {
        let mut last = None;
        for &(r, c, i) in &self.cards {
            if c != col {
                continue;
            }
            if y < r.y + r.height / 2 {
                return i;
            }
            last = Some(i);
        }
        last.map_or(fallback, |i| i + 1)
    }
}

pub struct App {
    pub db: Db,
    /// The name saved in the database, if any.
    pub board_name: Option<String>,
    /// Shown when no name is saved (`main` sets it to the database file's stem).
    pub default_name: String,
    pub board: Vec<ColumnView>,
    /// The board filter (`f`), trimmed; empty for none. Only cards matching
    /// it are shown. Kept for the session, not saved.
    pub filter: String,
    /// Index of the leftmost visible column.
    pub board_scroll: usize,
    pub sel_col: usize,
    pub sel_item: usize,
    pub mode: Mode,
    pub status: Option<String>,
    /// Whether the card details dialog lists the card's history. Toggled with
    /// `h` there; remembered for the rest of the session.
    pub show_history: bool,
    pub layout: LayoutCache,
    pub should_quit: bool,
    pub(crate) press: Option<Press>,
    /// Set by keyboard navigation: scroll so the selection is visible on the next frame.
    pub(crate) follow: bool,
    pub(crate) last_autoscroll: Instant,
    /// The last plain click (no drag) on a card: its id and when it was
    /// released. Terminals report no double-clicks, so we detect them here.
    pub(crate) last_click: Option<(i64, Instant)>,
    /// Last known mouse position, for the hover highlight. Resolved against the
    /// layout at draw time, so wheel-scrolling under a still pointer highlights
    /// whichever card is now beneath it. Cleared by any key press.
    pub hover: Option<(u16, u16)>,
}

impl App {
    pub fn new(db: Db) -> Result<Self> {
        let mut app = Self {
            board_name: db.board_name()?,
            db,
            default_name: "scrumboard".into(),
            board: Vec::new(),
            filter: String::new(),
            board_scroll: 0,
            sel_col: 0,
            sel_item: 0,
            mode: Mode::Normal,
            status: None,
            show_history: false,
            layout: LayoutCache::default(),
            should_quit: false,
            press: None,
            follow: true,
            last_autoscroll: Instant::now(),
            last_click: None,
            hover: None,
        };
        app.reload()?;
        Ok(app)
    }

    /// Re-reads the board from SQLite, preserving per-column scroll offsets.
    pub fn reload(&mut self) -> Result<()> {
        let scrolls: HashMap<i64, usize> =
            self.board.iter().map(|c| (c.column.id, c.scroll)).collect();
        self.board = self
            .db
            .load_board()?
            .into_iter()
            .map(|(column, items)| {
                let scroll = scrolls.get(&column.id).copied().unwrap_or(0);
                ColumnView {
                    column,
                    items,
                    visible: Vec::new(),
                    scroll,
                }
            })
            .collect();
        self.refilter();
        self.clamp_selection();
        Ok(())
    }

    /// Whether a filter is hiding cards that don't match it.
    pub fn filtering(&self) -> bool {
        !self.filter.is_empty()
    }

    /// Rebuilds every column's `visible` list from the filter.
    pub(crate) fn refilter(&mut self) {
        let (query, now) = (Query::new(&self.filter), search::now());
        for col in &mut self.board {
            let name = &col.column.name;
            col.visible = (0..col.items.len())
                .filter(|&i| query.is_empty() || query.matches(&col.items[i], name, now))
                .collect();
        }
    }

    /// Sets the filter (empty clears it). The selection stays on its card
    /// if that is still shown, else moves to the nearest shown card.
    pub(crate) fn set_filter(&mut self, text: &str) {
        self.filter = text.trim().to_string();
        self.refilter();
        self.clamp_selection();
        self.follow = true;
    }

    /// (cards shown, cards in all), across the board.
    pub fn shown_count(&self) -> (usize, usize) {
        self.board
            .iter()
            .fold((0, 0), |(s, t), c| (s + c.visible.len(), t + c.items.len()))
    }

    /// The board's saved name, or the default when none is set.
    pub fn display_name(&self) -> &str {
        self.board_name.as_deref().unwrap_or(&self.default_name)
    }

    /// Text for the terminal window / tab title.
    pub fn window_title(&self) -> String {
        format!("{} · scrumboard", self.display_name())
    }

    /// Keeps the selection on a shown card: if the selected card is hidden by
    /// the filter (or gone), the next shown card below it, else the last.
    pub(crate) fn clamp_selection(&mut self) {
        if self.board.is_empty() {
            (self.sel_col, self.sel_item) = (0, 0);
            return;
        }
        self.sel_col = self.sel_col.min(self.board.len() - 1);
        let col = &self.board[self.sel_col];
        if col.row_of(self.sel_item).is_none() {
            let next = col.visible.iter().find(|&&i| i >= self.sel_item);
            self.sel_item = next.or(col.visible.last()).copied().unwrap_or(0);
        }
    }

    /// Selects the card shown at position `row` of the current column (or
    /// the last shown card, if there are fewer).
    pub(crate) fn select_row(&mut self, row: usize) {
        if let Some(col) = self.board.get(self.sel_col)
            && let Some(last) = col.visible.len().checked_sub(1)
        {
            self.sel_item = col.visible[row.min(last)];
        }
    }

    /// Position of the selected card among its column's shown cards.
    pub(crate) fn sel_row(&self) -> usize {
        self.current_column()
            .and_then(|c| c.row_of(self.sel_item))
            .unwrap_or(0)
    }

    pub fn current_column(&self) -> Option<&ColumnView> {
        self.board.get(self.sel_col)
    }

    /// The selected card. `None` in a collapsed column, or when the filter
    /// shows no card in the column: nothing there can be opened, edited,
    /// deleted or picked up.
    pub fn selected_item(&self) -> Option<&Item> {
        let col = self.current_column().filter(|c| !c.column.collapsed)?;
        col.row_of(self.sel_item)?;
        col.items.get(self.sel_item)
    }

    /// The width each column takes on the board, left to right.
    pub fn col_widths(&self) -> Vec<u16> {
        self.board
            .iter()
            .map(|c| viewport::col_width(c.column.collapsed))
            .collect()
    }

    pub fn find_item(&self, id: i64) -> Option<(usize, usize)> {
        self.board
            .iter()
            .enumerate()
            .find_map(|(c, col)| col.items.iter().position(|i| i.id == id).map(|i| (c, i)))
    }

    /// Selects card `id`. If the filter hides it (say it was just created or
    /// edited and doesn't match), says so and selects a shown card nearby.
    pub(crate) fn select_item(&mut self, id: i64) {
        if let Some((c, i)) = self.find_item(id) {
            (self.sel_col, self.sel_item) = (c, i);
            self.follow = true;
            if self.board[c].row_of(i).is_none() {
                let title = &self.board[c].items[i].title;
                self.status = Some(format!(
                    "'{title}' doesn't match the filter, so it's hidden · F clears the filter"
                ));
                self.clamp_selection();
            }
        }
    }

    /// Selects card `id` and scrolls it into view. If its column is
    /// collapsed, expands it first (saved, like pressing `c`).
    /// If the filter hides it, clears the filter.
    pub(crate) fn jump_to(&mut self, id: i64) -> Result<()> {
        let Some((c, i)) = self.find_item(id) else {
            return Ok(());
        };
        if self.board[c].row_of(i).is_none() {
            self.set_filter("");
            self.status = Some("Filter cleared to show the card".into());
        }
        let column = &self.board[c].column;
        if column.collapsed {
            let name = column.name.clone();
            self.db.set_column_collapsed(column.id, false)?;
            self.reload()?;
            self.status = Some(format!("Expanded '{name}'"));
        }
        self.select_item(id);
        Ok(())
    }

    /// Called before each frame with the viewport size for the current
    /// terminal: `avail` cells across for columns, `visible_cards` down.
    pub fn sync_viewport(&mut self, avail: u16, visible_cards: usize) {
        let widths = self.col_widths();
        if self.follow {
            self.board_scroll =
                viewport::follow_board(self.board_scroll, self.sel_col, &widths, avail);
            let row = self.sel_row();
            if let Some(col) = self.board.get_mut(self.sel_col) {
                col.scroll = viewport::follow(col.scroll, row, visible_cards, col.visible.len());
            }
            self.follow = false;
        }
        self.board_scroll = viewport::clamp_board(self.board_scroll, &widths, avail);
        for col in &mut self.board {
            col.scroll = viewport::clamp(col.scroll, col.visible.len(), visible_cards);
        }
    }

    /// Scrolls the board horizontally and pulls the selection into view.
    pub(crate) fn set_board_scroll(&mut self, scroll: usize) {
        let n = self.board.len();
        let (widths, avail) = (self.col_widths(), self.layout.columns_width());
        self.board_scroll = viewport::clamp_board(scroll, &widths, avail);
        if n == 0 {
            return;
        }
        let vis = viewport::fit(&widths, self.board_scroll, avail);
        let last = (self.board_scroll + vis - 1).min(n - 1);
        let col = self.sel_col.clamp(self.board_scroll, last);
        if col != self.sel_col {
            self.sel_col = col;
            self.clamp_selection();
            self.follow = true;
        }
    }

    /// Recomputes the drop target from the cursor and the last frame's layout.
    pub(crate) fn update_drop_target(&mut self) {
        let Mode::Dragging(d) = &mut self.mode else {
            return;
        };
        let (x, y) = d.cursor;
        // A collapsed column shows no cards to drop between: add to its end.
        d.target = self.layout.drop_column_at(x).map(|c| {
            let col = &self.board[c];
            let slot = if col.column.collapsed {
                col.items.len()
            } else {
                self.layout
                    .insertion_index(c, y, col.slot_for_row(col.scroll))
            };
            (c, slot)
        });
    }

    /// Called on every loop iteration (≈20×/s). While a card is held near an
    /// edge, scrolls the board / column even if the mouse isn't moving.
    pub fn tick(&mut self) {
        let Mode::Dragging(d) = &self.mode else {
            return;
        };
        let (x, y) = d.cursor;
        self.update_drop_target();
        if self.last_autoscroll.elapsed() < AUTOSCROLL_INTERVAL {
            return;
        }

        let mut scrolled = false;
        let area = self.layout.area;
        if let Some(edge) = viewport::edge_zone(x, area.x, area.width, H_EDGE) {
            let s = match edge {
                viewport::Edge::Start => self.board_scroll.saturating_sub(1),
                viewport::Edge::End => viewport::clamp_board(
                    self.board_scroll + 1,
                    &self.col_widths(),
                    self.layout.columns_width(),
                ),
            };
            scrolled |= s != self.board_scroll;
            self.board_scroll = s;
        }
        if let Some(c) = self.layout.drop_column_at(x)
            && !self.board[c].column.collapsed
            && let Some(r) = self.layout.column_rect(c)
            && let Some(edge) = viewport::edge_zone(y, r.y, r.height, V_EDGE)
        {
            let col = &mut self.board[c];
            let s = viewport::step(
                col.scroll,
                edge,
                col.visible.len(),
                self.layout.visible_cards,
            );
            scrolled |= s != col.scroll;
            col.scroll = s;
        }
        if scrolled {
            self.last_autoscroll = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{
        Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    fn key(app: &mut App, code: KeyCode) {
        app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn mouse(app: &mut App, kind: MouseEventKind, x: u16, y: u16) {
        app.handle_event(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }));
    }

    fn titles(app: &App, col: usize) -> Vec<&str> {
        app.board[col]
            .items
            .iter()
            .map(|i| i.title.as_str())
            .collect()
    }

    /// App with a, b, c in column 0 and a synthetic layout: 4 columns 30 wide,
    /// cards 4 rows tall starting at y=1.
    fn app() -> App {
        let db = Db::open_in_memory().unwrap();
        let col = db.load_board().unwrap()[0].0.id;
        for t in ["a", "b", "c"] {
            db.create_item(col, t, "").unwrap();
        }
        let mut app = App::new(db).unwrap();
        let mut layout = LayoutCache {
            area: Rect::new(0, 0, 122, 30),
            visible_cards: 6,
            col_width: 30,
            ..Default::default()
        };
        for c in 0..4 {
            layout
                .columns
                .push((Rect::new(1 + 30 * c as u16, 0, 30, 29), c));
        }
        for i in 0..3 {
            layout
                .cards
                .push((Rect::new(2, 1 + 4 * i as u16, 28, 4), 0, i));
        }
        app.layout = layout;
        app
    }

    #[test]
    fn insertion_index_uses_card_midpoints() {
        let app = app();
        assert_eq!(app.layout.insertion_index(0, 1, 0), 0);
        assert_eq!(app.layout.insertion_index(0, 4, 0), 1);
        assert_eq!(app.layout.insertion_index(0, 20, 0), 3);
        assert_eq!(app.layout.insertion_index(1, 10, 7), 7, "no cards shown");
    }

    #[test]
    fn keyboard_grab_move_and_drop_persists() {
        let mut app = app();
        key(&mut app, KeyCode::Char(' '));
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Char(' '));
        assert!(matches!(app.mode, Mode::Normal));
        app.reload().unwrap();
        assert_eq!(titles(&app, 0), ["b", "c"]);
        assert_eq!(titles(&app, 2), ["a"]);
        assert_eq!((app.sel_col, app.sel_item), (2, 0));
    }

    #[test]
    fn keyboard_grab_cancel_restores() {
        let mut app = app();
        key(&mut app, KeyCode::Char(' '));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Esc);
        assert_eq!(titles(&app, 0), ["a", "b", "c"]);
        assert_eq!((app.sel_col, app.sel_item), (0, 0));
    }

    #[test]
    fn mouse_drag_down_within_column_adjusts_for_removed_card() {
        let mut app = app();
        // Grab "a" (card at y=1..5), drop on the top half of "c" (y=9..13) => slot 2,
        // which becomes index 1 once "a" is removed: b, a, c.
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 5, 2);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 5, 6);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 5, 10);
        assert!(matches!(
            app.mode,
            Mode::Dragging(DragState {
                target: Some((0, 2)),
                ..
            })
        ));
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 5, 10);
        assert_eq!(titles(&app, 0), ["b", "a", "c"]);
    }

    #[test]
    fn mouse_drag_across_columns() {
        let mut app = app();
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 5, 6); // "b"
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 70, 6); // column 2
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 70, 6);
        assert_eq!(titles(&app, 0), ["a", "c"]);
        assert_eq!(titles(&app, 2), ["b"]);
    }

    #[test]
    fn click_without_move_only_selects() {
        let mut app = app();
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 5, 10);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 5, 10);
        assert_eq!((app.sel_col, app.sel_item), (0, 2));
        assert_eq!(titles(&app, 0), ["a", "b", "c"]);
    }

    #[test]
    fn pan_on_empty_space_scrolls_board() {
        let mut app = app();
        for i in 0..4 {
            app.db.create_column(&format!("extra {i}")).unwrap();
        }
        app.reload().unwrap(); // 8 columns, 4 visible
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 100, 25);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 40, 25);
        assert_eq!(app.board_scroll, 2);
        assert!(app.sel_col >= 2, "selection pulled into view");
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 40, 25);
        assert!(matches!(app.mode, Mode::Normal));
    }
}
