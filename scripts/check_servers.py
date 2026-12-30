#!/usr/bin/env python3
"""Checks the real server programs over JSON-RPC, on an empty memory folder and a private Redis.

Usage: check_servers.py --bin DIR [--baseline DIR] [--records 550] [--memory-in DIR]
--baseline names a folder with older programs: for the numbers, and for checks of old beside new servers.
--memory-in DIR only prints the numbers, for a memory in DIR, such as a network folder.
Exits with 1 on the first failed check. Prints memory, times and written bytes first.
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
import threading
import time

TOOL_COUNTS = {"master-memory-unit": 25, "master-short-memory-unit": 12, "master-memory-unit-imc": 10}
DAILY_TOOL_COUNTS = {"master-memory-unit": 14, "master-short-memory-unit": 10, "master-memory-unit-imc": 8}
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

    def send(self, method, params, number=1):
        line = json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params})
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()

    def receive(self):
        answer = self.process.stdout.readline()
        if not answer:
            raise CheckFailed("the server closed its output")
        return json.loads(answer)

    def request(self, method, params):
        self.send(method, params)
        answer = self.receive()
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

    def written_bytes(self):
        """Bytes that the server has given to write calls so far."""
        lines = pathlib.Path(f"/proc/{self.process.pid}/io").read_text().splitlines()
        return int(next(line for line in lines if line.startswith("wchar:")).split()[1])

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

    def server(self, name, **more):
        return Server(self.programs / name, {**self.env(), **more})

    def search_file(self, name):
        return self.memory / "internal/search" / name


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
        old_files = [setup.memory / folder / "INDEX" for folder in ("project/two_part", "app/project/x")]
        for file in old_files:
            file.write_text("TYPE=INDEX\n")
        server.call("memory_reindex", namespace="")
        check("old INDEX files, own and in a nested store", [file.exists() for file in old_files], [False, True])
        check("record of a nested store", server.call("memory_search", query="narwhal")["hits"], [])

        chunks = server.call("memory_context_pack", query=SEED_QUERY)["chunks"]
        check("pack has partial records", len(chunks) > 2)
        check("complete records", [chunk.get("partial", False) for chunk in chunks[:2]], [False, False])
        check("size of the others", all(len(chunk["excerpt"].encode()) <= 300 for chunk in chunks[2:]))


def check_recall(setup):
    with setup.server("master-memory-unit") as server:
        write_note(server, "project/recall/CLUSTER", "deploy on wombatnetes\nthe rollout failed")
        write_note(server, "project/recall/OTHER", "failed the audit, rollout later")
        write_note(server, "knowledge/synonym/GENERAL", "w8s = wombatnetes")
        cluster = "project/recall/CLUSTER"
        for query, corrected in (("wombatntes", ["wombatnte -> wombatnete"]), ("w8s", None), ('"rollout failed"', None)):
            answer = server.call("memory_search", query=query)
            check(f"search for {query}", (paths(answer["hits"]), answer.get("corrected")), ([cluster], corrected))
            pack = server.call("memory_context_pack", query=query)
            check(f"pack for {query}", (paths(pack["chunks"]), pack.get("corrected")), ([cluster], corrected))
        snippet = server.call("memory_search", query="w8s")["hits"][0]["snippet"]
        check("matching line of another name", snippet, "deploy on wombatnetes")
    with setup.server("master-memory-unit", MMU_ANSWER="text") as server:
        text = server.answer("memory_search", query="wombatntes").splitlines()[0]
        check("correction as text", text, "corrected=wombatnte -> wombatnete")


def check_batch_read(setup):
    names = [f"project/batch/NOTE_{letters(number, 2).upper()}" for number in range(20)]
    with setup.server("master-memory-unit") as server:
        for name in names[1:]:
            write_note(server, name, f"text of {name}")
        answer = server.call("memory_read", paths=names)
        check("records in their order", paths(answer["records"]), names[1:])
        check("texts", [row["content"] for row in answer["records"]], [f"text of {name}" for name in names[1:]])
        check("missing record", paths(answer["failed"]), names[:1])
        check("too many", server.refusal("memory_read", paths=[*names, "a/B"]).startswith("INVALID_READ"))
    with setup.server("master-memory-unit", MMU_ANSWER="text") as server:
        text = server.answer("memory_read", paths=names[:2])
        expected = f"## {names[1]} r1\ns\ntext of {names[1]}\npath\terror\n{names[0]}\trecord not found: {names[0]}"
        check("several records as text", text, expected)


def write_note(server, path, content):
    return server.call("memory_write", path=path, summary="s", content=content, agent=AGENT)


def check_change_log(setup):
    base, log = setup.search_file("SEARCH_INDEX"), setup.search_file("SEARCH_CHANGE")
    with setup.server("master-memory-unit") as writer, setup.server("master-memory-unit") as reader:
        reader.call("memory_search", query="x")
        before = base.read_bytes(), log.stat().st_size
        write_note(writer, "project/log/ONE", "pangolin")
        check("saved index after a write", base.read_bytes() == before[0])
        grown = log.stat().st_size - before[1]
        check(f"change log grows a little ({grown} bytes)", 0 < grown < 4096)
        answer = reader.call("memory_search", query="pangolin")
        check("record of a foreign writer", paths(answer["hits"]), ["project/log/ONE"])
        check("search after a foreign writer", answer["index_source"], "memory")

        log.write_bytes(log.read_bytes()[:-10])
        write_note(writer, "project/log/TWO", "pangolin")
        for source in ("rebuilt", "memory"):
            with_damage = writer.call("memory_search", query="pangolin", namespace_filter="project/log")
            check("records after a damaged log", len(with_damage["hits"]), 2)
            check("search after a damaged log", with_damage["index_source"], source)


def check_overlap(setup, writer_count=4, record_count=10):
    """All writers work at the same time. A search follows them without reading all records."""
    names = [f"project/overlap/{letters(number, 3).upper()}" for number in range(writer_count)]
    failures = []

    def write_all(server, name):
        try:
            ready.wait()
            for number in range(record_count):
                write_note(server, f"{name}_{letters(number, 2).upper()}", "tapir")
        except Exception as error:  # Reported in the main thread.
            failures.append(error)

    ready = threading.Barrier(writer_count)
    with setup.server("master-memory-unit") as reader:
        reader.call("memory_search", query="x")
        writers = [setup.server("master-memory-unit") for _ in names]
        threads = [threading.Thread(target=write_all, args=pair) for pair in zip(writers, names)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        for writer in writers:
            writer.__exit__()
        check("overlapping writers", failures, [])
        answer = reader.call("memory_search", query="tapir", max_results=100)
        check("records of overlapping writers", len(answer["hits"]), writer_count * record_count)
        check("search after overlapping writers", answer["index_source"], "memory")


def check_old_beside_new(setup, baseline):
    """Both orders, and both kinds of start: a server that already has an index, and a fresh one."""
    old = baseline / "master-memory-unit"
    new = setup.programs / "master-memory-unit"
    for round_number, (writer_program, reader_program) in enumerate([(old, new), (new, old)] * 2):
        word = letters(round_number, 3) + "meerkat"
        path = f"project/mixed/NOTE_{letters(round_number, 2).upper()}"
        with Server(writer_program, setup.env()) as writer, Server(reader_program, setup.env()) as reader:
            if round_number > 1:
                reader.call("memory_search", query="x")
                writer.call("memory_search", query="x")
            write_note(writer, path, word)
            for server in (reader, writer):
                check("record of the other version", paths(server.call("memory_search", query=word)["hits"]), [path])


def owner_of(pid):
    stat = pathlib.Path(f"/proc/{pid}/stat").read_text()
    start = stat.rsplit(")", 1)[1].split()[19]
    boot = pathlib.Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    names = [os.readlink(f"/proc/{pid}/ns/{kind}") for kind in ("pid", "time")]
    return "\t".join([f"OWNER={boot}", *names, str(pid), start]) + "\n"


def check_killed_writer(setup):
    process = subprocess.Popen(["sleep", "60"])
    owner = owner_of(process.pid)
    process.kill()
    process.wait()
    path = "project/fresh/NOTE"
    dirty = setup.search_file("dirty")
    lock = setup.memory / "internal/locks" / hashlib.sha256(path.encode()).hexdigest().upper()
    for file in (dirty / "KILLED", lock):
        file.write_text(owner)
    with setup.server("master-memory-unit") as server:
        start = time.monotonic()
        check("search after a killed writer", paths(server.call("memory_search", query="needle")["hits"]), [path])
        revision = server.call("memory_read", path=path, metadata_only=True)["revision"]
        server.call("memory_update", path=path, expected_revision=revision, summary="fresh", agent=AGENT)
        check("a killed writer blocks nobody", time.monotonic() - start < 1)
        check("its token is gone", list(dirty.iterdir()), [])


def check_edits(server):
    path = "todo/edit/CALL"
    server.call("memory_write", path=path, summary="s", content="call Ann, then call Ben", agent=AGENT,
                type="task", status="open", date="2027-01-31")

    def update(revision, **changes):
        return server.call("memory_update", path=path, expected_revision=revision, agent=AGENT, **changes)

    def refuse(**changes):
        return server.refusal("memory_update", path=path, expected_revision=1, agent=AGENT, **changes)

    check("two passages", refuse(old_text="call", new_text="ask").startswith("TEXT_NOT_UNIQUE"))
    check("no passage", refuse(old_text="write", new_text="ask").startswith("TEXT_NOT_FOUND"))
    check("two edits", refuse(content="x", old_text="call", new_text="ask").startswith("INVALID_EDIT"))
    check("half an edit", refuse(old_text="call Ann").startswith("INVALID_EDIT"))
    check("no edit", refuse().startswith("INVALID_EDIT"))
    update(1, old_text="call Ann", new_text="ask Ann")
    done = update(2, status="done")
    record = server.call("memory_read", path=path)
    check("edited text", record["content"], "ask Ann, then call Ben")
    check("state of the task", (done["status"], record["status"], record["date"]), ("done", "done", "2027-01-31"))


def check_creation_race(setup):
    arguments = {"path": "project/race/NOTE", "summary": "s", "agent": AGENT}
    with setup.server("master-memory-unit") as one, setup.server("master-memory-unit") as two:
        for number in range(20):
            arguments["path"] = f"project/race/NOTE_{letters(number, 2).upper()}"
            for server in (one, two):
                call = {"name": "memory_write", "arguments": {**arguments, "content": str(server.process.pid)}}
                server.send("tools/call", call)
            results = [server.receive()["result"] for server in (one, two)]
            check("one of two creators wins", sorted(result["isError"] for result in results), [False, True])
            winner = (one, two)[results[0]["isError"]]
            content = one.call("memory_read", path=arguments["path"])["content"]
            check("the text of the winner stays", content, str(winner.process.pid))


def check_graph(server):
    write_note(server, "project/net/ALPHA", "see project/net/BETA and project/net/GONE")
    write_note(server, "project/net/BETA", "axolotl capybara tamarin")
    write_note(server, "project/net/GAMMA", "axolotl capybara tamarin marmoset")
    text = server.call("memory_graph", namespace_filter="project/net")["graph"]
    for expected in ("names 2", "named by 1", "alike 3 (", "missing: project/net/GONE, named by 1"):
        check(f"graph list has {expected!r}:\n{text}", expected in text)
    drawn = server.call("memory_graph", query="capybara", picture=True)["graph"]
    check(f"signs in the picture:\n{drawn}", all(sign in drawn for sign in ("<", "o", "*", ">")))
    check("width of the picture", max(map(len, drawn.splitlines())) <= 80)
    check("ASCII only", drawn.isascii())
    check("query and path", server.refusal("memory_graph", query="a", path="a/B").startswith("INVALID_GRAPH"))
    check("unknown path", server.refusal("memory_graph", path="a/B"), "record not found: a/B")
    check("whole store", server.call("memory_graph")["records"] > 5)


def check_text(setup):
    with setup.server("master-memory-unit", MMU_ANSWER="text") as server:
        path = "project/text/NOTE"
        server.answer("memory_write", path=path, summary="s", content="okapi", agent=AGENT)
        updated = server.answer("memory_update", path=path, expected_revision=1, content="okapi two", agent=AGENT)
        check("update as text", updated, f"updated {path} r2 token_estimate=3")
        found = server.answer("memory_search", query="okapi")
        check("search as text", found, f"## {path} r2\ns\nokapi two")
        check("nothing found", server.answer("memory_search", query="qqqqq"), "(none)")
        listed = server.answer("memory_list", namespace="project/text").splitlines()
        check("list as text", listed[1].split("\t")[:3], ["name", "kind", "revision"])


def check_daily(setup):
    for name, count in DAILY_TOOL_COUNTS.items():
        with setup.server(name, MMU_TOOLS="daily") as server:
            check(f"daily tools of {name}", len(server.request("tools/list", {})["tools"]), count)
            if name == "master-memory-unit":
                check("hidden tool", server.call("memory_reindex", namespace="")["action"], "reindexed")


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


def dashboard(server, agent, **more):
    return server.call("imc_dashboard", agent=agent, room="shop", **more)


def check_dashboard(setup):
    with setup.server("master-memory-unit-imc") as server:
        dashboard(server, "ann", task="totals")
        dashboard(server, "ben", parent="ann")
        server.call("imc_post", agent="ann", room="shop", text="hello")
        note = server.call("imc_note", agent="ann", text="who checks the totals?")
        check("first note", (note["id"], note["room"], note["state"]), ("n1", "shop", "open"))
        view = dashboard(server, "ben")
        check("unread", view["unread"], 2)
        check("messages", [message["text"] for message in view["messages"]], ["hello", "opened n1"])
        check("notes", [note["text"] for note in view["notes"]], ["who checks the totals?"])
        check("agents", [agent["agent"] for agent in view["agents"]], ["ben", "ann"])
        check("second look", dashboard(server, "ben")["unread"], 0)

        server.call("imc_note", agent="ann", id="n1", state="doing")
        refusal = server.refusal("imc_note", agent="ben", id="n1", state="doing")
        check("a taken note", refusal, "NOTE_TAKEN: ann works on n1")
        with setup.server("master-short-memory-unit") as short:
            short.call("short_lock", resource="cart.rs", agent="ann", note="totals")
        check("locks", [lock["resource"] for lock in dashboard(server, "ben")["locks"]], ["cart.rs"])

        with setup.server("master-memory-unit-imc") as other:
            refusal = other.refusal("imc_dashboard", agent="ann", room="shop")
            check("a used name", refusal, "AGENT_NAME_TAKEN: use ann_2")
        dashboard(server, "ann", status="LEFT")
        check("after leaving", [agent["agent"] for agent in dashboard(server, "ben")["agents"]], ["ben"])
        for bad in ({"agent": "agent:x"}, {"agent": "x", "room": "a b"}, {"agent": "x", "room": "dm"}):
            check(f"{bad}", server.refusal("imc_dashboard", **bad).startswith("INVALID_"))


def check_waiting(setup):
    with setup.server("master-memory-unit-imc") as server:
        dashboard(server, "waiter")
        start = time.monotonic()
        call = {"name": "imc_dashboard", "arguments": {"agent": "waiter", "room": "shop", "wait_seconds": 10}}
        server.send("tools/call", call, number=7)
        server.send("tools/call", {"name": "imc_stats", "arguments": {}}, number=8)
        check("another call while one waits", server.receive()["id"], 8)
        check("it answers at once", time.monotonic() - start < 0.4)
        time.sleep(0.5)
        with setup.server("master-memory-unit-imc") as other:
            other.call("imc_post", agent="caller", room="shop", text="wake up")
            answer = server.receive()
            check("the waiting call answers", answer["id"], 7)
            view = json.loads(answer["result"]["content"][0]["text"])
            check("with the message", [message["text"] for message in view["messages"]], ["wake up"])
            check("in time", time.monotonic() - start < 2)


def check_old_board(setup, baseline):
    with setup.server("master-memory-unit-imc") as server:
        posted = server.call("imc_post", agent="ann", room="shop", text="for all versions")
    with Server(baseline / "master-memory-unit-imc", setup.env()) as old:
        messages = {message["id"]: message["text"] for message in old.call("imc_board")["messages"]}
        check("a room on an old board", messages.get(posted["message_id"]), "for all versions")


def check_crowd(setup, agent_count=4, message_count=40):
    """Each agent has its own server. Everyone posts and reads at the same time."""
    names = [f"crowd_{number}" for number in range(agent_count)]
    received = {name: [] for name in names}
    failures = []

    def work(name):
        try:
            with setup.server("master-memory-unit-imc") as server:
                def read():
                    view = server.call("imc_dashboard", agent=name, room="crowd", limit=7)
                    received[name] += [message["text"] for message in view["messages"]]
                    return view["unread"]

                read()
                ready.wait()
                for number in range(message_count):
                    server.call("imc_post", agent=name, room="crowd", text=f"{name} {number}")
                    if number % 3 == 0:
                        read()
                ready.wait()
                while read():
                    pass
        except Exception as error:  # Reported in the main thread.
            failures.append(error)
            ready.abort()

    ready = threading.Barrier(agent_count)
    threads = [threading.Thread(target=work, args=[name]) for name in names]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    check("crowd", failures, [])
    for name in names:
        for other in names:
            expected = [] if other == name else [f"{other} {number}" for number in range(message_count)]
            found = [text for text in received[name] if text.startswith(other + " ")]
            check(f"messages of {other} for {name}, each once and in order", found, expected)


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
    """One row of numbers: memory in MB, times in ms, sizes in bytes."""
    def timed(call, *arguments, **more):
        start = time.perf_counter()
        call(*arguments, **more)
        return (time.perf_counter() - start) * 1000

    def median(numbers):
        return sorted(numbers)[len(numbers) // 2]

    for name in ("SEARCH_INDEX", "SEARCH_CHANGE"):
        (pathlib.Path(env["MMU_ROOT"]) / "internal/search" / name).unlink(missing_ok=True)
    with Server(program, env) as server:
        server.request("initialize", {})
        rebuild = timed(server.call, "memory_search", query=SEED_QUERY)

    with Server(program, env) as server, Server(program, env) as writer:
        server.request("initialize", {})
        writer.request("initialize", {})
        first = timed(server.call, "memory_search", query=SEED_QUERY)
        peak = server.peak_megabytes()
        warm = median([timed(server.call, "memory_search", query=SEED_QUERY) for _ in range(20)])
        listing = median([timed(server.call, "memory_list", namespace="project/p1") for _ in range(20)])
        path = f"project/p1/NOTE_{letters(1, 4).upper()}"
        content = server.call("memory_read", path=path)["content"]
        written, updates, foreign = [], [], []
        for revision in range(1, 12):
            before = writer.written_bytes()
            updates.append(timed(writer.call, "memory_update", path=path, expected_revision=revision,
                                 content=content, agent=AGENT))
            written.append(writer.written_bytes() - before)
            foreign.append(timed(server.call, "memory_search", query=SEED_QUERY))
        pack = len(server.answer("memory_context_pack", query=SEED_QUERY))
        return peak, rebuild, first, warm, median(foreign), listing, median(updates), median(written) / 1000, pack


def print_numbers(setup, baseline, memory, old_memory, records):
    """`memory` and `old_memory` are two copies of one seeded store."""
    names = ["Peak memory, MB", "Search without a saved index, ms", "First search, ms", "Warm search, ms", "Search after a foreign write, ms",
             f"List of {records // 10}, ms", "Update, ms", "Written per update, KB", "Context pack, bytes"]
    print(f"\n| Program, {records} records | {' | '.join(names)} |")
    print("|---|" + "---:|" * len(names))
    rows = [("this version", setup.programs / "master-memory-unit", setup.env(memory))]
    if baseline:
        rows.append(("baseline", baseline / "master-memory-unit", setup.env(old_memory)))
    for label, program, env in rows:
        numbers = "{:.1f} | {:.1f} | {:.1f} | {:.2f} | {:.2f} | {:.2f} | {:.2f} | {:.1f} | {}".format(*measure(program, env))
        print(f"| {label} | {numbers} |")
    sizes = []
    for name in TOOL_COUNTS:
        with setup.server(name) as server:
            sizes.append(f"{name} {len(json.dumps(server.request('tools/list', {}), separators=(',', ':')))}")
    print("\nTool descriptions, bytes:", ", ".join(sizes))


def print_numbers_in(setup, baseline, folder, records):
    """The same numbers for copies of the store in `folder`, for example on a network folder."""
    copies = folder.resolve() / f"mmu-check-{os.getpid()}"
    try:
        memory, old_memory = copies / "new", copies / "old"
        shutil.copytree(setup.memory, memory)
        if baseline:
            shutil.copytree(setup.memory, old_memory)
        print_numbers(setup, baseline, memory, old_memory, records)
    finally:
        shutil.rmtree(copies, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", type=pathlib.Path, required=True, help="folder with the four programs")
    parser.add_argument("--baseline", type=pathlib.Path, help="folder with older programs")
    parser.add_argument("--records", type=int, default=550)
    parser.add_argument("--memory-in", type=pathlib.Path, metavar="DIR",
                        help="only print the numbers, with the memory in this folder")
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
        baseline = options.baseline and options.baseline.resolve()
        if options.memory_in:
            print_numbers_in(setup, baseline, options.memory_in, options.records)
            return
        copy = folder / "baseline"
        shutil.copytree(setup.memory, copy)
        print_numbers(setup, baseline, setup.memory, copy, options.records)
        print()
        for step in (check_search, check_change_log, check_overlap, check_words, check_recall, check_reads,
                     check_batch_read, check_killed_writer, check_creation_race, check_text):
            step(setup)
            print("ok", step.__name__)
        if baseline:
            check_old_beside_new(setup, baseline)
            print("ok check_old_beside_new")
        with setup.server("master-memory-unit") as server:
            for step in (check_changes, check_agenda, check_duplicates, check_edits, check_graph):
                step(server)
                print("ok", step.__name__)
        for step in (check_short, check_locks, check_messages, check_dashboard, check_waiting, check_crowd,
                     check_redis_restart, check_programs, check_daily):
            step(setup)
            print("ok", step.__name__)
        if baseline and (baseline / "master-memory-unit-imc").is_file():
            check_old_board(setup, baseline)
            print("ok check_old_board")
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
