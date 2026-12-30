# ![Master Memory Unit](docs/banner.svg)

**Master Memory Unit gives AI agents persistent memory across sessions, stored on your own machine.**

![On Monday, agent A saves how you deploy. The fact is a text file on your disk. On Tuesday, agent B finds it.](docs/how-it-works.svg)

It runs on your Linux machine. It needs no account, and it calls no AI model. It works with Model Context Protocol (MCP) clients that can start a local program. With 550 records, a server uses 6 MB of memory.

## Install

You need stable Rust and a C compiler.

```sh
git clone https://github.com/0bifthenelse/master-memory-unit
cd master-memory-unit
./install.sh
```

The programs go to `~/.local/bin`, without root. The installer then prints the settings for your MCP client.

## Create the memory folder

The programs keep the memory in `/master/memory`. Create this folder once, and make your user its owner:

```sh
sudo install -d -m 700 -o "$(id -un)" -g "$(id -gn)" /master/memory
```

Only your user can read and write there. Start the programs as this user, without `sudo`.

To use another folder, set `MMU_ROOT` to its full path.

Try it in your terminal:

```sh
memory-unit ask "remember project/shop DEPLOY We deploy with make ship."
memory-unit ask "find deploy"
```

## Use

Tell your agent "Remember that port 8080 is taken", or ask "What changed since Monday?". The agent selects one of 44 tools. These do the daily work:

| To do this | The agent calls |
|---|---|
| Save a fact | `memory_write` |
| Find it again | `memory_search` |
| Load all facts about a project | `memory_context_pack` |
| See what changed since a date | `memory_changes` |
| See open tasks | `memory_agenda` |
| Reserve a file, so that two agents do not edit it | `short_lock` |
| Send a message to another agent | `imc_dm` |

The [skill for agents](skills/master-memory-unit/SKILL.md) explains when to save a fact and when to search. The [tool guide](docs/mcp-guide.md) lists all tools.

## Programs

| Program | Job | Needs Redis |
|---|---|---|
| `master-memory-unit` | Facts and tasks that last | no |
| `master-short-memory-unit` | Notes for the current work, and locks | yes |
| `master-memory-unit-imc` | Messages between agents | yes |
| `memory-unit` | Your own view of the memory, in the terminal | no |

For the two servers with Redis, install Redis or Valkey. Then run `./install.sh --with-redis`.

## Good to know

- Your facts are text files in `/master/memory`. To move them, set `MMU_ROOT`.
- To save a backup, copy that folder.
- Do not store passwords or keys. The files are not encrypted.
- To return to the previous version, run `./install.sh --rollback`.
- For a machine without Rust, run `scripts/package.sh` and copy the archive.

## Build on top

Write a client in any language, add a tool, or use `mmu_core` as a Rust library. The [maintenance guide](skills/memory-unit-maintenance/SKILL.md) gives the code map, the rules for a clean repository, and the steps for a fork.

## License

[Apache 2.0](license.txt). Made by Core Control Unit, [www.ccunit.net](https://www.ccunit.net).
