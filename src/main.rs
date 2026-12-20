mod app;
mod db;
mod editor;
mod input;
mod markdown;
mod model;
mod search;
mod ui;
mod viewport;

use std::io::{Write, stdout};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::SetTitle;

use crate::app::App;
use crate::db::Db;

/// A terminal scrum board backed by SQLite.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Path to the SQLite database (default: ~/.local/share/scrumboard/board.db)
    #[arg(long)]
    db: Option<PathBuf>,

    /// Set the board's name (saved in the database; "" clears it). Shown at
    /// the top of the board and in the terminal title. Rename later with `B`.
    #[arg(long)]
    name: Option<String>,
}

/// xterm title stack: save the terminal's title on start, restore it on exit.
/// Terminals without a title stack ignore these.
const PUSH_TITLE: &str = "\x1b[22;0t";
const POP_TITLE: &str = "\x1b[23;0t";

fn restore_title() {
    let mut out = stdout();
    let _ = out.write_all(POP_TITLE.as_bytes());
    let _ = out.flush();
}

fn default_db_path() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "scrumboard")
        .context("could not determine a data directory; pass --db <path>")?;
    Ok(dirs.data_dir().join("board.db"))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let path = match cli.db {
        Some(p) => p,
        None => default_db_path()?,
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    // Printed before the TUI takes over the screen, so it stays in the
    // terminal's normal buffer and is still visible after quitting.
    let shown = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
    if path.exists() {
        eprintln!("scrumboard: loading board {}", shown.display());
    } else {
        eprintln!("scrumboard: creating new board {}", shown.display());
    }
    let db = Db::open(&path)?;
    if let Some(name) = &cli.name {
        db.set_board_name(name.trim())?;
    }
    let mut app = App::new(db)?;
    if let Some(stem) = path.file_stem() {
        app.default_name = stem.to_string_lossy().into_owned();
    }

    // ratatui::init installs a panic hook that restores the terminal; layer
    // one on top that also turns mouse capture back off.
    let mut terminal = ratatui::init();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        restore_title();
        previous_hook(info);
    }));
    execute!(stdout(), EnableMouseCapture)?;
    stdout().write_all(PUSH_TITLE.as_bytes())?;

    let result = run(&mut terminal, &mut app);

    let _ = execute!(stdout(), DisableMouseCapture);
    restore_title();
    ratatui::restore();
    result
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let mut title = String::new();
    while !app.should_quit {
        // Keep the terminal/tab title in step with the board name.
        let wanted = app.window_title();
        if wanted != title {
            execute!(stdout(), SetTitle(&wanted))?;
            title = wanted;
        }
        terminal.draw(|f| ui::draw(f, app))?;
        // Poll with a timeout so auto-scroll keeps going while the mouse is still.
        if event::poll(Duration::from_millis(50))? {
            app.handle_event(event::read()?);
        }
        app.tick();
    }
    Ok(())
}
