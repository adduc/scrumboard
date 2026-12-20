//! SQLite persistence. The database is the single source of truth; the UI
//! reloads its in-memory mirror after every write.

use std::path::Path;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Params, params};

use crate::model::{Change, Column, Item, ItemEvent};

/// Each entry upgrades the schema by one version; `PRAGMA user_version`
/// records how many have been applied. Append new migrations, never edit old ones.
const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE columns (
        id       INTEGER PRIMARY KEY,
        name     TEXT    NOT NULL,
        position INTEGER NOT NULL
    );
    CREATE TABLE items (
        id          INTEGER PRIMARY KEY,
        column_id   INTEGER NOT NULL REFERENCES columns(id) ON DELETE RESTRICT,
        title       TEXT    NOT NULL,
        description TEXT    NOT NULL DEFAULT '',
        position    INTEGER NOT NULL,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );
    CREATE INDEX items_col_pos ON items(column_id, position);
    INSERT INTO columns (name, position) VALUES
        ('Backlog', 0), ('To Do', 1), ('In Progress', 2), ('Done', 3);
"#,
    r#"
    -- Append-only card history. `old`/`new` hold the values before and after
    -- the change (column names for moves, text for title/description edits).
    CREATE TABLE item_events (
        id      INTEGER PRIMARY KEY,
        item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        at      INTEGER NOT NULL,
        kind    TEXT    NOT NULL CHECK (kind IN ('created', 'title', 'description', 'moved')),
        old     TEXT,
        new     TEXT
    );
    CREATE INDEX item_events_item ON item_events(item_id, at, id);
    -- Cards from before history was tracked: all we know is when they were created.
    INSERT INTO item_events (item_id, at, kind) SELECT id, created_at, 'created' FROM items;
"#,
    r#"
    -- Board-wide key/value settings (e.g. `board_name`).
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
"#,
    r#"
    -- Collapsed columns are drawn as a narrow strip with their cards hidden.
    ALTER TABLE columns ADD COLUMN collapsed INTEGER NOT NULL DEFAULT 0;
"#,
];

const BOARD_NAME: &str = "board_name";

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .with_context(|| format!("applying migration {}", i + 1))?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Self { conn })
    }

    /// All columns in order, each with its items in order.
    pub fn load_board(&self) -> Result<Vec<(Column, Vec<Item>)>> {
        let mut col_stmt = self
            .conn
            .prepare("SELECT id, name, collapsed FROM columns ORDER BY position, id")?;
        let columns = col_stmt
            .query_map([], |r| {
                Ok(Column {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    collapsed: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut item_stmt = self.conn.prepare(
            "SELECT id, title, description,
                    datetime(created_at, 'unixepoch', 'localtime'),
                    datetime(updated_at, 'unixepoch', 'localtime'),
                    created_at, updated_at,
                    datetime(moved_at, 'unixepoch', 'localtime'), moved_at
             FROM (SELECT *, (SELECT MAX(at) FROM item_events e
                              WHERE e.item_id = items.id AND e.kind = 'moved') AS moved_at
                   FROM items WHERE column_id = ?1)
             ORDER BY position, id",
        )?;
        columns
            .into_iter()
            .map(|column| {
                let items = item_stmt
                    .query_map([column.id], |r| {
                        Ok(Item {
                            id: r.get(0)?,
                            title: r.get(1)?,
                            description: r.get(2)?,
                            created: r.get(3)?,
                            updated: r.get(4)?,
                            created_at: r.get(5)?,
                            updated_at: r.get(6)?,
                            moved: r.get(7)?,
                            moved_at: r.get(8)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok((column, items))
            })
            .collect()
    }

    // ── Board ────────────────────────────────────────────────────────────

    /// The board's name, if one has been set.
    pub fn board_name(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [BOARD_NAME],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Sets the board's name; an empty name clears it.
    pub fn set_board_name(&self, name: &str) -> Result<()> {
        if name.is_empty() {
            self.conn
                .execute("DELETE FROM settings WHERE key = ?1", [BOARD_NAME])?;
        } else {
            self.conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [BOARD_NAME, name],
            )?;
        }
        Ok(())
    }

    // ── Items ────────────────────────────────────────────────────────────

    /// Appends a new item to the end of `column_id`.
    pub fn create_item(&self, column_id: i64, title: &str, description: &str) -> Result<i64> {
        // `unchecked_transaction` keeps `&self`: the connection is never shared
        // across threads and transactions are never nested.
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO items (column_id, title, description, position, created_at, updated_at)
             VALUES (?1, ?2, ?3,
                     (SELECT COALESCE(MAX(position) + 1, 0) FROM items WHERE column_id = ?1),
                     unixepoch(), unixepoch())",
            params![column_id, title, description],
        )?;
        let id = tx.last_insert_rowid();
        let column = column_name(&tx, column_id)?;
        log_event(&tx, id, "created", None, Some(&column))?;
        tx.commit()?;
        Ok(id)
    }

    /// Saves a card's title and description, recording what changed. Saving
    /// without changes is a no-op (no history entry, `updated_at` untouched).
    pub fn update_item(&self, id: i64, title: &str, description: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let (old_title, old_desc): (String, String) = tx
            .query_row(
                "SELECT title, description FROM items WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .with_context(|| format!("item {id} not found"))?;
        if old_title == title && old_desc == description {
            return Ok(());
        }
        tx.execute(
            "UPDATE items SET title = ?2, description = ?3, updated_at = unixepoch() WHERE id = ?1",
            params![id, title, description],
        )?;
        if old_title != title {
            log_event(&tx, id, "title", Some(&old_title), Some(title))?;
        }
        if old_desc != description {
            log_event(&tx, id, "description", Some(&old_desc), Some(description))?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A card's history, newest first.
    pub fn item_history(&self, id: i64) -> Result<Vec<ItemEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT datetime(at, 'unixepoch', 'localtime'), kind, old, new
             FROM item_events WHERE item_id = ?1 ORDER BY at DESC, id DESC",
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (at, kind, old, new) = row?;
            let change = match kind.as_str() {
                "created" => Change::Created { column: new },
                "title" => Change::Title {
                    old: old.unwrap_or_default(),
                    new: new.unwrap_or_default(),
                },
                "description" => Change::Description,
                "moved" => Change::Moved {
                    from: old.unwrap_or_default(),
                    to: new.unwrap_or_default(),
                },
                other => bail!("unknown history event kind '{other}'"),
            };
            events.push(ItemEvent { at, change });
        }
        Ok(events)
    }

    pub fn delete_item(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let column_id = item_column(&tx, id)?;
        tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
        let remaining = item_ids(&tx, column_id)?;
        write_item_order(&tx, column_id, &remaining)?;
        tx.commit()?;
        Ok(())
    }

    /// Moves an item to `to_index` within `to_column` (which may be its current
    /// column). `to_index` is clamped to the column's length. Positions in both
    /// affected columns are rewritten densely (0..n) in one transaction.
    pub fn move_item(&mut self, id: i64, to_column: i64, to_index: usize) -> Result<()> {
        let tx = self.conn.transaction()?;
        let from_column = item_column(&tx, id)?;

        let mut source = item_ids(&tx, from_column)?;
        source.retain(|&x| x != id);
        let mut target = if from_column == to_column {
            source.clone()
        } else {
            item_ids(&tx, to_column)?
        };
        target.insert(to_index.min(target.len()), id);

        if from_column != to_column {
            write_item_order(&tx, from_column, &source)?;
            tx.execute(
                "UPDATE items SET updated_at = unixepoch() WHERE id = ?1",
                [id],
            )?;
            let (from, to) = (column_name(&tx, from_column)?, column_name(&tx, to_column)?);
            log_event(&tx, id, "moved", Some(&from), Some(&to))?;
        }
        write_item_order(&tx, to_column, &target)?;
        tx.commit()?;
        Ok(())
    }

    // ── Columns ──────────────────────────────────────────────────────────

    /// Appends a new column at the right edge of the board.
    pub fn create_column(&self, name: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO columns (name, position)
             VALUES (?1, (SELECT COALESCE(MAX(position) + 1, 0) FROM columns))",
            [name],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_column(&self, id: i64, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE columns SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    pub fn set_column_collapsed(&self, id: i64, collapsed: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE columns SET collapsed = ?2 WHERE id = ?1",
            params![id, collapsed],
        )?;
        Ok(())
    }

    pub fn move_column(&mut self, id: i64, to_index: usize) -> Result<()> {
        let tx = self.conn.transaction()?;
        let mut ids = column_ids(&tx)?;
        ids.retain(|&x| x != id);
        ids.insert(to_index.min(ids.len()), id);
        write_column_order(&tx, &ids)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes an empty column. Refuses if it still holds items.
    pub fn delete_column(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM items WHERE column_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        if count > 0 {
            bail!("column still has {count} item(s); move or delete them first");
        }
        tx.execute("DELETE FROM columns WHERE id = ?1", [id])?;
        let ids = column_ids(&tx)?;
        write_column_order(&tx, &ids)?;
        tx.commit()?;
        Ok(())
    }
}

// ── Helpers (take &Connection; a Transaction derefs to one) ──────────────

fn item_column(conn: &Connection, id: i64) -> Result<i64> {
    conn.query_row("SELECT column_id FROM items WHERE id = ?1", [id], |r| {
        r.get(0)
    })
    .optional()?
    .with_context(|| format!("item {id} not found"))
}

fn column_name(conn: &Connection, id: i64) -> Result<String> {
    conn.query_row("SELECT name FROM columns WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .with_context(|| format!("column {id} not found"))
}

fn log_event(
    conn: &Connection,
    item_id: i64,
    kind: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO item_events (item_id, at, kind, old, new) VALUES (?1, unixepoch(), ?2, ?3, ?4)",
        params![item_id, kind, old, new],
    )?;
    Ok(())
}

fn query_ids(conn: &Connection, sql: &str, p: impl Params) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(sql)?;
    let ids = stmt
        .query_map(p, |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(ids)
}

fn item_ids(conn: &Connection, column_id: i64) -> Result<Vec<i64>> {
    query_ids(
        conn,
        "SELECT id FROM items WHERE column_id = ?1 ORDER BY position, id",
        [column_id],
    )
}

fn column_ids(conn: &Connection) -> Result<Vec<i64>> {
    query_ids(conn, "SELECT id FROM columns ORDER BY position, id", [])
}

fn write_item_order(conn: &Connection, column_id: i64, ids: &[i64]) -> Result<()> {
    let mut stmt = conn.prepare("UPDATE items SET column_id = ?1, position = ?2 WHERE id = ?3")?;
    for (pos, id) in ids.iter().enumerate() {
        stmt.execute(params![column_id, pos as i64, id])?;
    }
    Ok(())
}

fn write_column_order(conn: &Connection, ids: &[i64]) -> Result<()> {
    let mut stmt = conn.prepare("UPDATE columns SET position = ?1 WHERE id = ?2")?;
    for (pos, id) in ids.iter().enumerate() {
        stmt.execute(params![pos as i64, id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(db: &Db, col: usize) -> Vec<String> {
        db.load_board().unwrap()[col]
            .1
            .iter()
            .map(|i| i.title.clone())
            .collect()
    }

    fn positions_dense(db: &Db) {
        let mut stmt = db
            .conn
            .prepare("SELECT column_id, position FROM items ORDER BY column_id, position")
            .unwrap();
        let rows: Vec<(i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut expected = 0;
        let mut current = None;
        for (col, pos) in rows {
            if current != Some(col) {
                current = Some(col);
                expected = 0;
            }
            assert_eq!(pos, expected, "positions not dense in column {col}");
            expected += 1;
        }
    }

    /// Board with items a, b, c in the first column.
    fn seeded() -> (Db, Vec<i64>, Vec<i64>) {
        let db = Db::open_in_memory().unwrap();
        let cols: Vec<i64> = db.load_board().unwrap().iter().map(|(c, _)| c.id).collect();
        let items = ["a", "b", "c"]
            .iter()
            .map(|t| db.create_item(cols[0], t, "").unwrap())
            .collect();
        (db, cols, items)
    }

    #[test]
    fn migration_seeds_default_columns_once() {
        let db = Db::open_in_memory().unwrap();
        let names: Vec<_> = db
            .load_board()
            .unwrap()
            .into_iter()
            .map(|(c, _)| c.name)
            .collect();
        assert_eq!(names, ["Backlog", "To Do", "In Progress", "Done"]);
        // Re-running init on the same connection must not re-seed.
        let db = Db::init(db.conn).unwrap();
        assert_eq!(db.load_board().unwrap().len(), 4);
    }

    #[test]
    fn board_name_set_replace_and_clear() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.board_name().unwrap(), None);
        db.set_board_name("Team A").unwrap();
        db.set_board_name("Team B").unwrap();
        assert_eq!(db.board_name().unwrap().as_deref(), Some("Team B"));
        db.set_board_name("").unwrap();
        assert_eq!(db.board_name().unwrap(), None);
    }

    #[test]
    fn move_within_column() {
        let (mut db, cols, items) = seeded();
        db.move_item(items[0], cols[0], 2).unwrap();
        assert_eq!(titles(&db, 0), ["b", "c", "a"]);
        db.move_item(items[2], cols[0], 0).unwrap();
        assert_eq!(titles(&db, 0), ["c", "b", "a"]);
        positions_dense(&db);
    }

    #[test]
    fn move_across_columns_and_clamp_index() {
        let (mut db, cols, items) = seeded();
        db.move_item(items[1], cols[2], 99).unwrap();
        db.move_item(items[0], cols[2], 0).unwrap();
        assert_eq!(titles(&db, 0), ["c"]);
        assert_eq!(titles(&db, 2), ["a", "b"]);
        positions_dense(&db);
    }

    #[test]
    fn delete_item_renumbers() {
        let (mut db, _, items) = seeded();
        db.delete_item(items[1]).unwrap();
        assert_eq!(titles(&db, 0), ["a", "c"]);
        positions_dense(&db);
    }

    #[test]
    fn columns_crud() {
        let (mut db, cols, _) = seeded();
        let new = db.create_column("Review").unwrap();
        db.rename_column(new, "QA").unwrap();
        db.move_column(new, 1).unwrap();
        let names: Vec<_> = db
            .load_board()
            .unwrap()
            .into_iter()
            .map(|(c, _)| c.name)
            .collect();
        assert_eq!(names, ["Backlog", "QA", "To Do", "In Progress", "Done"]);

        assert!(
            db.delete_column(cols[0]).is_err(),
            "non-empty column must not be deleted"
        );
        db.delete_column(new).unwrap();
        assert_eq!(db.load_board().unwrap().len(), 4);
    }

    #[test]
    fn column_collapsed_flag_persists() {
        let (db, cols, _) = seeded();
        let collapsed = |db: &Db| -> Vec<bool> {
            db.load_board()
                .unwrap()
                .iter()
                .map(|(c, _)| c.collapsed)
                .collect()
        };
        assert_eq!(collapsed(&db), [false; 4], "new columns start expanded");
        db.set_column_collapsed(cols[3], true).unwrap();
        assert_eq!(collapsed(&db), [false, false, false, true]);
        db.set_column_collapsed(cols[3], false).unwrap();
        assert_eq!(collapsed(&db), [false; 4]);
    }

    fn changes(db: &Db, id: i64) -> Vec<Change> {
        db.item_history(id)
            .unwrap()
            .into_iter()
            .map(|e| e.change)
            .collect()
    }

    #[test]
    fn history_records_create_edit_and_move() {
        let (mut db, cols, items) = seeded();
        let a = items[0];
        db.update_item(a, "a", "").unwrap(); // no change: not recorded
        db.update_item(a, "A", "").unwrap();
        db.update_item(a, "A", "details").unwrap();
        db.move_item(a, cols[0], 2).unwrap(); // reorder within column: not recorded
        db.move_item(a, cols[2], 0).unwrap();
        db.rename_column(cols[2], "Doing").unwrap(); // past entries keep the old name

        let s = |x: &str| x.to_string();
        assert_eq!(
            changes(&db, a),
            [
                Change::Moved {
                    from: s("Backlog"),
                    to: s("In Progress")
                },
                Change::Description,
                Change::Title {
                    old: s("a"),
                    new: s("A")
                },
                Change::Created {
                    column: Some(s("Backlog"))
                },
            ]
        );

        db.delete_item(a).unwrap();
        let left: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM item_events WHERE item_id = ?1",
                [a],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "history is deleted with its card");
    }

    #[test]
    fn upgrade_backfills_created_events() {
        // A database at schema v1 with one card, as an older build left it.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO items (column_id, title, position, created_at, updated_at)
             VALUES (1, 'old card', 0, 1700000000, 1700000000)",
            [],
        )
        .unwrap();

        let db = Db::init(conn).unwrap();
        let id = db.load_board().unwrap()[0].1[0].id;
        assert_eq!(changes(&db, id), [Change::Created { column: None }]);
    }
}
