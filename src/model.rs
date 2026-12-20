/// A board column (e.g. "In Progress").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub id: i64,
    pub name: String,
    /// Shown as a narrow strip with its cards hidden.
    pub collapsed: bool,
}

/// A card on the board. `created`, `updated` and `moved` are pre-formatted
/// by SQLite in local time (`YYYY-MM-DD HH:MM:SS`); the `_at` fields are the
/// same moments in Unix seconds, for filters like `updated:<7d`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub created: String,
    pub updated: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// When it last moved to another column; `None` if it never has.
    pub moved: Option<String>,
    pub moved_at: Option<i64>,
}

/// One entry in a card's history. `at` is pre-formatted by SQLite in local time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemEvent {
    pub at: String,
    pub change: Change,
}

/// What happened to a card. Column names are recorded as they were at the
/// time, so renaming or deleting a column later doesn't rewrite history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `column` is `None` for cards that existed before history was tracked.
    Created {
        column: Option<String>,
    },
    Title {
        old: String,
        new: String,
    },
    Description,
    Moved {
        from: String,
        to: String,
    },
}
