# scrumboard

A terminal scrum board. Columns of cards that you can create, edit, and move
between columns by dragging with the mouse or using the keyboard. Everything is
saved to a local SQLite database.

```
 ╭ ▾ To Do (2) ────────────────╮┏ ▾ In Progress (1) ━━━━━━━━━━┓╭ ▾ Done (0) ─────────────────╮
 │ Fix login bug               │┃▌Refactor db                 ┃│           (empty)           │
 │   Repro on staging          │┃▌  Split repo layer          ┃│                             │▶
 │ Add CSV export              │┃                             ┃│                             │1
 │   Reports page              │┃                             ┃│                             │
 ╰─────────────────────────────╯┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛╰─────────────────────────────╯
 q quit · hjkl move · / search · f filter · ⏎ view · n new · e edit · …       cols 2–4 of 5
```

Cards are borderless, two lines each: a bold title and a dimmed, indented
description. The selected card gets a
yellow `▌` bar; a grabbed card gets a magenta one. The card under the mouse
pointer is gently highlighted (a grey `▏` bar and background); any key press
clears it.

Descriptions can use [Markdown](#markdown-in-descriptions).

## Install / run

Requires a recent stable Rust toolchain (edition 2024). SQLite is compiled in,
so no system library is needed.

```sh
cargo run --release                     # use the default database
cargo run --release -- --db ./board.db  # use a specific database file
cargo install --path .                  # install as `scrumboard`
```

| Option | Description |
|---|---|
| `--db <path>` | SQLite file to use. Default: `~/.local/share/scrumboard/board.db` (the XDG data dir). Parent directories are created if missing. |
| `--name <name>` | Set the board's name and save it in the database (`""` clears it). |
| `-h`, `--help` / `-V`, `--version` | Help / version |

The first time a database is opened, it is created with four columns:
*Backlog*, *To Do*, *In Progress*, *Done*.

### Board name

To tell several open boards apart, give each one a name. The name is saved in
the board's database. It is shown in the header line at the top of the screen
and in the terminal window / tab title (`<name> · scrumboard`). Set it with
`--name` or press `B` on the board. If no name is set, the database file name
(without `.db`) is used, so `--db work.db` shows *work*. The terminal's previous
title is restored on exit, if the terminal supports the xterm title stack.

```sh
scrumboard --db ~/boards/team.db --name "Team Alpha"   # once; it's remembered
scrumboard --db ~/boards/team.db                       # shows "Team Alpha"
```

## Keybindings

The footer shows the keys for the current mode.

### Board

| Key | Action |
|---|---|
| `h` `j` `k` `l` / arrows | Move selection between columns / cards |
| `g` / `Home`, `G` / `End` | First / last card in the column |
| `PgUp` / `PgDn` | Move selection a page up / down the column |
| `/` | Search all cards (see [Search](#search)) |
| `f` | Filter the board: show only matching cards (see [Filter](#filter)) |
| `F`, or `Esc` while filtering | Clear the filter |
| `Enter` | View card details |
| `n` | New card in the current column |
| `e` | Edit the selected card |
| `d` | Delete the selected card (asks to confirm) |
| `Space` | Pick up the selected card (grab mode, below) |
| `H` / `L` | Move the selected card one column left / right immediately |
| `N` | New column (added at the right end) |
| `R` | Rename the current column |
| `D` | Delete the current column (only when it is empty; asks to confirm) |
| `c` | Collapse / expand the current column (see [Collapsed columns](#collapsed-columns)) |
| `<` / `>` | Move the current column left / right |
| `B` | Rename the board (an empty name goes back to the default) |
| `[` / `]` | Scroll the board one column left / right |
| `{` / `}` | Scroll the board to the first / last column |
| `q`, `Ctrl+C` | Quit |

### Grab mode (keyboard drag-and-drop)

| Key | Action |
|---|---|
| `h` `l` / `←` `→` | Move the card to the previous / next column |
| `j` `k` / `↓` `↑` | Move the card down / up within the column |
| `Space` / `Enter` | Drop the card here (saved) |
| `Esc` | Cancel; the card goes back where it was |

### Card editor

| Key | Action |
|---|---|
| `Tab` / `Shift+Tab`, or click a field | Switch between title and description |
| `Enter` | In the title: save. In the description: new line |
| `Ctrl+S` | Save |
| `Esc`, or click outside the editor | Cancel. If the title or description was changed, asks whether to discard the changes first |
| arrows, `Ctrl+←` `Ctrl+→` (by word), `Home`, `End`, `Backspace`, `Delete` | Edit text |

### Other dialogs

| Dialog | Keys |
|---|---|
| Column name / board name | `Enter` save · `Esc` / click outside cancel |
| Filter prompt (footer) | type to filter (the board updates as you type) · `Enter` apply (empty clears) · `Esc` back to the previous filter |
| Search | type to search · `↑` `↓` / `Ctrl+N` `Ctrl+P` / wheel select · `PgUp` / `PgDn` page · `Enter` / click go to the card · `Esc` / click outside close |
| Card details | `h` show / hide history · `j` `k` / arrows / wheel scroll · `PgUp` / `PgDn` page · `g` / `G` top / bottom · `e` edit · `Esc` / `Enter` / `q` / click outside close |
| Delete confirmation | `y` confirm · any other key cancels |
| Unsaved changes | `y` discard the edits and close the editor · any other key goes back to editing |

### Card history

The card details view (`Enter`) can list the card's history, newest first. It
is hidden by default (only the number of entries is shown); press `h` in the
details view to show or hide it. The choice is kept until you quit. Entries:

- **Created** — and in which column
- **Renamed** — old and new title
- **Description edited**
- **Moved** — from one column to another (reordering within a column is not recorded)

Column names are recorded as they were at the time, so renaming or deleting a
column doesn't change past entries. Saving a card without changing anything
adds no entry. Deleting a card deletes its history. Cards created before
history was added show a single *Created* entry, with its original date.

## Collapsed columns

Press `c` (or click the `▾` in a column's title) to collapse a column you don't
need to see, such as *Done*. It shrinks to a 5-cell strip with `▸` in its top
border, its card count, and its name written top to bottom. The other columns
get the space back, so more of them may fit on screen. Press `c` again (or click
the `▸`) to expand it. The state is saved in the database, so a collapsed
column stays collapsed the next time the board is opened.

While a column is collapsed:

- Its cards are hidden, so `Enter`, `e`, `d` and `Space` do nothing there, and
  `n` asks you to expand the column first.
- You can still move cards into it: drag a card onto the strip, use `H` / `L`
  from the neighbouring column, or carry it there in grab mode. The card is
  added to the end of the column. The strip's border turns yellow while a
  dragged card is over it, and magenta while it holds a grabbed card.

## Search

Press `/` to find a card anywhere on the board. A window lists every card,
best match first. Each result shows its column on the right; `▸` marks a
collapsed column, which is searched too. Type to narrow the list, pick a
result with the arrow keys, and press `Enter` (or click it) to go to the card.
If the card is in a collapsed column, the column is expanded first, and stays
expanded.

- Every term in the query must match, in any order: `csv export` finds
  *Add CSV export*. Besides words, a query can use the terms in
  [Query syntax](#query-syntax), such as `col:done` or `#bug`.
- A word matches the title, or a line of the description (that line is shown
  next to the title). As a last resort it matches the title's letters in order
  with gaps, so `flb` finds *Fix login bug*.
- Matches at the start of a word in the title rank highest, then elsewhere in the
  title, then the description, then letters with gaps. Equal matches stay in
  board order.
- Case is ignored unless the query's words have a capital letter.
- A term that can't be understood (say `created:7d`, which needs `<` or `>`)
  is shown in red at the bottom of the window and left out.

## Filter

Press `f` to show only the cards that match, typed in a prompt in the footer.
The board updates as you type; `Enter` keeps the filter and `Esc` goes back
to the one before. While a filter is set:

- The header shows it in yellow, with how many cards it shows (`3 of 6`).
  Column titles show matching / total cards (`To Do (1/2)`); a column with no
  matching cards says *(no matches)*, and a collapsed column's count turns
  yellow and counts only matching cards.
- Matching is the same as in [Search](#search), including the
  [Query syntax](#query-syntax), except the letters-with-gaps rule: every word
  must appear as typed in the title or description. A term that can't be
  understood is shown in red in the prompt and left out.
- Navigation and moves skip hidden cards, and hidden cards keep their places:
  moving a card down puts it just after the next shown card, `H` / `L` put
  it at the same shown position in the next column, and dropping a card
  into a column with no matching cards adds it to the end.
- A card you create or edit that doesn't match is hidden, and the footer says
  so. The search window (`/`) still finds every card; going to a hidden one
  clears the filter.
- The filter is kept until you clear it (`F`, or `Esc` on the board) or quit.
  It isn't saved.

## Query syntax

The search window and the filter take the same queries: terms separated by
spaces, all of which must match. Put `"double quotes"` around a term to keep
its spaces, and `-` in front of a term to turn it around.

| Term | Matches cards |
|---|---|
| `login`, `"login page"` | with that word / phrase in the title or description |
| `#bug` | tagged `#bug` in the title or description (not `#bugfix`) |
| `col:done`, `col:"in prog"` | in a column whose name contains that (`column:` works too) |
| `has:todo` | with an unchecked task (`- [ ]`) in the description |
| `has:tasks` | with any task list item, checked or not |
| `has:desc` | with a description |
| `created:<7d` | created at most 7 days ago (units: `h`, `d`, `w`) |
| `updated:>2w` | last edited more than 2 weeks ago |
| `moved:<3d` | moved to another column in the last 3 days (never-moved cards don't match) |
| `created:2026-12-01` | created that day (`2026-12`: that month; `2026`: that year), local time |
| `updated:>2026-12-01` | after that day; also `<`, `>=`, `<=` |
| `-col:done`, `-#wontfix` | not in Done, not tagged `#wontfix` |

Examples:

```
#bug -col:done                 open bugs
has:todo col:"in progress"     in progress with tasks left
updated:>2w -col:done          stale cards
login moved:<1d                login cards moved in the last day
```

Keys and tags ignore case. Words follow smart case: they ignore case unless
the query's words have a capital letter. Anything else with a colon, like a
URL, is searched as a word.

## Markdown in descriptions

Card descriptions are stored as typed and shown as Markdown (CommonMark, plus
`~~strikethrough~~` and `- [ ]` / `- [x]` task lists):

| Where | How it looks |
|---|---|
| Card on the board | The first line of the rendered text, plain: `## Repro steps` shows as *Repro steps*, `- [ ] ship` as *☐ ship* |
| Card details (`Enter`) | Rendered: headings, bold / italic / strikethrough, `•` and `1.` lists, `☐` / `☑` tasks, `▎` quotes, code with a `│` gutter, rules, and links with their URL after them |
| Card editor | The text exactly as typed, coloured: markup (`**`, `#`, `` ` ``, a link's URL) is dimmed, so the cursor stays where you typed |

A single line break is kept as a line break (as in GitHub and GitLab comments),
so plain-text descriptions look the same as before. Code blocks are not
highlighted by language.

## Mouse

| Action | Effect |
|---|---|
| Click a card | Select it |
| Click the `▾` / `▸` in a column's title | Collapse / expand the column |
| Double-click a card | View its details (same as `Enter`) |
| Click a search result | Go to that card |
| Click outside the card details | Close them |
| Click the title or description in the card editor | Focus that field |
| Click outside the column or board name dialog | Cancel it, like `Esc` |
| Click outside the card editor | Cancel it, like `Esc` (asks first if there are unsaved changes) |
| Drag a card | Move it. A ghost card follows the cursor, and a yellow line shows where it will land. Release to drop; `Esc` cancels |
| Hold a dragged card at the left/right edge | The board scrolls, so you can drop into columns that are off screen |
| Hold a dragged card at a column's top/bottom | That column scrolls |
| Drag empty space or a column header | Slide the board left / right |
| Wheel over a column | Scroll that column only |
| `Shift`+wheel, or a horizontal wheel | Scroll the board left / right |

## Scrolling

- Columns are at least 28 cells wide (collapsed columns are 5). When they don't all fit, the board scrolls
  sideways. `◀ n` / `n ▶` at the edges show how many columns are hidden, and the
  footer shows `cols a–b of n`.
- Each column scrolls on its own. `▲ n` / `▼ n more` in its border show how many
  cards are hidden above / below.
- When keyboard navigation moves the selection off screen, the view scrolls to
  follow it.

## Data

The database is a plain SQLite file, so you can query it or back it up directly:

```sh
sqlite3 ~/.local/share/scrumboard/board.db \
  'SELECT c.name, i.position, i.title FROM items i JOIN columns c ON c.id = i.column_id
   ORDER BY c.position, i.position'
```

Tables: `columns(id, name, position, collapsed)`,
`items(id, column_id, title, description, position, created_at, updated_at)`, and
`item_events(id, item_id, at, kind, old, new)` (card history; `kind` is
`created`, `title`, `description` or `moved`, and `old`/`new` hold the values
before and after: full text for edits, column names for moves), and
`settings(key, value)` (board-wide settings; `board_name` holds the name).
Positions are kept dense (0, 1, 2, …) within each column, and timestamps are
Unix seconds. The schema version is tracked with `PRAGMA user_version`.

## Development

```sh
cargo test                          # unit + headless end-to-end tests
cargo clippy --all-targets -- -D warnings
```

| Module | Responsibility |
|---|---|
| `main.rs` | CLI, terminal setup/teardown, event loop (50 ms tick for auto-scroll) |
| `db.rs` | SQLite schema, migrations, and all reads/writes |
| `app.rs` | State: board mirror, selection, modes, drag state, layout cache |
| `input.rs` | Key and mouse handling for each mode |
| `ui.rs` | Layout and rendering; end-to-end tests on ratatui's `TestBackend` |
| `viewport.rs` | Scroll math (visible columns, clamping, follow, pan, edge zones) |
| `editor.rs` | Small single/multi-line text editor used in dialogs |
| `markdown.rs` | Markdown in descriptions: editor highlighting, details rendering, card summary |

## License

Copyright (C) 2026 John Long

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. See [LICENSE](LICENSE) for the full text.
