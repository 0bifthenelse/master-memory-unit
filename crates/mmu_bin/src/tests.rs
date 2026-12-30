use crate::render::render_tui;
use crate::terminal::InputMode;
use crate::tui::{TuiApp, TuiConfig};
use mmu_core::path_policy::PathPolicy;
use mmu_core::persistent::MemoryStore;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::path::{Path, PathBuf};

mod layout;
mod map;
mod panels;
mod render;

fn temp_app_and_store() -> (TuiApp, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mmu_cli_render_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::open(&dir).unwrap();
    let policy = PathPolicy::new(store.root());
    let app = TuiApp::new(store, policy, TuiConfig::default());
    (app, dir)
}

/// Helper: extract display text from a rendered buffer.
fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
    let mut s = String::with_capacity(buf.area.width as usize * buf.area.height as usize);
    for cell in &buf.content {
        s.push_str(cell.symbol());
    }
    s
}

/// Helper: render then extract text.
fn render_text(app: &mut TuiApp, w: u16, h: u16, mode: &InputMode, tc: bool) -> String {
    let buf = render_frame(app, w, h, mode, tc);
    buffer_text(&buf)
}

/// Render one frame through TestBackend and return the buffer.
fn render_frame(
    app: &mut TuiApp,
    width: u16,
    height: u16,
    mode: &InputMode,
    tc: bool,
) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            render_tui(frame, app, mode, tc);
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn seed_namespace(app: &mut TuiApp, name: &str) {
    let record = mmu_core::MemoryRecord::new(
        format!("{}/RECORD", name),
        "agent:test".to_string(),
        "TEST".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    app.store
        .write_record_atomic(Path::new(&format!("{}/RECORD", name)), &record)
        .unwrap();
}
