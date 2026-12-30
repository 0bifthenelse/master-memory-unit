use crate::activity;
use crate::commands::open_store_or_exit;
use crate::render::{render_help, render_tui};
use crate::tui::graph::{GraphKey, GraphView};
use crate::tui::{TuiApp, TuiConfig};
use crate::tui_state;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use mmu_core::PathPolicy;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io;
use std::time::Duration;

// ── Input modes ──────────────────────────────────────────────────────────
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InputMode {
    Normal,
    Filter {
        draft: String,
        original: Option<String>,
    },
    ConfirmTrash {
        path: String,
    },
}

/// Runs the interactive memory observatory TUI.
pub(crate) fn run_tui() -> io::Result<()> {
    let store = open_store_or_exit();
    let policy = PathPolicy::new(store.root());
    let mut app = TuiApp::new(store, policy, TuiConfig::default());

    // Enable live filesystem watcher
    app.enable_watcher();

    // Enable MCP activity trace bus (best-effort)
    app.enable_activity_bus();

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let supports_truecolor = activity::supports_true_color();
    let mut input_mode = InputMode::Normal;

    let result = (|| -> io::Result<()> {
        let mut needs_redraw = true;
        let mut was_moving = false;

        loop {
            // ── Tick: process events before render ──────────────────
            let activity_changed = app.drain_activity_events();
            app.activity.expire_stale();
            let notification_expired = app.check_notification_expiry();
            let moving = app.is_moving();

            // ── Render only on change or while something moves ──────
            if needs_redraw || activity_changed || notification_expired || moving || was_moving {
                terminal.draw(|frame| {
                    render_tui(frame, &mut app, &input_mode, supports_truecolor);
                    if app.show_help {
                        render_help(frame, supports_truecolor);
                    }
                })?;
                needs_redraw = false;
            }
            // Draw once more when movement ends, then rest until input.
            was_moving = moving;

            // ── Input with 100 ms poll while moving, else 250 ms ────
            let poll_ms = if moving { 100 } else { 250 };
            if !event::poll(Duration::from_millis(poll_ms))? {
                continue;
            }

            let key = match event::read()? {
                Event::Resize(..) => {
                    needs_redraw = true;
                    continue;
                }
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    needs_redraw = true;
                    key
                }
                _ => continue,
            };

            if let Some(view) = &mut app.graph {
                match view.press(key.code, &app.store, &app.policy) {
                    GraphKey::Stay => {}
                    GraphKey::ToggleHelp => app.show_help = !app.show_help,
                    GraphKey::Leave if app.show_help => app.show_help = false,
                    GraphKey::Leave => app.graph = None,
                }
                continue;
            }

            match &mut input_mode {
                InputMode::Filter { draft, original } => match key.code {
                    KeyCode::Enter => {
                        app.apply_filter(draft);
                        input_mode = InputMode::Normal;
                    }
                    KeyCode::Esc => {
                        if let Some(orig) = original.take() {
                            app.apply_filter(&orig);
                        } else {
                            app.apply_filter("");
                        }
                        input_mode = InputMode::Normal;
                    }
                    KeyCode::Backspace => {
                        draft.pop();
                    }
                    KeyCode::Char(c) => {
                        draft.push(c);
                    }
                    _ => {}
                },
                InputMode::ConfirmTrash { path: trash_path } => match key.code {
                    KeyCode::Char('y') | KeyCode::Enter => {
                        // Find and delete the record by path
                        let idx = app.tree.entries.iter().position(|e| e.path == *trash_path);
                        if let Some(i) = idx {
                            let old_sel = app.tree.selected;
                            app.tree.selected = i;
                            if app.tree.delete_selected(&app.store) {
                                app.set_notification(format!("TRASHED: {trash_path}"));
                                app.visible_count = app.tree.entries.len();
                                // Clamp selection
                                if app.tree.selected >= app.tree.entries.len()
                                    && !app.tree.entries.is_empty()
                                {
                                    app.tree.selected = app.tree.entries.len() - 1;
                                }
                            } else {
                                app.tree.selected = old_sel;
                                app.set_notification("FAILED TO TRASH RECORD".to_string());
                            }
                        }
                        input_mode = InputMode::Normal;
                    }
                    KeyCode::Char('n') | KeyCode::Esc => {
                        input_mode = InputMode::Normal;
                    }
                    _ => {}
                },
                InputMode::Normal => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Down | KeyCode::Char('j') => app.tree.move_down(),
                    KeyCode::Up | KeyCode::Char('k') => app.tree.move_up(),
                    KeyCode::Enter => {
                        app.tree.toggle_expand(&app.store);
                        app.visible_count = app.tree.entries.len();
                    }
                    KeyCode::Char('g') => app.graph = Some(GraphView::open(&app)),
                    KeyCode::Char('d') => {
                        // Toggle inspector
                        app.show_detail = !app.show_detail;
                        app.set_notification(if app.show_detail {
                            "INSPECTOR ON".to_string()
                        } else {
                            "INSPECTOR OFF".to_string()
                        });
                    }
                    KeyCode::Char('x') => {
                        // Enter ConfirmTrash mode (only for memory rows)
                        if let Some(entry) = app.tree.selected_entry() {
                            if entry.kind == tui_state::TreeEntryKind::Memory {
                                input_mode = InputMode::ConfirmTrash {
                                    path: entry.path.clone(),
                                };
                            }
                        }
                    }
                    KeyCode::Char('?') | KeyCode::Char('h') => {
                        app.show_help = !app.show_help;
                    }
                    KeyCode::Char('r') => {
                        app.refresh_tree();
                        app.set_notification("TREE REFRESHED".to_string());
                    }
                    KeyCode::Char('a') => {
                        app.config.animation_enabled = !app.config.animation_enabled;
                        app.set_notification(format!(
                            "ANIMATION {}",
                            if app.config.animation_enabled {
                                "ON"
                            } else {
                                "OFF"
                            }
                        ));
                    }
                    KeyCode::Char('/') => {
                        // Enter filter mode
                        let original = app.config.filter.clone();
                        input_mode = InputMode::Filter {
                            draft: String::new(),
                            original,
                        };
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}
