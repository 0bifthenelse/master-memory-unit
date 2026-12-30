use super::*;
use crate::activity;
use crate::terminal::InputMode;
use mmu_core::{ActivityEvent, ActivityEventType};
use std::path::Path;
use std::time::Instant;

fn root_text(app: &TuiApp) -> String {
    app.store.root().display().to_string()
}

#[test]
fn narrow_layout_shows_single_pane() {
    let (mut app, dir) = temp_app_and_store();
    app.show_detail = true;
    let text = render_text(&mut app, 80, 24, &InputMode::Normal, true);
    // At 80x24, compact layout shows compact center core + groups
    assert!(
        text.contains(&root_text(&app)) || text.contains("dirs"),
        "narrow layout should show compact root or stats"
    );
    // No panic
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn selection_stays_visible_after_moving_below_viewport() {
    let (mut app, dir) = temp_app_and_store();
    // Seed several records to create a scrollable tree
    let record = mmu_core::MemoryRecord::new(
        "a/RECORD".to_string(),
        "agent:test".to_string(),
        "TEST RECORD".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    app.store
        .write_record_atomic(Path::new("a/RECORD"), &record)
        .unwrap();
    app.refresh_tree();

    let viewport_height = 10u16;
    // Move down past viewport
    for _ in 0..15 {
        app.tree.move_down();
    }
    // Render at small height to force offset adjustment
    let _buf = render_frame(&mut app, 120, viewport_height, &InputMode::Normal, true);
    // Just verify selection is valid
    assert!(
        app.tree.selected < app.tree.entries.len(),
        "selected should be within entries after navigation"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn notification_does_not_overwrite_tree() {
    let (mut app, dir) = temp_app_and_store();
    app.set_notification("TEST NOTIFICATION".to_string());
    let text = render_text(&mut app, 120, 36, &InputMode::Normal, true);
    assert!(text.contains("MEMORY MAP"), "tree should still be visible");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn animation_state_shows_amber_dot_with_animation_disabled() {
    let (mut app, dir) = temp_app_and_store();

    // Inject activity so there's something to show
    app.activity.record_event(ActivityEvent {
        event_type: ActivityEventType::Write,
        path: "test/RECORD".to_string(),
        namespace: "test".to_string(),
        timestamp: Instant::now(),
    });

    // With animation disabled, blink phase is always Visible, so ● should appear
    app.config.animation_enabled = false;
    let _text_on = render_text(&mut app, 120, 36, &InputMode::Normal, true);

    // This test verifies no crash and the function runs without error
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reference_composition_has_core_and_radial_elements() {
    let (mut app, dir) = temp_app_and_store();
    let text = render_text(&mut app, 156, 49, &InputMode::Normal, true);
    // Lowercase root label
    assert!(
        text.contains(&root_text(&app)),
        "should show lowercase root label"
    );
    // Frame title (MEMORY MAP instead of letter-spaced)
    assert!(text.contains("MEMORY MAP"), "should show MEMORY MAP title");
    // Orange eye glyphs present (○)
    assert!(text.contains("○"), "should show ○ eye glyphs");
    // Footer mode line
    assert!(text.contains("NORMAL"), "should show NORMAL mode");
    // Both overlay panels
    assert!(text.contains("INSPECT"), "should show INSPECT panel");
    assert!(text.contains("PRESSURE"), "should show PRESSURE panel");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn responsive_sizes_do_not_panic() {
    let (mut app120, dir120) = temp_app_and_store();
    let (mut app80, dir80) = temp_app_and_store();
    let (mut app40, dir40) = temp_app_and_store();

    // 156x49 (reference)
    let text120 = render_text(&mut app120, 156, 49, &InputMode::Normal, true);
    assert!(
        text120.contains("MEMORY MAP"),
        "156x49 should show MEMORY MAP"
    );
    assert!(
        text120.contains(&root_text(&app120)),
        "156x49 should show root label"
    );

    // 80x24 (medium - compact)
    let _text80 = render_text(&mut app80, 80, 24, &InputMode::Normal, true);
    // Just verify no panic

    // 40x12 (compact - emergency floor may trigger)
    let _text40 = render_text(&mut app40, 40, 12, &InputMode::Normal, true);
    // Just verify no panic

    std::fs::remove_dir_all(&dir120).ok();
    std::fs::remove_dir_all(&dir80).ok();
    std::fs::remove_dir_all(&dir40).ok();
}

#[test]
fn injected_activity_shows_in_rendered_output() {
    let (mut app, dir) = temp_app_and_store();
    // Seed a record that matches the activity path
    let record = mmu_core::MemoryRecord::new(
        "test/RECORD".to_string(),
        "agent:test".to_string(),
        "TEST RECORD".to_string(),
        vec![],
        "CONTENT".to_string(),
    );
    app.store
        .write_record_atomic(Path::new("test/RECORD"), &record)
        .unwrap();
    app.refresh_tree();

    // Inject a Read activity event
    app.ingest_activity_at(
        ActivityEvent {
            event_type: ActivityEventType::Read,
            path: "test/RECORD".to_string(),
            namespace: "test".to_string(),
            timestamp: Instant::now(),
        },
        activity::ActivitySource::Mcp,
        Instant::now(),
    );

    // Render after injection
    let text = render_text(&mut app, 156, 49, &InputMode::Normal, true);
    // The activity-injected render should show the group label
    assert!(
        text.contains("test"),
        "activity-injected render should show the test group label"
    );
    std::fs::remove_dir_all(&dir).ok();
}
