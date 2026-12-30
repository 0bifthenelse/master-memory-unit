use crate::panels::build_inspector_lines;
use crate::tui::inspector::InspectorFacts;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Terminal;
use std::path::Path;

#[test]
fn inspector_lines_are_separate_rows_and_summary_wraps() {
    let facts = InspectorFacts {
        path: "a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r/s/t/u/v".to_string(),
        kind: "Record",
        activity: "Strong (Visible)".to_string(),
        bytes: Some(100),
        tokens: Some(50),
        last_write: Some("2026-01-01T00:00:00Z".to_string()),
        entries: None,
        summary: Some(
            "a long multiword summary string that should wrap across multiple lines \
             because the inspector panel width is narrow enough to cause wrapping"
                .to_string(),
        ),
        hash_prefix: None,
    };

    let lines = build_inspector_lines(Path::new("/srv/memory"), &facts, false);
    let line_texts: Vec<String> = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect();

    // path should be on its own line
    assert!(
        line_texts
            .iter()
            .any(|l| l.contains("path") && l.contains("/srv/memory/a/b")),
        "path should appear with the memory root prefix"
    );
    // type should be on its own line
    assert!(
        line_texts
            .iter()
            .any(|l| l.contains("type") && l.contains("Record")),
        "type line should contain Record"
    );
    // activity should be on its own line
    assert!(
        line_texts
            .iter()
            .any(|l| l.contains("activity") && l.contains("Strong")),
        "activity line should contain Strong"
    );
    // resident combines bytes and tokens
    assert!(
        line_texts
            .iter()
            .any(|l| l.contains("resident") && l.contains("100B") && l.contains("50t")),
        "resident line should contain bytes and tokens"
    );

    // Render through a narrow Paragraph to verify wrapping
    let backend = TestBackend::new(40, 15);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            let para = Paragraph::new(lines.clone()).wrap(Wrap { trim: false });
            frame.render_widget(para, Rect::new(0, 0, 40, 15));
        })
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let rendered: String = buf.content.iter().map(|c| c.symbol()).collect();

    // Summary content appears (not clipped / truncated)
    assert!(
        rendered.contains("multiword"),
        "rendered text should contain summary content"
    );
    assert!(
        rendered.contains("wrapping"),
        "rendered text should contain trailing summary words"
    );
}
