#!/usr/bin/env bash
set -euo pipefail

UNIT_DIR="/master/memory/unit"
SOURCE_DIR="$UNIT_DIR/source"
BIN_DIR="$UNIT_DIR/bin"
WORKSPACE_MARKER_PREFIX="mmu_disposable_build_"

cleanup_stale_workspaces() {
    find "${TMPDIR:-/tmp}" -maxdepth 1 -type d -name "${WORKSPACE_MARKER_PREFIX}*" -mmin +60 -exec rm -rf {} + 2>/dev/null || true
}

if [ "${1:-}" = "clean" ]; then
    cleanup_stale_workspaces
    exit 0
fi

cleanup_stale_workspaces

WORKDIR="$(mktemp -d -t "${WORKSPACE_MARKER_PREFIX}XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT

mkdir -p "$WORKDIR/crates/mmu_core/src" "$WORKDIR/crates/mmu_bin/src" "$WORKDIR/crates/mmu_mcp/src" "$WORKDIR/crates/mmu_short_mcp/src" "$WORKDIR/crates/mmu_imc_mcp/src"

cp "$SOURCE_DIR/CARGO_TOML" "$WORKDIR/Cargo.toml"
cp "$SOURCE_DIR/CARGO_TOML_CORE" "$WORKDIR/crates/mmu_core/Cargo.toml"
cp "$SOURCE_DIR/CARGO_TOML_BIN" "$WORKDIR/crates/mmu_bin/Cargo.toml"
cp "$SOURCE_DIR/CARGO_TOML_MCP" "$WORKDIR/crates/mmu_mcp/Cargo.toml"
cp "$SOURCE_DIR/CARGO_TOML_SHORT_MCP" "$WORKDIR/crates/mmu_short_mcp/Cargo.toml"
cp "$SOURCE_DIR/CARGO_TOML_IMC" "$WORKDIR/crates/mmu_imc_mcp/Cargo.toml"
if [ -f "$SOURCE_DIR/CARGO_LOCK" ]; then
    cp "$SOURCE_DIR/CARGO_LOCK" "$WORKDIR/Cargo.lock"
fi

cp "$SOURCE_DIR/ACTIVITY" "$WORKDIR/crates/mmu_core/src/activity.rs"
cp "$SOURCE_DIR/CORE" "$WORKDIR/crates/mmu_core/src/lib.rs"
cp "$SOURCE_DIR/PATH_POLICY" "$WORKDIR/crates/mmu_core/src/path_policy.rs"
cp "$SOURCE_DIR/PATHS" "$WORKDIR/crates/mmu_core/src/paths.rs"
cp "$SOURCE_DIR/RECORD" "$WORKDIR/crates/mmu_core/src/record.rs"
cp "$SOURCE_DIR/PERSISTENT" "$WORKDIR/crates/mmu_core/src/persistent.rs"
cp "$SOURCE_DIR/INDEX_FMT" "$WORKDIR/crates/mmu_core/src/index.rs"
cp "$SOURCE_DIR/VALIDATION" "$WORKDIR/crates/mmu_core/src/validation.rs"
cp "$SOURCE_DIR/SEARCH" "$WORKDIR/crates/mmu_core/src/search.rs"
cp "$SOURCE_DIR/CONTEXT" "$WORKDIR/crates/mmu_core/src/context.rs"
cp "$SOURCE_DIR/SHORT_MEMORY" "$WORKDIR/crates/mmu_core/src/short_memory.rs"
cp "$SOURCE_DIR/PROMPT_GRAMMAR" "$WORKDIR/crates/mmu_core/src/prompt_grammar.rs"
cp "$SOURCE_DIR/PROMPT_EXEC" "$WORKDIR/crates/mmu_core/src/prompt_exec.rs"
cp "$SOURCE_DIR/TUI" "$WORKDIR/crates/mmu_core/src/tui.rs"
cp "$SOURCE_DIR/TUI_STATE" "$WORKDIR/crates/mmu_core/src/tui_state.rs"
cp "$SOURCE_DIR/LOCKS" "$WORKDIR/crates/mmu_core/src/locks.rs"
cp "$SOURCE_DIR/MARKDOWN" "$WORKDIR/crates/mmu_core/src/markdown.rs"
cp "$SOURCE_DIR/JOURNAL" "$WORKDIR/crates/mmu_core/src/journal.rs"
cp "$SOURCE_DIR/LEAK_AUDIT" "$WORKDIR/crates/mmu_core/src/leak_audit.rs"
cp "$SOURCE_DIR/WATCHER" "$WORKDIR/crates/mmu_core/src/watcher.rs"
cp "$SOURCE_DIR/ACTIVITY_BUS" "$WORKDIR/crates/mmu_core/src/activity_bus.rs"
cp "$SOURCE_DIR/CLI" "$WORKDIR/crates/mmu_bin/src/main.rs"
cp "$SOURCE_DIR/MCP" "$WORKDIR/crates/mmu_mcp/src/main.rs"
cp "$SOURCE_DIR/SHORT_MCP" "$WORKDIR/crates/mmu_short_mcp/src/main.rs"
cp "$SOURCE_DIR/IMC" "$WORKDIR/crates/mmu_imc_mcp/src/main.rs"

# Qt frontend crate (mmu_qt)
mkdir -p "$WORKDIR/crates/mmu_qt/src"
cp "$SOURCE_DIR/QT_MAIN"       "$WORKDIR/crates/mmu_qt/src/main.rs"
cp "$SOURCE_DIR/QT_CARGO_TOML" "$WORKDIR/crates/mmu_qt/Cargo.toml"
cp "$SOURCE_DIR/QT_BUILD"      "$WORKDIR/crates/mmu_qt/build.rs"

cd "$WORKDIR"

cargo fmt --all
cargo check --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace --release

RECOVERY_PERF_GATE_OUTPUT="$(python3 "$SOURCE_DIR/RECOVERY_PERF_TEST.py" "$WORKDIR/target/release/master_memory_unit")"
printf '%s\n' "$RECOVERY_PERF_GATE_OUTPUT"
printf '%s\n' "$RECOVERY_PERF_GATE_OUTPUT" | tail -1 | grep -q '^PASS:' || {
    echo "RECOVERY PERF GATE FAILED" >&2
    exit 1
}

mkdir -p "$BIN_DIR"
install -m 0700 "$WORKDIR/target/release/memory_unit" "$BIN_DIR/MEMORY_UNIT"
install -m 0700 "$WORKDIR/target/release/master_memory_unit" "$BIN_DIR/MASTER_MEMORY_UNIT"
install -m 0700 "$WORKDIR/target/release/master_short_memory_unit" "$BIN_DIR/MASTER_SHORT_MEMORY_UNIT"
install -m 0700 "$WORKDIR/target/release/master_memory_unit_imc" "$BIN_DIR/MASTER_MEMORY_UNIT_IMC"

# Qt frontend: standalone build (needs PKG_CONFIG_PATH for Qt6)
if [ -d "$SOURCE_DIR/QT_QML" ]; then
    mkdir -p "$WORKDIR/crates/mmu_qt/qml"
    cp "$SOURCE_DIR/QT_QML"/*.qml "$WORKDIR/crates/mmu_qt/qml/"
    if [ -d "$SOURCE_DIR/QT_QML_TESTS" ] \
       && pkg-config --exists Qt6QuickTest Qt6QuickControls2; then
        c++ -x c++ -std=c++17 -fPIC -pie "$SOURCE_DIR/QT_TEST_MAIN" \
            -o "$WORKDIR/mmu_qml_tests" \
            $(pkg-config --cflags --libs Qt6QuickTest Qt6QuickControls2)
        QT_QPA_PLATFORM=offscreen \
        QT_QUICK_BACKEND=software \
        QML_IMPORT_PATH="$WORKDIR/crates/mmu_qt/qml" \
        "$WORKDIR/mmu_qml_tests" \
            -input "$SOURCE_DIR/QT_QML_TESTS"
        echo "QT TESTS OK"
    fi
    PKG_CONFIG_PATH="/usr/lib64/pkgconfig:${PKG_CONFIG_PATH:-}" \
        cargo build -p mmu_qt
    if [ -x "$WORKDIR/target/debug/mmu_qt" ]; then
        FRAME_PROBE_OUTPUT="$(
            MMU_ROOT="$WORKDIR/frame_probe_root" \
            MMU_QML_DIR="$WORKDIR/crates/mmu_qt/qml" \
            QT_QPA_PLATFORM=offscreen \
            QT_QUICK_BACKEND=software \
            "$WORKDIR/target/debug/mmu_qt" \
                --headless \
                --headless-size=1280x800 \
                --headless-wait-ms=1400 \
                --dev-frame-probe 2>&1
        )"
        printf '%s\n' "$FRAME_PROBE_OUTPUT"
        FRAME_PROBE_JSON="$(
            printf '%s\n' "$FRAME_PROBE_OUTPUT" \
                | sed -n 's/^qml: MMU_HEADLESS //p'
        )"
        FRAME_PROBE_JSON="$FRAME_PROBE_JSON" python3 - <<'PY'
import json
import os

state = json.loads(os.environ["FRAME_PROBE_JSON"])
stats = state["matrixFrameStats"]
fps = stats["averageFps"]
assert stats["driverCount"] == 1, stats
assert stats["frameCount"] >= 50, stats
assert 50.0 <= fps <= 70.0, stats
assert stats["maximumAppliedDelta"] <= 0.050001, stats
print(f"QT MATRIX OK -> {fps:.2f} FPS, {stats['frameCount']} frames")
PY
        python3 "$SOURCE_DIR/QT_CAROUSEL_TEST.py" \
            --qt-binary "$WORKDIR/target/debug/mmu_qt" \
            --mcp-binary "$WORKDIR/target/release/master_memory_unit" \
            --qml-dir "$WORKDIR/crates/mmu_qt/qml" \
            --artifacts "${MMU_CAROUSEL_ARTIFACTS:-/tmp/mmu_qt_carousel_artifacts}"
        python3 "$SOURCE_DIR/QT_NAV_ACTIVITY_TEST.py" \
            --qt-binary "$WORKDIR/target/debug/mmu_qt" \
            --mcp-binary "$WORKDIR/target/release/master_memory_unit" \
            --qml-dir "$WORKDIR/crates/mmu_qt/qml" \
            --artifacts "${MMU_NAV_ACTIVITY_ARTIFACTS:-/tmp/mmu_qt_nav_activity_artifacts}"
        python3 "$SOURCE_DIR/QT_RECONCILIATION_STRESS_TEST.py" \
            --qt-binary "$WORKDIR/target/debug/mmu_qt" \
            --mcp-binary "$WORKDIR/target/release/master_memory_unit" \
            --qml-dir "$WORKDIR/crates/mmu_qt/qml" \
            --artifacts "${MMU_RECONCILIATION_ARTIFACTS:-/tmp/mmu_qt_reconciliation_stress}"
    fi
    if PKG_CONFIG_PATH="/usr/lib64/pkgconfig:${PKG_CONFIG_PATH:-}" \
       cargo build --release -p mmu_qt 2>/dev/null; then
        install -m 0700 "$WORKDIR/target/release/mmu_qt" "$BIN_DIR/MEMORY_QT"
        mkdir -p "$BIN_DIR/qml"
        cp "$SOURCE_DIR/QT_QML"/*.qml "$BIN_DIR/qml/"
        echo "QT OK -> $BIN_DIR/MEMORY_QT"
    else
        echo "QT BUILD SKIPPED (qmetaobject or Qt6 pkgconfig not available)"
    fi
fi

echo "BUILD OK -> $BIN_DIR/MEMORY_UNIT, $BIN_DIR/MASTER_MEMORY_UNIT, $BIN_DIR/MASTER_SHORT_MEMORY_UNIT, $BIN_DIR/MASTER_MEMORY_UNIT_IMC"
