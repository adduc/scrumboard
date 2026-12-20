//! Maps terminal events to state changes, depending on the current `Mode`.

use std::time::Instant;

use anyhow::Result;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Position;

use crate::app::{
    App, Confirm, DOUBLE_CLICK, DragState, Field, ItemForm, Modal, Mode, Press, PressTarget,
};
use crate::editor::TextEditor;
use crate::search::{self, Query};
use crate::viewport;

/// Lines scrolled by PgUp/PgDn in the card details dialog.
const DETAILS_PAGE: u16 = 10;
/// Lines scrolled per mouse-wheel step in the card details dialog.
const WHEEL_LINES: u16 = 3;
/// Results moved by PgUp/PgDn in the search window.
const SEARCH_PAGE: usize = 10;

impl App {
    pub fn handle_event(&mut self, event: Event) {
        let result = match event {
            Event::Key(k) if k.kind == KeyEventKind::Press => self.on_key(k),
            Event::Mouse(m) => self.on_mouse(m),
            Event::Resize(..) => {
                self.follow = true;
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            self.status = Some(format!("Error: {e:#}"));
        }
    }

    // ── Keyboard ─────────────────────────────────────────────────────────

    fn on_key(&mut self, k: KeyEvent) -> Result<()> {
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return Ok(());
        }
        // Keyboard use hides the hover highlight until the mouse moves again
        // (terminals don't report the pointer leaving the window).
        self.hover = None;
        // Take the mode by value; each handler puts back whatever mode comes next.
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => {
                self.status = None;
                self.key_normal(k)
            }
            Mode::Grab { item_id, origin } => self.key_grab(k, item_id, origin),
            mode @ (Mode::Dragging(_) | Mode::Panning { .. }) => {
                if k.code == KeyCode::Esc {
                    self.press = None;
                    self.status = Some("Drag cancelled".into());
                } else {
                    self.mode = mode;
                }
                Ok(())
            }
            Mode::Modal(m) => self.key_modal(k, m),
            Mode::Confirm(c) => self.key_confirm(k, c),
        }
    }

    fn key_normal(&mut self, k: KeyEvent) -> Result<()> {
        let page = self.layout.visible_cards.max(1) as isize;
        match k.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Left | KeyCode::Char('h') => self.move_sel_col(-1),
            KeyCode::Right | KeyCode::Char('l') => self.move_sel_col(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel_item(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_sel_item(1),
            KeyCode::PageUp => self.move_sel_item(-page),
            KeyCode::PageDown => self.move_sel_item(page),
            KeyCode::Home | KeyCode::Char('g') => self.move_sel_item(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.move_sel_item(isize::MAX),
            KeyCode::Enter => {
                if let Some(id) = self.selected_item().map(|i| i.id) {
                    self.open_details(id)?;
                }
            }
            KeyCode::Char('n') => {
                if let Some(col) = self.current_column() {
                    if col.column.collapsed {
                        self.status = Some(format!(
                            "'{}' is collapsed; press c to expand it first",
                            col.column.name
                        ));
                    } else {
                        self.mode =
                            Mode::Modal(Modal::Item(ItemForm::new(None, col.column.id, "", "")));
                    }
                }
            }
            KeyCode::Char('c') => self.toggle_collapsed(self.sel_col)?,
            KeyCode::Char('f') => {
                self.mode = Mode::Modal(Modal::Filter {
                    query: TextEditor::new(&self.filter, false),
                    previous: self.filter.clone(),
                });
            }
            KeyCode::Char('F') | KeyCode::Esc if self.filtering() => {
                self.set_filter("");
                self.status = Some("Filter cleared".into());
            }
            KeyCode::Char('/') => {
                self.mode = Mode::Modal(Modal::Search {
                    query: TextEditor::new("", false),
                    sel: 0,
                    scroll: 0,
                });
            }
            KeyCode::Char('e') => {
                if let Some(id) = self.selected_item().map(|i| i.id) {
                    self.open_item_editor(id);
                }
            }
            KeyCode::Char('d') => {
                if let Some(item) = self.selected_item() {
                    self.mode = Mode::Confirm(Confirm::DeleteItem {
                        id: item.id,
                        title: item.title.clone(),
                    });
                }
            }
            KeyCode::Char(' ') => {
                if let Some(item) = self.selected_item() {
                    self.mode = Mode::Grab {
                        item_id: item.id,
                        origin: (self.sel_col, self.sel_item),
                    };
                }
            }
            KeyCode::Char('H') => self.quick_move(-1)?,
            KeyCode::Char('L') => self.quick_move(1)?,
            KeyCode::Char('N') => {
                self.mode = Mode::Modal(Modal::Column {
                    column_id: None,
                    name: TextEditor::new("", false),
                });
            }
            KeyCode::Char('R') => {
                if let Some(col) = self.current_column() {
                    self.mode = Mode::Modal(Modal::Column {
                        column_id: Some(col.column.id),
                        name: TextEditor::new(&col.column.name, false),
                    });
                }
            }
            KeyCode::Char('D') => {
                if let Some(col) = self.current_column() {
                    if col.items.is_empty() {
                        self.mode = Mode::Confirm(Confirm::DeleteColumn {
                            id: col.column.id,
                            name: col.column.name.clone(),
                        });
                    } else {
                        self.status = Some(format!(
                            "'{}' still has {} item(s); move or delete them first",
                            col.column.name,
                            col.items.len()
                        ));
                    }
                }
            }
            KeyCode::Char('B') => {
                self.mode = Mode::Modal(Modal::BoardName {
                    name: TextEditor::new(self.board_name.as_deref().unwrap_or(""), false),
                });
            }
            KeyCode::Char('<') => self.shift_column(-1)?,
            KeyCode::Char('>') => self.shift_column(1)?,
            KeyCode::Char('[') => self.set_board_scroll(self.board_scroll.saturating_sub(1)),
            KeyCode::Char(']') => self.set_board_scroll(self.board_scroll + 1),
            KeyCode::Char('{') => self.set_board_scroll(0),
            KeyCode::Char('}') => self.set_board_scroll(usize::MAX),
            _ => {}
        }
        Ok(())
    }

    fn key_grab(&mut self, k: KeyEvent, item_id: i64, origin: (usize, usize)) -> Result<()> {
        match k.code {
            KeyCode::Char(' ') | KeyCode::Enter => {
                if (self.sel_col, self.sel_item) != origin {
                    let column = &self.board[self.sel_col].column;
                    let (column_id, name) = (column.id, column.name.clone());
                    self.db.move_item(item_id, column_id, self.sel_item)?;
                    self.status = Some(format!("Moved to {name}"));
                }
                self.reload()?;
                self.select_item(item_id);
                return Ok(());
            }
            KeyCode::Esc => {
                self.reload()?; // discard the in-memory preview
                self.select_item(item_id);
                self.status = Some("Move cancelled".into());
                return Ok(());
            }
            KeyCode::Left | KeyCode::Char('h') => self.grab_shift(-1),
            KeyCode::Right | KeyCode::Char('l') => self.grab_shift(1),
            KeyCode::Up | KeyCode::Char('k') => self.grab_step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.grab_step(1),
            _ => {}
        }
        self.mode = Mode::Grab { item_id, origin };
        Ok(())
    }

    /// Keyboard-grab preview: move the held card past the shown card above
    /// (`delta` -1) or below (+1) it, in memory. With a filter, it hops over
    /// any hidden cards in between, which keep their order.
    fn grab_step(&mut self, delta: isize) {
        let col = &self.board[self.sel_col];
        let Some(to) = col
            .row_of(self.sel_item)
            .and_then(|r| r.checked_add_signed(delta))
            .and_then(|r| col.visible.get(r).copied())
        else {
            return;
        };
        // Moving down, removing the card first shifts `to` up by one, so
        // inserting at `to` puts it just after that card.
        let items = &mut self.board[self.sel_col].items;
        let item = items.remove(self.sel_item);
        items.insert(to, item);
        self.sel_item = to;
        self.refilter();
        self.follow = true;
    }

    /// Keyboard-grab preview: move the held card to the adjacent column in memory.
    fn grab_shift(&mut self, delta: isize) {
        let Some(t) = self.neighbor_col(delta) else {
            return;
        };
        let row = self.sel_row();
        let item = self.board[self.sel_col].items.remove(self.sel_item);
        let idx = self.landing_slot(t, row);
        self.board[t].items.insert(idx, item);
        (self.sel_col, self.sel_item) = (t, idx);
        self.refilter();
        self.follow = true;
    }

    /// Where a card moved sideways into column `t` lands, to stay at shown
    /// position `row`. A collapsed column hides its cards, so at its end.
    fn landing_slot(&self, t: usize, row: usize) -> usize {
        let target = &self.board[t];
        if target.column.collapsed {
            target.items.len()
        } else {
            target.slot_for_row(row)
        }
    }

    fn key_modal(&mut self, k: KeyEvent, modal: Modal) -> Result<()> {
        match modal {
            Modal::Details {
                item_id,
                history,
                scroll,
            } => {
                // Overshooting is fine: the next frame clamps to the content height.
                let scroll = match k.code {
                    KeyCode::Char('e') => {
                        self.open_item_editor(item_id);
                        return Ok(());
                    }
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return Ok(()),
                    KeyCode::Char('h') => {
                        self.show_history = !self.show_history;
                        scroll
                    }
                    KeyCode::Down | KeyCode::Char('j') => scroll.saturating_add(1),
                    KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
                    KeyCode::PageDown => scroll.saturating_add(DETAILS_PAGE),
                    KeyCode::PageUp => scroll.saturating_sub(DETAILS_PAGE),
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => u16::MAX,
                    _ => scroll,
                };
                self.mode = Mode::Modal(Modal::Details {
                    item_id,
                    history,
                    scroll,
                });
            }
            Modal::Column {
                column_id,
                mut name,
            } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter => self.save_column(column_id, name)?,
                _ => {
                    name.handle_key(k);
                    self.mode = Mode::Modal(Modal::Column { column_id, name });
                }
            },
            Modal::BoardName { mut name } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter => self.save_board_name(name.text().trim())?,
                _ => {
                    name.handle_key(k);
                    self.mode = Mode::Modal(Modal::BoardName { name });
                }
            },
            Modal::Search {
                mut query,
                sel,
                scroll,
            } => {
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                let sel = match k.code {
                    KeyCode::Esc => return Ok(()),
                    KeyCode::Enter => {
                        let hits = search::search(&self.board, &query.text());
                        match hits.get(sel) {
                            Some(h) => return self.jump_to(self.board[h.col].items[h.idx].id),
                            None => sel, // nothing to go to: stay open
                        }
                    }
                    KeyCode::Up => sel.saturating_sub(1),
                    KeyCode::Down => sel.saturating_add(1),
                    KeyCode::Char('p') if ctrl => sel.saturating_sub(1),
                    KeyCode::Char('n') if ctrl => sel.saturating_add(1),
                    KeyCode::PageUp => sel.saturating_sub(SEARCH_PAGE),
                    KeyCode::PageDown => sel.saturating_add(SEARCH_PAGE),
                    _ => {
                        let before = query.text();
                        query.handle_key(k);
                        // A new query means new results: start from the best.
                        if query.text() != before { 0 } else { sel }
                    }
                };
                let sel = self.clamp_search_sel(&query, sel);
                self.mode = Mode::Modal(Modal::Search { query, sel, scroll });
            }
            Modal::Filter {
                mut query,
                previous,
            } => match k.code {
                KeyCode::Esc => {
                    self.set_filter(&previous);
                    self.status = Some(if self.filtering() {
                        "Filter unchanged".into()
                    } else {
                        "No filter".into()
                    });
                }
                KeyCode::Enter => {
                    self.set_filter(&query.text());
                    if let Some(e) = Query::new(&self.filter).errors.first() {
                        self.status = Some(format!("Left out of the filter: {e}"));
                    } else if self.filtering() {
                        let (shown, total) = self.shown_count();
                        self.status = Some(format!(
                            "Showing {shown} of {total} cards · f to change · F or Esc to clear"
                        ));
                    }
                }
                _ => {
                    let before = query.text();
                    query.handle_key(k);
                    if query.text() != before {
                        // Filter as you type.
                        self.set_filter(&query.text());
                    }
                    self.mode = Mode::Modal(Modal::Filter { query, previous });
                }
            },
            Modal::Item(mut form) => {
                let ctrl_s =
                    k.code == KeyCode::Char('s') && k.modifiers.contains(KeyModifiers::CONTROL);
                let enter_in_title = k.code == KeyCode::Enter && form.focus == Field::Title;
                if k.code == KeyCode::Esc {
                    self.cancel_item_editor(form);
                    return Ok(());
                }
                if ctrl_s || enter_in_title {
                    return self.save_item(form);
                }
                match k.code {
                    KeyCode::Tab | KeyCode::BackTab => {
                        form.focus = match form.focus {
                            Field::Title => Field::Description,
                            Field::Description => Field::Title,
                        }
                    }
                    _ => {
                        match form.focus {
                            Field::Title => form.title.handle_key(k),
                            Field::Description => form.description.handle_key(k),
                        };
                    }
                }
                self.mode = Mode::Modal(Modal::Item(form));
            }
        }
        Ok(())
    }

    fn key_confirm(&mut self, k: KeyEvent, confirm: Confirm) -> Result<()> {
        let yes = matches!(k.code, KeyCode::Char('y' | 'Y'));
        if let Confirm::DiscardItemEdits(form) = confirm {
            if yes {
                self.status = Some("Changes discarded".into());
            } else {
                // Back to the editor, with the edits and cursor untouched.
                self.mode = Mode::Modal(Modal::Item(form));
            }
            return Ok(());
        }
        if !yes {
            self.status = Some("Cancelled".into());
            return Ok(());
        }
        match confirm {
            Confirm::DeleteItem { id, title } => {
                self.db.delete_item(id)?;
                self.status = Some(format!("Deleted '{title}'"));
            }
            Confirm::DeleteColumn { id, name } => {
                self.db.delete_column(id)?;
                self.status = Some(format!("Deleted column '{name}'"));
            }
            Confirm::DiscardItemEdits(_) => unreachable!("handled above"),
        }
        self.reload()?;
        self.follow = true;
        Ok(())
    }

    // ── Actions ──────────────────────────────────────────────────────────

    /// `sel` limited to the results for `query`.
    fn clamp_search_sel(&self, query: &TextEditor, sel: usize) -> usize {
        let n = search::search(&self.board, &query.text()).len();
        sel.min(n.saturating_sub(1))
    }

    fn neighbor_col(&self, delta: isize) -> Option<usize> {
        self.sel_col
            .checked_add_signed(delta)
            .filter(|&t| t < self.board.len())
    }

    /// Moves to the neighbouring column, keeping the same shown position.
    fn move_sel_col(&mut self, delta: isize) {
        if let Some(t) = self.neighbor_col(delta) {
            let row = self.sel_row();
            self.sel_col = t;
            self.select_row(row);
            self.clamp_selection();
            self.follow = true;
        }
    }

    /// Moves the selection `delta` shown cards down (negative: up).
    fn move_sel_item(&mut self, delta: isize) {
        let Some(len) = self.current_column().map(|c| c.visible.len()) else {
            return;
        };
        if len > 0 {
            let max = (len - 1) as isize;
            let row = (self.sel_row() as isize)
                .saturating_add(delta)
                .clamp(0, max);
            self.select_row(row as usize);
            self.follow = true;
        }
    }

    /// `H`/`L`: move the selected card to the neighbouring column immediately.
    fn quick_move(&mut self, delta: isize) -> Result<()> {
        let (Some(item_id), Some(t)) =
            (self.selected_item().map(|i| i.id), self.neighbor_col(delta))
        else {
            return Ok(());
        };
        let row = self.sel_row();
        let target = &self.board[t];
        if target.column.collapsed {
            // Its cards are hidden: add to the end, and say where it went.
            let (id, name) = (target.column.id, target.column.name.clone());
            self.db.move_item(item_id, id, usize::MAX)?;
            self.status = Some(format!("Moved to '{name}' (collapsed)"));
            self.reload()?;
            // Stay in the current column rather than following the card.
            self.clamp_selection();
            return Ok(());
        }
        let (column_id, idx) = (target.column.id, self.landing_slot(t, row));
        self.db.move_item(item_id, column_id, idx)?;
        self.reload()?;
        self.select_item(item_id);
        Ok(())
    }

    /// `c`, or a click on a column's `▾`/`▸`: collapse or expand column `c`.
    /// Saved, so the column stays that way the next time the board opens.
    pub(crate) fn toggle_collapsed(&mut self, c: usize) -> Result<()> {
        let Some(col) = self.board.get(c) else {
            return Ok(());
        };
        let (id, name, collapse) = (
            col.column.id,
            col.column.name.clone(),
            !col.column.collapsed,
        );
        let n = col.items.len();
        self.db.set_column_collapsed(id, collapse)?;
        self.reload()?;
        self.sel_col = c;
        self.clamp_selection();
        self.follow = true;
        self.status = Some(if collapse {
            let cards = if n == 1 { "card" } else { "cards" };
            format!("Collapsed '{name}' ({n} {cards} hidden) · c to expand")
        } else {
            format!("Expanded '{name}'")
        });
        Ok(())
    }

    fn shift_column(&mut self, delta: isize) -> Result<()> {
        let (Some(col), Some(t)) = (self.current_column(), self.neighbor_col(delta)) else {
            return Ok(());
        };
        self.db.move_column(col.column.id, t)?;
        self.reload()?;
        self.sel_col = t;
        self.clamp_selection();
        self.follow = true;
        Ok(())
    }

    fn open_details(&mut self, item_id: i64) -> Result<()> {
        self.mode = Mode::Modal(Modal::Details {
            item_id,
            history: self.db.item_history(item_id)?,
            scroll: 0,
        });
        Ok(())
    }

    fn open_item_editor(&mut self, item_id: i64) {
        let Some((c, i)) = self.find_item(item_id) else {
            return;
        };
        let col = &self.board[c];
        let item = &col.items[i];
        self.mode = Mode::Modal(Modal::Item(ItemForm::new(
            Some(item_id),
            col.column.id,
            &item.title,
            &item.description,
        )));
    }

    /// Closes the card editor without saving (`Esc`, or a click outside it).
    /// If anything would be lost, asks first instead.
    fn cancel_item_editor(&mut self, form: ItemForm) {
        self.mode = if form.is_modified() {
            Mode::Confirm(Confirm::DiscardItemEdits(form))
        } else {
            Mode::Normal
        };
    }

    fn save_item(&mut self, form: ItemForm) -> Result<()> {
        let (t, desc) = form.values();
        if t.is_empty() {
            self.status = Some("Title is required".into());
            self.mode = Mode::Modal(Modal::Item(form));
            return Ok(());
        }
        let id = match form.item_id {
            Some(id) => {
                self.db.update_item(id, &t, &desc)?;
                id
            }
            None => self.db.create_item(form.column_id, &t, &desc)?,
        };
        self.reload()?;
        self.select_item(id);
        Ok(())
    }

    fn save_column(&mut self, column_id: Option<i64>, name: TextEditor) -> Result<()> {
        let n = name.text().trim().to_string();
        if n.is_empty() {
            self.status = Some("Column name is required".into());
            self.mode = Mode::Modal(Modal::Column { column_id, name });
            return Ok(());
        }
        let id = match column_id {
            Some(id) => {
                self.db.rename_column(id, &n)?;
                id
            }
            None => self.db.create_column(&n)?,
        };
        self.reload()?;
        if let Some(c) = self.board.iter().position(|c| c.column.id == id) {
            self.sel_col = c;
            self.clamp_selection();
            self.follow = true;
        }
        Ok(())
    }

    /// Saves the board name; an empty name clears it (back to the default).
    pub(crate) fn save_board_name(&mut self, name: &str) -> Result<()> {
        self.db.set_board_name(name)?;
        self.board_name = self.db.board_name()?;
        self.status = Some(match &self.board_name {
            Some(n) => format!("Board renamed to '{n}'"),
            None => format!("Board name cleared (showing '{}')", self.default_name),
        });
        Ok(())
    }

    // ── Mouse ────────────────────────────────────────────────────────────

    fn on_mouse(&mut self, m: MouseEvent) -> Result<()> {
        let pos = (m.column, m.row);
        self.hover = Some(pos);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => self.mouse_down(pos),
            MouseEventKind::Drag(MouseButton::Left) => self.mouse_drag(pos),
            MouseEventKind::Up(MouseButton::Left) => return self.mouse_up(),
            MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight => {
                self.mouse_wheel(m.kind, pos, m.modifiers.contains(KeyModifiers::SHIFT))
            }
            _ => {}
        }
        Ok(())
    }

    fn mouse_down(&mut self, (x, y): (u16, u16)) {
        if let Mode::Modal(Modal::Details { .. }) = self.mode {
            // A click outside the details dialog closes it, and does nothing else.
            if self
                .layout
                .details
                .is_some_and(|r| !r.contains(Position::new(x, y)))
            {
                self.mode = Mode::Normal;
            }
            return;
        }
        if let Mode::Modal(Modal::Column { .. } | Modal::BoardName { .. }) = self.mode {
            // A click outside the name dialog cancels it, like Esc.
            if self
                .layout
                .name_dialog
                .is_some_and(|r| !r.contains(Position::new(x, y)))
            {
                self.mode = Mode::Normal;
            }
            return;
        }
        if let Mode::Modal(Modal::Search { .. }) = self.mode {
            self.search_click(x, y);
            return;
        }
        if let Mode::Modal(Modal::Item(form)) = &mut self.mode {
            // A click on a field focuses it; a click outside the editor
            // cancels it like Esc; anything else (its frame) is ignored.
            let p = Position::new(x, y);
            if self.layout.item_editor.is_some_and(|r| !r.contains(p)) {
                if let Mode::Modal(Modal::Item(form)) =
                    std::mem::replace(&mut self.mode, Mode::Normal)
                {
                    self.cancel_item_editor(form);
                }
            } else if let Some((title, description)) = self.layout.item_fields {
                if title.contains(p) {
                    form.focus = Field::Title;
                } else if description.contains(p) {
                    form.focus = Field::Description;
                }
            }
            return;
        }
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        self.status = None;
        if let Some(c) = self.layout.toggle_at(x, y) {
            // The ▾/▸ in a column's title collapses / expands it.
            self.last_click = None;
            if let Err(e) = self.toggle_collapsed(c) {
                self.status = Some(format!("Error: {e:#}"));
            }
            return;
        }
        if let Some((r, c, i)) = self.layout.card_at(x, y) {
            (self.sel_col, self.sel_item) = (c, i);
            self.press = Some(Press {
                pos: (x, y),
                target: PressTarget::Card {
                    col: c,
                    idx: i,
                    offset: (x - r.x, y - r.y),
                },
            });
        } else if self.layout.area.contains(Position::new(x, y)) {
            if let Some(c) = self.layout.column_at(x) {
                self.sel_col = c;
                self.clamp_selection();
            }
            self.press = Some(Press {
                pos: (x, y),
                target: PressTarget::Board,
            });
        }
    }

    /// In the search window, a click on a result goes to that card; a click
    /// outside the window closes it, like Esc.
    fn search_click(&mut self, x: u16, y: u16) {
        let Some((dialog, list)) = self.layout.search else {
            return;
        };
        let p = Position::new(x, y);
        if !dialog.contains(p) {
            self.mode = Mode::Normal;
            return;
        }
        let Mode::Modal(Modal::Search { query, scroll, .. }) = &self.mode else {
            return;
        };
        if !list.contains(p) {
            return;
        }
        let hits = search::search(&self.board, &query.text());
        if let Some(h) = hits.get(scroll + (y - list.y) as usize) {
            let id = self.board[h.col].items[h.idx].id;
            self.mode = Mode::Normal;
            if let Err(e) = self.jump_to(id) {
                self.status = Some(format!("Error: {e:#}"));
            }
        }
    }

    fn mouse_drag(&mut self, pos: (u16, u16)) {
        match &mut self.mode {
            Mode::Dragging(d) => {
                d.cursor = pos;
                self.update_drop_target();
            }
            Mode::Panning {
                anchor_x,
                start_scroll,
            } => {
                let s = viewport::pan(*start_scroll, *anchor_x, pos.0, self.layout.col_width);
                self.set_board_scroll(s); // clamps
            }
            Mode::Normal => {
                // A press only becomes a drag once the mouse actually moves,
                // so a plain click still just selects.
                let Some(press) = self.press else { return };
                if press.pos == pos {
                    return;
                }
                match press.target {
                    PressTarget::Card { col, idx, offset } => {
                        let Some(item) = self.board.get(col).and_then(|c| c.items.get(idx)) else {
                            return;
                        };
                        self.mode = Mode::Dragging(DragState {
                            item_id: item.id,
                            origin: (col, idx),
                            cursor: pos,
                            grab_offset: offset,
                            target: None,
                        });
                        self.update_drop_target();
                    }
                    PressTarget::Board => {
                        self.mode = Mode::Panning {
                            anchor_x: press.pos.0,
                            start_scroll: self.board_scroll,
                        };
                        self.mouse_drag(pos);
                    }
                }
            }
            _ => {}
        }
    }

    fn mouse_up(&mut self) -> Result<()> {
        let press = self.press.take();
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Dragging(d) => {
                self.last_click = None;
                self.drop_dragged(d)?;
            }
            Mode::Panning { .. } => self.last_click = None,
            Mode::Normal => {
                // A press that never turned into a drag is a click.
                if let Some(Press {
                    target: PressTarget::Card { col, idx, .. },
                    ..
                }) = press
                {
                    self.card_clicked(col, idx)?;
                } else {
                    self.last_click = None;
                }
            }
            other => self.mode = other,
        }
        Ok(())
    }

    /// A second click on the same card soon after the first opens its details.
    fn card_clicked(&mut self, col: usize, idx: usize) -> Result<()> {
        let Some(id) = self
            .board
            .get(col)
            .and_then(|c| c.items.get(idx))
            .map(|i| i.id)
        else {
            return Ok(());
        };
        let now = Instant::now();
        match self.last_click.take() {
            Some((last, at)) if last == id && now.duration_since(at) <= DOUBLE_CLICK => {
                self.open_details(id)
            }
            _ => {
                self.last_click = Some((id, now));
                Ok(())
            }
        }
    }

    fn drop_dragged(&mut self, d: DragState) -> Result<()> {
        if let Some((col, slot)) = d.target {
            let (oc, oi) = d.origin;
            // `slot` counts the dragged card itself; once it's removed from
            // its own column, every slot below it shifts up by one.
            let idx = if col == oc && slot > oi {
                slot - 1
            } else {
                slot
            };
            if (col, idx) != (oc, oi) {
                let column = &self.board[col].column;
                let (column_id, name) = (column.id, column.name.clone());
                self.db.move_item(d.item_id, column_id, idx)?;
                self.status = Some(format!("Moved to {name}"));
                self.reload()?;
            }
        }
        self.select_item(d.item_id);
        Ok(())
    }

    fn mouse_wheel(&mut self, kind: MouseEventKind, (x, _): (u16, u16), shift: bool) {
        if let Mode::Modal(Modal::Details { scroll, .. }) = &mut self.mode {
            *scroll = match kind {
                MouseEventKind::ScrollUp => scroll.saturating_sub(WHEEL_LINES),
                MouseEventKind::ScrollDown => scroll.saturating_add(WHEEL_LINES),
                _ => *scroll,
            };
            return;
        }
        if let Mode::Modal(Modal::Search { query, sel, .. }) = &self.mode {
            let n = WHEEL_LINES as usize;
            let s = match kind {
                MouseEventKind::ScrollUp => sel.saturating_sub(n),
                MouseEventKind::ScrollDown => sel.saturating_add(n),
                _ => *sel,
            };
            let s = self.clamp_search_sel(query, s);
            if let Mode::Modal(Modal::Search { sel, .. }) = &mut self.mode {
                *sel = s;
            }
            return;
        }
        if !matches!(self.mode, Mode::Normal | Mode::Dragging(_)) {
            return;
        }
        let horizontal = match kind {
            MouseEventKind::ScrollLeft => Some(-1),
            MouseEventKind::ScrollRight => Some(1),
            MouseEventKind::ScrollUp if shift => Some(-1),
            MouseEventKind::ScrollDown if shift => Some(1),
            _ => None,
        };
        if let Some(d) = horizontal {
            self.set_board_scroll(self.board_scroll.saturating_add_signed(d));
        } else if let Some(c) = self.layout.column_at(x) {
            let col = &mut self.board[c];
            let d = if kind == MouseEventKind::ScrollUp {
                -1
            } else {
                1
            };
            col.scroll = viewport::clamp(
                col.scroll.saturating_add_signed(d),
                col.visible.len(),
                self.layout.visible_cards,
            );
        }
        self.update_drop_target();
    }
}
