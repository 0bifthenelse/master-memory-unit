#!/usr/bin/env python3
"""End-to-end navigation boundaries and activity-lane probe for MMU Qt."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import tempfile
import time
from typing import Any, Callable

from PIL import Image, ImageChops

ROOTS = ["alpha", "empty", "omega"]


def rpc(request_id: int, name: str, arguments: dict[str, Any]) -> str:
    return json.dumps({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })


def call_mcp(mcp_binary: Path, fixture: Path, requests: list[str]) -> list[dict[str, Any]]:
    completed = subprocess.run(
        [str(mcp_binary)], input="\n".join(requests) + "\n", text=True,
        capture_output=True, check=True,
        env={**os.environ, "MMU_ROOT": str(fixture)},
        timeout=max(60, len(requests) * 3),
    )
    responses = [json.loads(line) for line in completed.stdout.splitlines() if line.strip()]
    assert len(responses) == len(requests), (completed.stdout, completed.stderr)
    assert all(
        "result" in response and response["result"].get("isError") is False
        for response in responses
    ), responses
    return responses


def seed_fixture(mcp_binary: Path, fixture: Path) -> None:
    writes = [
        ("alpha/A_FIRST", "FIRST ALPHA ENTRY"),
        ("alpha/FAST_A", "FAST ALPHA A"),
        ("alpha/FAST_B", "FAST ALPHA B"),
        ("alpha/FAST_C", "FAST ALPHA C"),
        ("alpha/folder/B_MIDDLE", "NESTED ALPHA ENTRY"),
        ("alpha/folder/deep/Z_FINAL", "FINAL NESTED ALPHA ENTRY"),
        ("omega/WRITE_TARGET", "OMEGA WRITE TARGET"),
    ]
    call_mcp(mcp_binary, fixture, [
        rpc(index, "memory_write", {
            "path": path, "summary": summary, "content": summary,
            "agent": "agent:qt-nav-activity-test", "tags": ["qt", "probe"],
        })
        for index, (path, summary) in enumerate(writes, start=1)
    ])
    (fixture / "empty").mkdir(parents=True, exist_ok=True)
    call_mcp(mcp_binary, fixture, [rpc(100, "memory_reindex", {"namespace": ""})])


def parse_state(stderr: str) -> dict[str, Any]:
    prefix = "qml: MMU_HEADLESS "
    records = [line for line in stderr.splitlines() if line.startswith(prefix)]
    assert len(records) == 1, records
    return json.loads(records[0][len(prefix):])


def run_probe(
    qt_binary: Path,
    mcp_binary: Path,
    qml_dir: Path,
    fixture: Path,
    artifacts: Path,
    name: str,
    *,
    keys: str = "",
    wait_ms: int = 300,
    no_animation: bool = False,
    activity_requests: list[str] | None = None,
    activity_delay: float = 0.18,
    activity_batches: list[tuple[float, list[str]]] | None = None,
    filesystem_action: Callable[[Path], None] | None = None,
    filesystem_delay: float = 0.18,
) -> dict[str, Any]:
    screenshot = artifacts / f"{name}.png"
    command = [
        str(qt_binary), "--headless", "--headless-size=1280x800",
        f"--headless-keys={keys}", f"--headless-wait-ms={wait_ms}",
        f"--headless-screenshot={screenshot}",
    ]
    if no_animation:
        command.append("--no-animation")
    process = subprocess.Popen(
        command, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env={
            **os.environ, "MMU_ROOT": str(fixture), "MMU_QML_DIR": str(qml_dir),
            "QT_QPA_PLATFORM": "offscreen", "QT_QUICK_BACKEND": "software",
        },
    )
    started = time.monotonic()
    deadline = started + max(40.0, wait_ms / 1000 + 20)
    readiness_deadline = min(deadline, started + 10.0)
    pre_ready_stderr: list[str] = []
    ready_at: float | None = None
    selector = selectors.DefaultSelector()
    assert process.stderr is not None
    selector.register(process.stderr, selectors.EVENT_READ)
    try:
        while time.monotonic() < readiness_deadline:
            events = selector.select(max(0.0, readiness_deadline - time.monotonic()))
            if not events:
                break
            line = process.stderr.readline()
            if not line:
                break
            pre_ready_stderr.append(line)
            if "MMU_QT_READY" in line:
                ready_at = time.monotonic()
                break
    finally:
        selector.close()
    if ready_at is None:
        process.kill()
        stdout, remaining_stderr = process.communicate()
        complete_stderr = "".join(pre_ready_stderr) + (remaining_stderr or "")
        raise AssertionError(
            f"Qt readiness deadline exceeded\nstdout={stdout}\nstderr={complete_stderr}"
        )
    if activity_batches:
        for delay, requests in activity_batches:
            time.sleep(max(0, delay - (time.monotonic() - ready_at)))
            call_mcp(mcp_binary, fixture, requests)
    elif activity_requests:
        time.sleep(max(0, activity_delay - (time.monotonic() - ready_at)))
        call_mcp(mcp_binary, fixture, activity_requests)
    if filesystem_action:
        time.sleep(max(0, filesystem_delay - (time.monotonic() - ready_at)))
        filesystem_action(fixture)
    try:
        stdout, remaining_stderr = process.communicate(
            timeout=max(0.1, deadline - time.monotonic())
        )
    except subprocess.TimeoutExpired as error:
        process.kill()
        stdout, remaining_stderr = process.communicate()
        complete_stderr = "".join(pre_ready_stderr) + (remaining_stderr or "")
        raise AssertionError(
            f"Qt probe deadline exceeded\nstdout={stdout}\nstderr={complete_stderr}"
        ) from error
    stderr = "".join(pre_ready_stderr) + (remaining_stderr or "")
    assert "MMU_QT_READY" in stderr and "MMU_QT_CLEANUP_DONE" in stderr, stderr
    assert process.returncode == 0, (stdout, stderr)
    state = parse_state(stderr)
    assert state["screenshotSaved"] is True, state
    assert state["keyboardFocusValid"] is True, state
    assert screenshot.is_file() and screenshot.stat().st_size > 0
    with Image.open(screenshot) as image:
        assert image.size == (1280, 800), image.size
    state["screenshot"] = str(screenshot)
    return state


def lane(state: dict[str, Any], root: str) -> dict[str, Any]:
    return next(item for item in state["laneStates"] if item["root"] == root)


def lane_connected(state: dict[str, Any], root: str) -> None:
    item = lane(state, root)
    block = next(block for block in state["rootBlocks"] if block["path"] == root)
    endpoint_inside = (
        block["x"] - 1 <= item["endX"] <= block["x"] + block["width"] + 1
        and block["y"] - 1 <= item["endY"] <= block["y"] + block["height"] + 1
    )
    assert endpoint_inside, (item, block)


def image_difference(left: Path, right: Path) -> int:
    with Image.open(left).convert("RGBA") as first, Image.open(right).convert("RGBA") as second:
        difference = ImageChops.difference(first, second)
        return sum(1 for pixel in difference.get_flattened_data() if pixel != (0, 0, 0, 0))


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qt-binary", required=True, type=Path)
    parser.add_argument("--mcp-binary", required=True, type=Path)
    parser.add_argument("--qml-dir", required=True, type=Path)
    parser.add_argument("--artifacts", type=Path, default=Path("/tmp/mmu_qt_nav_activity_artifacts"))
    args = parser.parse_args()

    artifacts = args.artifacts.resolve()
    if artifacts.exists():
        shutil.rmtree(artifacts)
    artifacts.mkdir(parents=True)

    with tempfile.TemporaryDirectory(prefix="mmu_qt_nav_activity_fixture_") as directory:
        fixture = Path(directory)
        seed_fixture(args.mcp_binary.resolve(), fixture)

        initial = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                            "00_initial_alpha_entry", no_animation=True)
        j_final = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                            "01_j_final_entry_boundary", keys="j" * 20, no_animation=True)
        j_beyond = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                             "02_repeated_j_beyond_final", keys="j" * 40, no_animation=True)
        k_first = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                            "03_k_first_entry_boundary", keys="j" * 20 + "k" * 20,
                            no_animation=True)
        k_beyond = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                             "04_repeated_k_beyond_first", keys="j" * 20 + "k" * 40,
                             no_animation=True)
        empty = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                          "05_empty_root_j_k_behavior", keys="h" + "jkjkjk",
                          no_animation=True)

        assert initial["selectedRootPath"] == "alpha"
        assert initial["selectedPath"].startswith("alpha/")
        assert j_final["selectedPath"] == j_beyond["selectedPath"]
        assert j_final["selectedRootPath"] == j_beyond["selectedRootPath"] == "alpha"
        assert j_final["selectedPath"].startswith("alpha/")
        assert "folder" in j_final["selectedPath"], j_final["selectedPath"]
        assert k_first["selectedPath"] == k_beyond["selectedPath"] == initial["selectedPath"]
        assert k_first["selectedRootPath"] == k_beyond["selectedRootPath"] == "alpha"
        assert empty["selectedRootPath"] == empty["selectedPath"] == "empty"
        assert empty["carouselAnimating"] is False

        baseline = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                             "06_inactive_lane_baseline", wait_ms=500)
        read_request = [rpc(201, "memory_read", {"path": "alpha/folder/deep/Z_FINAL"})]
        read_a = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                           "07_read_lane_pulse_phase_a", wait_ms=520,
                           activity_requests=read_request)
        read_b = run_probe(args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
                           "08_read_lane_pulse_phase_b", wait_ms=1220,
                           activity_requests=[rpc(202, "memory_read", {"path": "alpha/folder/deep/Z_FINAL"})])
        simultaneous = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "09_simultaneous_read_write_lane_activity", wait_ms=720,
            activity_requests=[
                rpc(203, "memory_read", {"path": "alpha/A_FIRST"}),
                rpc(204, "memory_append", {
                    "path": "omega/WRITE_TARGET", "text": "\nWRITE ACTIVITY",
                    "agent": "agent:qt-nav-activity-test",
                    "expected_revision": 1,
                }),
            ],
        )
        rotating = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "10_lane_activity_during_carousel_rotation", keys="h", wait_ms=180,
            activity_requests=[rpc(205, "memory_read", {"path": "alpha/A_FIRST"})],
            activity_delay=0.09,
        )
        expired = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "11_lane_state_after_activity_expiration", wait_ms=5700,
            activity_requests=[rpc(206, "memory_read", {"path": "alpha/A_FIRST"})],
        )
        burst_before = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "12_instruction_burst_baseline", wait_ms=150, no_animation=True)
        burst = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "13_instruction_burst_latest_wins", wait_ms=450, no_animation=True,
            activity_requests=[
                rpc(207, "memory_read", {"path": "alpha/FAST_A"}),
                rpc(208, "memory_read", {"path": "alpha/FAST_B"}),
                rpc(209, "memory_read", {"path": "alpha/FAST_C"}),
            ],
            activity_delay=0.05,
        )
        burst_expired = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "14_instruction_burst_expired", wait_ms=1700, no_animation=True,
            activity_requests=[rpc(210, "memory_read", {"path": "alpha/FAST_C"})],
            activity_delay=0.05,
        )
        search = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "15_search_opens_robot_eyes", wait_ms=620,
            activity_requests=[rpc(211, "memory_search", {"query": "nested alpha"})],
        )
        extended = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "16_newer_activity_extends_eye_window", wait_ms=5600,
            activity_batches=[
                (0.12, [rpc(212, "memory_search", {"query": "alpha"})]),
                (1.05, [rpc(213, "memory_read", {"path": "alpha/A_FIRST"})]),
            ],
        )

        folder_before = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "17_folder_before_create", wait_ms=650,
        )
        folder_create_during = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "18_folder_create_transition", wait_ms=2200,
            filesystem_action=lambda root: (root / "delta").mkdir(),
            filesystem_delay=1.5,
        )
        folder_create_after = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "19_folder_after_create", wait_ms=700,
        )
        folder_rename_during = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "20_folder_rename_transition", wait_ms=2200,
            filesystem_action=lambda root: (root / "delta").rename(root / "epsilon"),
            filesystem_delay=1.5,
        )
        folder_rename_after = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "21_folder_after_rename", wait_ms=5700,
        )
        folder_delete_selected = run_probe(
            args.qt_binary, args.mcp_binary, args.qml_dir, fixture, artifacts,
            "22_selected_folder_delete_fallback", keys="hh", wait_ms=6200,
            filesystem_action=lambda root: shutil.rmtree(root / "epsilon"),
            filesystem_delay=1.55,
        )

        assert search["lastActivityType"] == "search", search
        assert search["eyesOpen"] is True, search
        assert search["instructionKind"] == "search", search
        assert extended["eyesOpen"] is True, extended
        assert "delta" not in folder_before["rootOrder"], folder_before
        assert "delta" in folder_create_during["rootOrder"], folder_create_during
        assert folder_create_during["folderTransitionActive"] is False, folder_create_during
        assert folder_create_after["rootOrder"] == sorted(folder_create_after["rootOrder"])
        assert "delta" in folder_create_after["rootOrder"], folder_create_after
        assert "epsilon" in folder_rename_during["rootOrder"], folder_rename_during
        assert folder_rename_during["folderTransitionActive"] is False, folder_rename_during
        assert "delta" not in folder_rename_after["rootOrder"], folder_rename_after
        assert "epsilon" in folder_rename_after["rootOrder"], folder_rename_after
        assert folder_rename_after["rootOrder"] == sorted(folder_rename_after["rootOrder"])
        assert "epsilon" not in folder_delete_selected["rootOrder"], folder_delete_selected
        assert folder_delete_selected["selectedPath"], folder_delete_selected
        assert folder_delete_selected["selectedPath"].split("/")[0] in folder_delete_selected["rootOrder"]
        assert len(folder_delete_selected["rootOrder"]) == len(set(folder_delete_selected["rootOrder"]))

        assert burst["instructionPath"].endswith("FAST_C"), burst
        assert burst["instructionGeneration"] >= 3, burst
        assert burst["instructionOpacity"] > 0.99, burst
        assert burst["rootOrder"] == burst_before["rootOrder"]
        for before_block, burst_block in zip(burst_before["rootBlocks"], burst["rootBlocks"]):
            assert before_block["path"] == burst_block["path"]
            assert before_block["logicalIndex"] == burst_block["logicalIndex"]
            assert before_block["selected"] == burst_block["selected"]
            assert abs(before_block["centerX"] - burst_block["centerX"]) < 0.25
            assert abs(before_block["centerY"] - burst_block["centerY"]) < 0.25
        assert burst_expired["instructionPath"] == "", burst_expired
        assert burst_expired["instructionOpacity"] == 0, burst_expired
        assert baseline["activeLanes"] == []
        assert read_a["activeLanes"] == read_b["activeLanes"] == ["alpha"]
        assert lane(read_a, "alpha")["active"] is True
        assert lane(read_a, "omega")["active"] is False
        assert abs(lane(read_a, "alpha")["lineOpacity"] - lane(read_b, "alpha")["lineOpacity"]) > 0.02
        assert abs(lane(read_a, "omega")["lineOpacity"] - lane(read_b, "omega")["lineOpacity"]) < 0.01
        assert simultaneous["activeLanes"] == ["alpha", "omega"]
        assert lane(simultaneous, "alpha")["active"] is True
        assert lane(simultaneous, "omega")["active"] is True
        assert rotating["activeLanes"] == ["alpha"]
        assert expired["activeLanes"] == []
        assert lane(expired, "alpha")["activityLevel"] < 0.01
        for state in [read_a, read_b, simultaneous, rotating]:
            for root in state["activeLanes"]:
                lane_connected(state, root)

        phase_difference = image_difference(Path(read_a["screenshot"]), Path(read_b["screenshot"]))
        assert phase_difference > 1000, phase_difference
        folder_differences = {
            "create": image_difference(
                Path(folder_before["screenshot"]), Path(folder_create_during["screenshot"])),
            "rename": image_difference(
                Path(folder_create_after["screenshot"]), Path(folder_rename_during["screenshot"])),
            "delete": image_difference(
                Path(folder_rename_after["screenshot"]), Path(folder_delete_selected["screenshot"])),
        }
        assert all(difference > 1000 for difference in folder_differences.values()), folder_differences
        hashes = {
            path.name: hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(artifacts.glob("*.png"))
        }
        (artifacts / "states.json").write_text(json.dumps({
            "initial": initial, "j_final": j_final, "j_beyond": j_beyond,
            "k_first": k_first, "k_beyond": k_beyond, "empty": empty,
            "baseline": baseline, "read_phase_a": read_a, "read_phase_b": read_b,
            "simultaneous": simultaneous, "rotating": rotating, "expired": expired,
            "burst_before": burst_before, "burst": burst, "burst_expired": burst_expired,
            "search": search, "extended": extended,
            "folder_before": folder_before,
            "folder_create_during": folder_create_during,
            "folder_create_after": folder_create_after,
            "folder_rename_during": folder_rename_during,
            "folder_rename_after": folder_rename_after,
            "folder_delete_selected": folder_delete_selected,
            "phase_pixel_difference": phase_difference,
            "folder_pixel_differences": folder_differences,
            "sha256": hashes,
        }, indent=2), encoding="utf-8")

    print(f"QT NAVIGATION + ACTIVITY OK -> artifacts={artifacts}, phase_pixels={phase_difference}")


if __name__ == "__main__":
    main()
