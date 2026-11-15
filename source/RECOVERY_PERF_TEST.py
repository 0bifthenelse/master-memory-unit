#!/usr/bin/env python3
"""End-to-end recovery performance gate for MASTER_MEMORY_UNIT.

Compares two transports for the same recovery workload against the same
release binary and a disposable MMU_ROOT:

- legacy: spawn one finite child process per operation, send one JSON-RPC
  request, read one response, close the child (process startup included).
- mcp: start one long-lived child, keep stdin/stdout open, send the same
  operations one line at a time.

The gate requires legacy_median / mcp_median >= 5.0 for the defined
recovery workload (bounded memory_read, ranked memory_search,
memory_context_pack). Standard library only.

Usage: RECOVERY_PERF_TEST.py [BINARY] [ITERATIONS]
"""

import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile

BINARY = sys.argv[1] if len(sys.argv) > 1 else "/master/storage/alpha/repository/master/memory/bin/MASTER_MEMORY_UNIT"
ITERATIONS = int(sys.argv[2]) if len(sys.argv) > 2 else 30
WARMUPS = 5
MIN_RATIO = 5.0

RECORDS = [
    ("project/alpha/DESIGN", "distributed cache design for the ingest pipeline", "btree shard lease eviction ingest pipeline throughput"),
    ("project/alpha/PERF", "throughput numbers for the ingest pipeline benchmark", "p50 p99 latency qps ingest pipeline throughput"),
    ("project/beta/AUTH", "oauth token rotation and refresh flow", "token refresh expiry scope rotation"),
    ("project/beta/DEPLOY", "canary deployment gates and rollback", "canary rollback gate health"),
    ("infra/redis/TOPOLOGY", "redis socket topology and eviction policy", "unix socket lru maxmemory redis eviction"),
    ("infra/build/BUILD", "disposable workspace cargo build layout", "workspace crate release lto"),
]
QUERIES = ["ingest pipeline throughput", "token rotation refresh", "redis eviction socket", "canary rollback gate"]
READ_PATHS = [path for path, _, _ in RECORDS]


def rpc(id_, method, params):
    return json.dumps({"jsonrpc": "2.0", "id": id_, "method": method, "params": params}) + "\n"


def tool_call(id_, name, arguments):
    return rpc(id_, "tools/call", {"name": name, "arguments": arguments})


def start_env(root):
    env = dict(os.environ)
    env["MMU_ROOT"] = root
    return env


def parse_tool_result(result):
    """Unwraps the MCP content[0].text JSON payload from a tools/call result."""
    return json.loads(result["content"][0]["text"])


def seed(root, env):
    """Create the fixture through the persistent MCP protocol; verify responses."""
    proc = subprocess.Popen([BINARY], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, env=env, text=True)
    next_id = 1
    try:
        proc.stdin.write(rpc(next_id, "initialize", {}))
        next_id += 1
        proc.stdin.write(tool_call(next_id, "memory_initialize", {}))
        next_id += 1
        for path, summary, words in RECORDS:
            content = ("UPPERCASE RECORD CONTENT FOR %s. " % path.upper()) + " ".join([words] * 15)
            proc.stdin.write(tool_call(next_id, "memory_write", {
                "path": path, "summary": summary.upper(), "content": content, "agent": "agent:perf",
                "tags": ["PERF"],
            }))
            next_id += 1
        proc.stdin.flush()
        responses = [json.loads(proc.stdout.readline()) for _ in range(next_id - 1)]
    finally:
        proc.stdin.close()
        proc.wait(timeout=30)

    for response in responses:
        assert "result" in response, "fixture call failed: %r" % (response,)
    parsed_records = [parse_tool_result(r["result"]) for r in responses[2:]]
    for path, _, _ in RECORDS:
        found = [p for p in parsed_records if p.get("path") == path]
        assert found and found[0].get("action") == "created", "missing fixture record %s" % path


def legacy_timings(root, env, ops):
    """One finite child per operation; process startup included in each sample."""
    samples = []
    for op in ops:
        proc = subprocess.Popen([BINARY], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, env=env, text=True)
        proc.stdin.write(rpc(1, "initialize", {}))
        proc.stdin.write(op[0])
        proc.stdin.flush()
        proc.stdout.readline()  # initialize response
        line = proc.stdout.readline()
        proc.stdin.close()
        proc.wait(timeout=30)
        response = parse_tool_result(json.loads(line)["result"])
        op[1](response)
        samples.append(response)
    return samples


def mcp_session(root, env, ops):
    """One long-lived child; same operations one line at a time."""
    proc = subprocess.Popen([BINARY], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, env=env, text=True)
    proc.stdin.write(rpc(0, "initialize", {}))
    proc.stdin.flush()
    proc.stdout.readline()

    def step(payload, check):
        proc.stdin.write(payload)
        proc.stdin.flush()
        response = json.loads(proc.stdout.readline())
        assert "result" in response, "mcp call failed: %r" % (response,)
        check(parse_tool_result(response["result"]))

    for payload, check in ops:
        step(payload, check)
    return step, proc


def read_check(result):
    assert result["path"] in READ_PATHS
    assert result["content_sha256"] and result["revision"] >= 1
    assert len(result["content"].encode()) <= 4096


def search_check(result):
    hits = result["hits"]
    assert isinstance(hits, list) and len(hits) >= 1
    top = hits[0]
    assert top["path"] in READ_PATHS


def pack_check(result):
    assert result["estimated_tokens"] > 0
    for chunk in result["chunks"]:
        assert chunk["path"] in READ_PATHS


def recovery_ops(env):
    ops = []
    for path in READ_PATHS:
        payload = tool_call(1, "memory_read", {"path": path, "max_bytes": 4096})
        ops.append((payload, read_check))
    for query in QUERIES:
        payload = tool_call(1, "memory_search", {"query": query, "max_results": 5})
        ops.append((payload, search_check))
        payload = tool_call(1, "memory_context_pack", {"query": query, "max_tokens": 500, "max_results": 5})
        ops.append((payload, pack_check))
    return ops


def main():
    root = tempfile.mkdtemp(prefix="mmu_recovery_perf_")
    env = start_env(root)
    try:
        seed(root, env)
        ops = recovery_ops(env)
        # Warmups (legacy mode pays child startup per op, so warm it too).
        for _ in range(WARMUPS):
            legacy_timings(root, env, ops)
            mcp_session(root, env, ops)

        import time
        legacy_ms = []
        mcp_ms = []
        for _ in range(ITERATIONS):
            t0 = time.perf_counter()
            legacy_timings(root, env, ops)
            legacy_ms.append((time.perf_counter() - t0) * 1000.0)
        step, proc = mcp_session(root, env, ops)
        for _ in range(ITERATIONS):
            t0 = time.perf_counter()
            for payload, check in ops:
                step(payload, check)
            mcp_ms.append((time.perf_counter() - t0) * 1000.0)
        proc.stdin.close()
        proc.wait(timeout=30)

        legacy_median = statistics.median(legacy_ms)
        mcp_median = statistics.median(mcp_ms)
        ratio = legacy_median / mcp_median if mcp_median else float("inf")
        print("legacy median ms per recovery workload: %.3f" % legacy_median)
        print("persistent mcp median ms per recovery workload: %.3f" % mcp_median)
        print("speedup ratio: %.2f" % ratio)
        if ratio < MIN_RATIO:
            print("FAIL: ratio %.2f < required %.1f" % (ratio, MIN_RATIO), file=sys.stderr)
            return 1
        print("PASS: ratio %.2f >= %.1f" % (ratio, MIN_RATIO))
        return 0
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
