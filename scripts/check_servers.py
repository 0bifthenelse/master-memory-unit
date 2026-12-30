#!/usr/bin/env python3
"""Checks the real server programs over JSON-RPC, on an empty memory folder and a private Redis.

Usage: check_servers.py --bin DIR [--baseline FILE] [--records 550]
Exits with 1 on the first failed check. Prints peak memory and search times at the end.
"""
import argparse
import datetime
import hashlib
import json
import os
import pathlib
import random
import shutil
import socket
import subprocess
import sys
import tempfile
import time

TOOL_COUNTS = {"master-memory-unit": 24, "master-short-memory-unit": 12, "master-memory-unit-imc": 8}
AGENT = "agent:check"
# Two words of `seed`: `letters` of 1 and 2.
SEED_QUERY = "baaaaa caaaaa"


class CheckFailed(Exception):
    pass


def check(name, found, expected=True):
    if found != expected:
        raise CheckFailed(f"{name}: expected {expected!r}, found {found!r}")


class Server:
    """One server process. Requests are answered in order, one line each."""

    running = []

    def __init__(self, program, env):
        self.process = subprocess.Popen(
            [program], env=env, text=True,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        )
        Server.running.append(self)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.stdin.close()
        self.process.wait(timeout=10)
        self.process.stdout.close()
        Server.running.remove(self)

    def request(self, method, params):
        line = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()
        answer = self.process.stdout.readline()
        if not answer:
            raise CheckFailed(f"{method}: the server closed its output")
        answer = json.loads(answer)
        if "error" in answer:
            raise CheckFailed(f"{method} {params}: {answer['error']['message']}")
        return answer["result"]

    def answer(self, tool, **arguments):
        """The text of a successful call."""
        result = self.request("tools/call", {"name": tool, "arguments": arguments})
        text = result["content"][0]["text"]
        if result["isError"]:
            raise CheckFailed(f"{tool} {arguments}: {text}")
        return text

    def call(self, tool, **arguments):
        return json.loads(self.answer(tool, **arguments))

    def refusal(self, tool, **arguments):
        """The error text of a call that must fail."""
        result = self.request("tools/call", {"name": tool, "arguments": arguments})
        check(f"{tool} {arguments} is refused", result["isError"])
        return result["content"][0]["text"]

    def peak_megabytes(self):
        # Not ru_maxrss: Linux carries the size of the parent, here Python, over into it.
        status = pathlib.Path(f"/proc/{self.process.pid}/status").read_text()
        line = next(line for line in status.splitlines() if line.startswith("VmHWM:"))
        return int(line.split()[1]) / 1024


class Redis:
    def __init__(self, folder):
        self.program = shutil.which("redis-server") or shutil.which("valkey-server")
        if not self.program:
            raise CheckFailed("setup: install redis or valkey, these checks need a private one")
        self.folder = folder
        self.socket = folder / "redis.sock"
        self.process = None

    def start(self):
        self.process = subprocess.Popen(
            [self.program, "--port", "0", "--databases", "1", "--unixsocket", str(self.socket),
             "--save", "", "--appendonly", "no", "--dir", str(self.folder)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            try:
                with socket.socket(socket.AF_UNIX) as client:
                    client.connect(str(self.socket))
                    return
            except OSError:
                time.sleep(0.02)
        raise CheckFailed("setup: Redis does not answer")

    def stop(self):
        if self.process:
            self.process.terminate()
            self.process.wait()
            self.process = None

    def processes(self):
        """How many processes on this machine were started with this socket."""
        count = 0
        for command in pathlib.Path("/proc").glob("[0-9]*/cmdline"):
            try:
                count += str(self.socket).encode() in command.read_bytes()
            except OSError:
                pass  # The process has ended.
        return count


class Setup:
    def __init__(self, folder, programs, redis):
        self.programs = programs
        self.redis = redis
        self.memory = folder / "memory"
        self.memory.mkdir()
        (folder / "run").mkdir(mode=0o700)
        self.runtime = folder / "run"

    def env(self, memory=None):
        return {
            "PATH": os.environ["PATH"],
            "MMU_ROOT": str(memory or self.memory),
            "XDG_RUNTIME_DIR": str(self.runtime),
            "MMU_SHORT_REDIS_ADDR": f"redis+unix://{self.redis.socket}",
        }

    def server(self, name):
        return Server(self.programs / name, self.env())


def letters(number, length):
    """A different word for each number, without digits."""
    word = ""
    for _ in range(length):
        number, rest = divmod(number, 26)
        word += chr(ord("a") + rest)
    return word


def files_below(folder):
    """Name, size and change time of each file and folder."""
    return {
        str(path): (path.stat().st_mtime_ns, path.stat().st_size if path.is_file() else None)
        for path in folder.rglob("*")
    }


def paths(rows):
    return [row["path"] for row in rows]


# ---- Persistent memory ----


def seed(setup, records):
    """Writes about 1.1 KB of text per record. The fixed seed makes runs comparable."""
    chance = random.Random(7)
    words = [letters(number, 6) for number in range(5000)]
    with setup.server("master-memory-unit") as server:
        for number in range(records):
            server.call(
                "memory_write",
                path=f"project/p{number % 10}/NOTE_{letters(number, 4).upper()}",
                summary=" ".join(chance.choices(words, k=6)),
                content=" ".join(chance.choices(words, k=157)),
                agent=AGENT,
            )
        server.call("memory_search", query=words[0])


def check_search(setup):
    with setup.server("master-memory-unit") as server:
        check("first search of a fresh process", server.call("memory_search", query="x")["index_source"], "persisted")
    with setup.server("master-memory-unit") as writer:
        writer.call("memory_write", path="project/fresh/NOTE", summary="fresh", content="needle", agent=AGENT)
    with setup.server("master-memory-unit") as reader:
        answer = reader.call("memory_search", query="needle")
        check("record of a fresh writer is found", paths(answer["hits"]), ["project/fresh/NOTE"])
        check("search after a fresh writer", answer["index_source"], "persisted")


def check_words(setup):
    with setup.server("master-memory-unit") as server:
        path = "project/two_part/INVOICE_NOTE"
        server.call("memory_write", path=path, summary="s", content="Invoice configuration", agent=AGENT)
        answer = server.call("memory_search", query="invoices config", namespace_filter="project/two-part")
        check("other word forms and a dash in the name", paths(answer["hits"]), [path])

        with Server(setup.programs / "master-memory-unit", setup.env(setup.memory / "app")) as nested:
            nested.call("memory_write", path="project/x/NOTE", summary="s", content="narwhal", agent=AGENT)
            check("record in its own store", len(nested.call("memory_search", query="narwhal")["hits"]), 1)
        server.call("memory_reindex", namespace="")
        check("record of a nested store", server.call("memory_search", query="narwhal")["hits"], [])

        chunks = server.call("memory_context_pack", query=SEED_QUERY)["chunks"]
        check("pack has partial records", len(chunks) > 2)
        check("complete records", [chunk.get("partial", False) for chunk in chunks[:2]], [False, False])
        check("size of the others", all(len(chunk["excerpt"].encode()) <= 300 for chunk in chunks[2:]))


def check_reads(setup):
    path = "project/fresh/NOTE"
    with setup.server("master-memory-unit") as server:
        before = files_below(setup.memory)
        server.call("memory_list", namespace="project")
        server.call("memory_stats")
        server.call("memory_read", path=path, metadata_only=True)
        check("files after list, stats and metadata read", files_below(setup.memory) == before)
        check("no unit folder", (setup.memory / "unit").exists(), False)

        lock = setup.memory / "internal/locks" / hashlib.sha256(path.encode()).hexdigest().upper()
        lock.touch()
        check("read of a locked record", server.call("memory_read", path=path)["content"], "needle")
        check("the lock name is right", "locked" in server.refusal("memory_delete", path=path).lower())
        lock.unlink()


def check_changes(server):
    written = server.call("memory_write", path="project/new/NOTE", summary="s", content="c", agent=AGENT)
    last_write = server.call("memory_read", path=written["path"], metadata_only=True)["last_write"]
    answer = server.call("memory_changes", since=last_write, namespace_filter="project/new")
    check("change at the exact second", paths(answer["changes"]), ["project/new/NOTE"])
    later = datetime.datetime.fromisoformat(last_write) + datetime.timedelta(seconds=1)
    answer = server.call("memory_changes", since=later.isoformat(), namespace_filter="project/new")
    check("no change one second later", answer["changes"], [])
    check("bad date", server.refusal("memory_changes", since="monday").startswith("INVALID_SINCE"))


def check_agenda(server):
    today = datetime.datetime.now(datetime.timezone.utc).date()
    for name, days, status in [("TODAY", 0, "open"), ("OVERDUE", -2, "open"), ("LATER", 30, "open"), ("DONE", 0, "done")]:
        server.call(
            "memory_write", path=f"todo/shop/{name}", summary=name, content="c", agent=AGENT,
            type="task", status=status, date=str(today + datetime.timedelta(days=days)),
        )
    tasks = server.call("memory_agenda", namespace_filter="todo/shop")["tasks"]
    found = [(task["path"], task["overdue"]) for task in tasks]
    check("agenda", found, [("todo/shop/OVERDUE", True), ("todo/shop/TODAY", False)])
    server.refusal("memory_agenda", days="many")


def check_duplicates(server):
    text = " ".join(letters(number, 5) for number in range(30))
    for name in ("ONE", "TWO"):
        server.call("memory_write", path=f"project/copy/{name}", summary="same", content=text, agent=AGENT)
    server.call("memory_write", path="project/copy/THREE", summary="other", content="different words", agent=AGENT)
    pairs = server.call("memory_duplicates", namespace_filter="project/copy")["pairs"]
    check("duplicates", [(pair["a"], pair["b"]) for pair in pairs], [("project/copy/ONE", "project/copy/TWO")])
    server.refusal("memory_duplicates", threshold=0.2)


# ---- Servers with Redis ----


def check_short(setup):
    with setup.server("master-short-memory-unit") as server:
        for key in ("ONE", "TWO", "THREE"):
            server.call("short_put", namespace="work", key=key, content=f"whale {key}", agent=AGENT)
        check("short_get", server.call("short_get", namespace="work", key="ONE")["content"], "whale ONE")
        check("short_list", server.call("short_list", namespace="work")["count"], 3)
        check("short_search", len(server.call("short_search", namespace="work", query="whale")["hits"]), 3)
        server.call(
            "short_promote", namespace="work", key="ONE", persistent_path="project/promoted/NOTE", summary="s")
        check("short_cleanup", server.call("short_cleanup", namespace_pattern="work", keep_count=1)["removed_count"], 2)
    with setup.server("master-memory-unit") as server:
        answer = server.call("memory_search", query="whale")
        check("promoted record is found", paths(answer["hits"]), ["project/promoted/NOTE"])
        check("search after a promotion", answer["index_source"], "persisted")


def check_locks(setup):
    with setup.server("master-short-memory-unit") as server:
        def lock(agent, **more):
            answer = server.call("short_lock", resource="shop/deploy", agent=agent, **more)
            return answer["acquired"], answer["holder"]

        def unlock(agent):
            return server.call("short_unlock", resource="shop/deploy", agent=agent)["released"]

        check("free lock", lock("agent:a"), (True, "agent:a"))
        check("held lock", lock("agent:b"), (False, "agent:a"))
        check("renewed lock", lock("agent:a"), (True, "agent:a"))
        check("release by another agent", unlock("agent:b"), False)
        check("release by the holder", unlock("agent:a"))
        lock("agent:a", ttl_seconds=1)
        time.sleep(1.2)
        check("expired lock", lock("agent:b"), (True, "agent:b"))
        refusal = server.refusal("short_lock", resource="a\nb", agent="agent:a")
        check("bad resource", refusal.startswith("INVALID_LOCK"))


def check_messages(setup):
    with setup.server("master-memory-unit-imc") as server:
        server.call("imc_post", agent="agent:alice", text="on the board")
        check("imc_board", [message["text"] for message in server.call("imc_board")["messages"]], ["on the board"])
        server.call("imc_dm", **{"from": "agent:alice", "to": "agent:bob", "text": "for bob"})
        inbox = server.call("imc_inbox", agent="agent:bob")["messages"]
        check("imc_inbox", [message["text"] for message in inbox], ["for bob"])
        check("inbox of another agent", server.call("imc_inbox", agent="agent:alice")["messages"], [])
        online = {entry["agent"] for entry in server.call("imc_online")["online"]}
        check("imc_online", online, {"agent:alice", "agent:bob"})
        stats = server.call("imc_stats")
        counts = [stats[name] for name in ("board_count", "dm_count", "presence_count", "online_count")]
        check("imc_stats", counts, [1, 1, 2, 2])


def check_redis_restart(setup):
    with setup.server("master-short-memory-unit") as short, setup.server("master-memory-unit-imc") as imc:
        calls = [(short, "short_stats"), (imc, "imc_stats")]
        for server, tool in calls:
            server.call(tool)
        setup.redis.stop()
        for server, tool in calls:
            server.request("initialize", {})
            check(f"{tool} without Redis", server.refusal(tool).startswith("SHORT_MEMORY_UNAVAILABLE"))
        check("no server starts a Redis", setup.redis.processes(), 0)
        setup.redis.start()
        for server, tool in calls:
            server.call(tool)
        check("Redis processes", setup.redis.processes(), 1)


# ---- Programs and numbers ----


def check_programs(setup):
    versions = set()
    for name in [*TOOL_COUNTS, "memory-unit"]:
        output = subprocess.run([setup.programs / name, "--version"], capture_output=True, text=True).stdout
        check(f"{name} --version", output.split()[:1], [name])
        versions.add(output.split()[1])
    check("all programs have one version", len(versions), 1)
    for name, count in TOOL_COUNTS.items():
        with setup.server(name) as server:
            check(f"version of {name}", server.request("initialize", {})["serverInfo"]["version"], *versions)
            check(f"tools of {name}", len(server.request("tools/list", {})["tools"]), count)


def measure(program, env):
    """Peak memory after the first search, times of the first and of 20 more searches in ms, bytes of a pack."""
    def search():
        start = time.perf_counter()
        server.call("memory_search", query=SEED_QUERY)
        return (time.perf_counter() - start) * 1000

    with Server(program, env) as server:
        server.request("initialize", {})
        first = search()
        peak = server.peak_megabytes()
        warm = sum(search() for _ in range(20)) / 20
        return peak, first, warm, len(server.answer("memory_context_pack", query=SEED_QUERY))


def print_numbers(setup, baseline, copy, records):
    print(f"\n| Program, {records} records | Peak memory, MB | First search, ms | Warm search, ms | Context pack, bytes |")
    print("|---|---:|---:|---:|---:|")
    rows = [("this version", setup.programs / "master-memory-unit", setup.env())]
    if baseline:
        rows.append(("baseline", baseline, setup.env(copy)))
    for label, program, env in rows:
        print("| {} | {:.1f} | {:.1f} | {:.2f} | {} |".format(label, *measure(program, env)))
    sizes = []
    for name in TOOL_COUNTS:
        with setup.server(name) as server:
            sizes.append(f"{name} {len(json.dumps(server.request('tools/list', {}), separators=(',', ':')))}")
    print("\nTool descriptions, bytes:", ", ".join(sizes))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", type=pathlib.Path, required=True, help="folder with the four programs")
    parser.add_argument("--baseline", type=pathlib.Path, help="older master-memory-unit, for the numbers")
    parser.add_argument("--records", type=int, default=550)
    options = parser.parse_args()

    folder = pathlib.Path(tempfile.mkdtemp(prefix="mmu-check-"))
    redis = None
    try:
        missing = [name for name in [*TOOL_COUNTS, "memory-unit"] if not (options.bin / name).is_file()]
        check(f"programs missing in {options.bin}", missing, [])
        redis = Redis(folder)
        redis.start()
        setup = Setup(folder, options.bin.resolve(), redis)
        seed(setup, options.records)
        copy = folder / "baseline"
        shutil.copytree(setup.memory, copy)
        print_numbers(setup, options.baseline, copy, options.records)
        print()
        for step in (check_search, check_words, check_reads):
            step(setup)
            print("ok", step.__name__)
        with setup.server("master-memory-unit") as server:
            for step in (check_changes, check_agenda, check_duplicates):
                step(server)
                print("ok", step.__name__)
        for step in (check_short, check_locks, check_messages, check_redis_restart, check_programs):
            step(setup)
            print("ok", step.__name__)
    except CheckFailed as failure:
        sys.exit(f"FAILED {failure}")
    finally:
        for server in Server.running:
            server.process.kill()
            server.process.wait()
        if redis:
            redis.stop()
        shutil.rmtree(folder, ignore_errors=True)


if __name__ == "__main__":
    main()
