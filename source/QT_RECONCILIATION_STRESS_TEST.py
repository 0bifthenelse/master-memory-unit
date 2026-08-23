#!/usr/bin/env python3
"""Deterministic Qt reconciliation/mutation responsiveness probe."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
from typing import Any


def rpc(request_id: int, name: str, arguments: dict[str, Any]) -> str:
    return json.dumps({"jsonrpc": "2.0", "id": request_id, "method": "tools/call",
                       "params": {"name": name, "arguments": arguments}})


def call_mcp(binary: Path, fixture: Path, requests: list[str]) -> None:
    completed = subprocess.run([str(binary)], input="\n".join(requests) + "\n", text=True,
        capture_output=True, env={**os.environ, "MMU_ROOT": str(fixture)}, timeout=90)
    assert completed.returncode == 0, (completed.stdout, completed.stderr)
    responses = [json.loads(line) for line in completed.stdout.splitlines() if line.strip()]
    assert len(responses) == len(requests), (len(responses), len(requests), completed.stderr)
    assert all("result" in item and item["result"].get("isError") is False for item in responses), responses


def parse_state(stderr: str) -> dict[str, Any]:
    prefix = "qml: MMU_HEADLESS "
    records = [line for line in stderr.splitlines() if line.startswith(prefix)]
    assert len(records) == 1, records
    return json.loads(records[0][len(prefix):])


def mutate(binary: Path, fixture: Path) -> None:
    time.sleep(0.15)
    writes = [rpc(i, "memory_write", {"path": f"stress/ITEM_{i:03d}",
        "summary": "STRESS RECORD", "content": f"STRESS CONTENT {i}",
        "agent": "agent:qt-reconciliation-stress", "tags": ["qt", "stress"]})
        for i in range(1, 101)]
    call_mcp(binary, fixture, writes)
    appends = [rpc(1000 + i, "memory_append", {"path": f"stress/ITEM_{i:03d}",
        "text": "\nUPDATED", "agent": "agent:qt-reconciliation-stress",
        "expected_revision": 1})
        for i in range(1, 21)]
    call_mcp(binary, fixture, appends)
    deletes = [rpc(2000 + i, "memory_delete", {"path": f"stress/ITEM_{i:03d}",
        "agent": "agent:qt-reconciliation-stress"})
        for i in range(21, 41)]
    call_mcp(binary, fixture, deletes)
    recreates = [rpc(3000 + i, "memory_write", {"path": f"stress/ITEM_{i:03d}",
        "summary": "RECREATED RECORD", "content": "RECREATED CONTENT",
        "agent": "agent:qt-reconciliation-stress", "tags": ["qt", "stress"]})
        for i in range(21, 41)]
    call_mcp(binary, fixture, recreates)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qt-binary", required=True, type=Path)
    parser.add_argument("--mcp-binary", required=True, type=Path)
    parser.add_argument("--qml-dir", required=True, type=Path)
    parser.add_argument("--artifacts", type=Path, default=Path("/tmp/mmu_qt_reconciliation_stress"))
    args = parser.parse_args()
    artifacts = args.artifacts.resolve()
    if artifacts.exists(): shutil.rmtree(artifacts)
    artifacts.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix="mmu_qt_reconcile_fixture_") as directory:
        fixture = Path(directory)
        call_mcp(args.mcp_binary.resolve(), fixture, [rpc(1, "memory_write", {
            "path": "alpha/INITIAL", "summary": "INITIAL RECORD", "content": "INITIAL CONTENT",
            "agent": "agent:qt-reconciliation-stress", "tags": ["qt"]})])
        screenshot = artifacts / "stress.png"
        command = [str(args.qt_binary.resolve()), "--headless", "--dev-frame-probe",
            "--headless-size=1280x800", "--headless-wait-ms=6500",
            "--headless-keys=" + "hljk" * 40, f"--headless-screenshot={screenshot}"]
        process = subprocess.Popen(command, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            env={**os.environ, "MMU_ROOT": str(fixture), "MMU_QML_DIR": str(args.qml_dir.resolve()),
                 "QT_QPA_PLATFORM": "offscreen", "QT_QUICK_BACKEND": "software"})
        worker = threading.Thread(target=mutate, args=(args.mcp_binary.resolve(), fixture), daemon=True)
        worker.start()
        deadline = time.monotonic() + 35.0
        try:
            stdout, stderr = process.communicate(timeout=max(0.1, deadline - time.monotonic()))
        except subprocess.TimeoutExpired as error:
            process.kill()
            stdout, stderr = process.communicate()
            worker.join()
            raise AssertionError(
                f"Qt stress deadline exceeded (mutation_alive={worker.is_alive()})\n"
                f"stdout={stdout}\nstderr={stderr}"
            ) from error
        worker.join()
        assert not worker.is_alive(), "mutation thread did not finish"
        assert "MMU_QT_READY" in stderr and "MMU_QT_CLEANUP_DONE" in stderr, stderr
        assert process.returncode == 0, (stdout, stderr)
        state = parse_state(stderr)
        assert state["screenshotSaved"] is True and screenshot.is_file() and screenshot.stat().st_size > 0, state
        roots = state["rootOrder"]
        assert roots == sorted(set(roots)), roots
        assert roots == ["alpha", "stress"], roots
        assert state["keyboardFocusValid"] is True, state
        assert not state["selectedPath"] or state["selectedPath"].split("/")[0] in roots, state
        diagnostics = state["reconciliationDiagnostics"]
        assert diagnostics["appliedGeneration"] <= diagnostics["requestedGeneration"], diagnostics
        assert diagnostics["guiOverBudget"] is False, diagnostics
        reconcile_lines = [line for line in stderr.splitlines() if line.startswith("MMU_RECONCILE ")]
        (artifacts / "stderr.log").write_text(stderr, encoding="utf-8")
        (artifacts / "state.json").write_text(json.dumps(state, indent=2), encoding="utf-8")
        print("QT RECONCILIATION STRESS OK -> " + json.dumps(diagnostics, sort_keys=True))


if __name__ == "__main__":
    main()
