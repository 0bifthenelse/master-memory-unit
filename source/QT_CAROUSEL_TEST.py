#!/usr/bin/env python3
"""Deterministic end-to-end carousel probe for the production Qt application."""

from __future__ import annotations

import argparse
import json
import math
import os
import subprocess
from pathlib import Path
import shutil
import struct
import tempfile
import time

ROOTS = ["alpha", "beta", "charlie", "delta", "echo", "foxtrot", "golf"]


def seed_fixture(mcp_binary: Path, fixture: Path) -> None:
    requests = []
    for request_id, root in enumerate(ROOTS, start=1):
        requests.append(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "method": "tools/call",
                    "params": {
                        "name": "memory_write",
                        "arguments": {
                            "path": f"{root}/ONE",
                            "summary": f"Carousel fixture for {root}",
                            "content": f"stable content for {root}",
                            "agent": "agent:qt-carousel-test",
                            "tags": ["qt", "carousel"],
                        },
                    },
                }
            )
        )
    completed = subprocess.run(
        [str(mcp_binary)],
        input="\n".join(requests) + "\n",
        text=True,
        capture_output=True,
        check=True,
        env={**os.environ, "MMU_ROOT": str(fixture)},
    )
    responses = [json.loads(line) for line in completed.stdout.splitlines() if line.strip()]
    assert len(responses) == len(ROOTS), completed.stdout
    assert all("result" in response for response in responses), responses


def png_size(path: Path) -> tuple[int, int]:
    data = path.read_bytes()
    assert data.startswith(b"\x89PNG\r\n\x1a\n"), path
    assert len(data) > 4096, (path, len(data))
    return struct.unpack(">II", data[16:24])


def intersects(left: dict, right: dict, tolerance: float = 1.0) -> bool:
    return not (
        left["x"] + left["width"] <= right["x"] + tolerance
        or right["x"] + right["width"] <= left["x"] + tolerance
        or left["y"] + left["height"] <= right["y"] + tolerance
        or right["y"] + right["height"] <= left["y"] + tolerance
    )


def distance(point: dict, x: float, y: float) -> float:
    return math.hypot(point["centerX"] - x, point["centerY"] - y)


def assert_geometry(state: dict, *, settled: bool) -> None:
    blocks = state["rootBlocks"]
    assert state["rootOrder"] == ROOTS, state["rootOrder"]
    assert len(blocks) == len(ROOTS)
    assert len({block["path"] for block in blocks}) == len(ROOTS)
    assert [block["path"] for block in blocks] == ROOTS
    assert all(block["name"] == block["path"] for block in blocks)
    assert sum(bool(block["selected"]) for block in blocks) == 1
    assert state["selectedRootCount"] == 1

    ellipse = state["ellipse"]
    for block in blocks:
        normalized = (
            ((block["centerX"] - ellipse["centerX"]) / ellipse["radiusX"]) ** 2
            + ((block["centerY"] - ellipse["centerY"]) / ellipse["radiusY"]) ** 2
        )
        assert abs(normalized - 1.0) < 0.025, (block, normalized)

    for index, block in enumerate(blocks):
        assert not intersects(block, state["robotFaceRect"]), block
        for other in blocks[index + 1 :]:
            assert not intersects(block, other), (block["path"], other["path"])

    if settled:
        selected = next(block for block in blocks if block["selected"])
        anchor = state["selectedAnchor"]
        assert abs(selected["centerX"] - anchor["x"]) < 0.25, selected
        assert abs(selected["centerY"] - anchor["y"]) < 0.25, selected
        assert not state["carouselAnimating"]
        assert state["pendingNavigationSteps"] == 0


def run_probe(
    qt_binary: Path,
    qml_dir: Path,
    fixture: Path,
    artifacts: Path,
    name: str,
    keys: str,
    wait_ms: int,
    *,
    settled: bool,
) -> dict:
    screenshot = artifacts / f"{name}.png"
    command = [
        str(qt_binary),
        "--headless",
        "--headless-size=1280x800",
        f"--headless-keys={keys}",
        f"--headless-wait-ms={wait_ms}",
        f"--headless-screenshot={screenshot}",
    ]
    process = subprocess.Popen(
        command, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env={**os.environ, "MMU_ROOT": str(fixture), "MMU_QML_DIR": str(qml_dir),
             "QT_QPA_PLATFORM": "offscreen", "QT_QUICK_BACKEND": "software"},
    )
    deadline = time.monotonic() + max(30.0, wait_ms / 1000 + 20)
    try:
        stdout, stderr = process.communicate(timeout=max(0.1, deadline - time.monotonic()))
    except subprocess.TimeoutExpired as error:
        process.kill()
        stdout, stderr = process.communicate()
        raise AssertionError(f"Qt probe deadline exceeded\nstdout={stdout}\nstderr={stderr}") from error
    assert process.returncode == 0, (stdout, stderr)
    prefix = "qml: MMU_HEADLESS "
    records = [line for line in stderr.splitlines() if line.startswith(prefix)]
    assert len(records) == 1, records
    line = records[0]
    assert "MMU_QT_READY" in stderr, stderr
    assert "MMU_QT_CLEANUP_DONE" in stderr, stderr
    state = json.loads(line[len(prefix) :])
    assert state["screenshotSaved"] is True, state
    assert screenshot.is_file() and screenshot.stat().st_size > 0
    assert png_size(screenshot) == (1280, 800)
    assert_geometry(state, settled=settled)
    return state


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qt-binary", required=True, type=Path)
    parser.add_argument("--mcp-binary", required=True, type=Path)
    parser.add_argument("--qml-dir", required=True, type=Path)
    parser.add_argument(
        "--artifacts",
        type=Path,
        default=Path("/tmp/mmu_qt_carousel_artifacts"),
    )
    args = parser.parse_args()

    artifacts = args.artifacts.resolve()
    if artifacts.exists():
        shutil.rmtree(artifacts)
    artifacts.mkdir(parents=True)

    with tempfile.TemporaryDirectory(prefix="mmu_qt_carousel_fixture_") as directory:
        fixture = Path(directory)
        seed_fixture(args.mcp_binary.resolve(), fixture)

        initial = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "01_initial_alpha", "", 180, settled=True,
        )
        transition = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "02_h_transition_alpha_to_beta", "h", 140, settled=False,
        )
        first_next = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "03_h_final_beta", "h", 560, settled=True,
        )
        second_next = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "04_second_h_final_charlie", "hh", 1200, settled=True,
        )
        reverse = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "05_l_reverse_to_alpha", "hl", 1200, settled=True,
        )
        previous_wrap = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "06_l_wrap_to_golf", "l", 560, settled=True,
        )
        next_wrap = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "07_h_wrap_to_alpha", "h" * len(ROOTS),
            len(ROOTS) * 390 + 2000, settled=True,
        )
        rapid = run_probe(
            args.qt_binary, args.qml_dir, fixture, artifacts,
            "08_rapid_hhlhhllh", "hhlhhllh", 8 * 390 + 2000, settled=True,
        )

    assert initial["selectedRootPath"] == "alpha"
    assert transition["selectedRootPath"] == "alpha"
    assert transition["carouselAnimating"] is True
    initial_beta = next(block for block in initial["rootBlocks"] if block["path"] == "beta")
    transition_beta = next(
        block for block in transition["rootBlocks"] if block["path"] == "beta"
    )
    anchor = initial["selectedAnchor"]
    assert distance(transition_beta, anchor["x"], anchor["y"]) < distance(
        initial_beta, anchor["x"], anchor["y"]
    )
    assert first_next["selectedRootPath"] == "beta"
    assert second_next["selectedRootPath"] == "charlie"
    assert reverse["selectedRootPath"] == "alpha"
    assert previous_wrap["selectedRootPath"] == "golf"
    assert next_wrap["selectedRootPath"] == "alpha"
    assert rapid["selectedRootPath"] == "charlie"

    frame_stats = first_next["carouselFrameStats"]
    assert frame_stats["frameCount"] >= 10, frame_stats
    assert 40.0 <= frame_stats["averageFps"] <= 90.0, frame_stats
    frame_intervals = frame_stats["durationMs"] / (frame_stats["frameCount"] - 1)
    # Allow one compositor/scheduler outlier up to four observed frame
    # intervals while the 40 FPS floor still rejects sustained slowdown.
    tolerated_max_delta_ms = max(75.0, frame_intervals * 4.0)
    assert frame_stats["maximumFrameDeltaMs"] <= tolerated_max_delta_ms, frame_stats

    print(
        "QT CAROUSEL OK -> "
        f"{frame_stats['averageFps']:.2f} FPS, "
        f"{frame_stats['frameCount']} frames, artifacts={artifacts}"
    )


if __name__ == "__main__":
    main()
