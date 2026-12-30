#!/bin/sh
# Installs the master memory unit for the current user: programs in ~/.local/bin, the omp servers and the omp skill.
# POSIX shell and static programs, so it runs on any Linux distribution. See README.md, Install.
set -eu

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
bin=${PREFIX:-$HOME/.local}/bin
saved=${XDG_STATE_HOME:-$HOME/.local/state}/master-memory-unit/previous
run=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/master-memory
omp=$HOME/.omp/agent
triple=$(uname -m)-unknown-linux-musl
programs='master-memory-unit master-short-memory-unit master-memory-unit-imc memory-unit'

die() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

usage() {
    cat <<'EOF'
Usage: ./install.sh [--with-redis | --rollback | --help]
  (no option)    install or update the programs, the omp servers and the omp skill
  --with-redis   also run a private Redis or Valkey for short-term memory
  --rollback     put the previous programs and skill back
PREFIX changes the target. Default: $HOME/.local, with the programs in $PREFIX/bin.
EOF
}

# Succeeds when directory $1 holds all programs and they run here as version $2. An empty version accepts any.
has_programs() {
    for name in $programs; do
        reported=$("$1/$name" --version 2>/dev/null) || return 1
        case $reported in
            "$name $2") ;;
            "$name "*) [ -z "$2" ] || return 1 ;;
            *) return 1 ;;
        esac
    done
}

# Prints the directory to install from: a release archive, else a build of this source version.
find_programs() {
    if has_programs "$here/bin" ''; then
        printf '%s\n' "$here/bin"
        return
    fi
    for dir in "$here/target/$triple/release" "$here/target/release"; do
        if has_programs "$dir" "$version"; then
            printf '%s\n' "$dir"
            return
        fi
    done
    return 1
}

# Only for a source checkout.
build_programs() {
    [ -f "$here/Cargo.toml" ] || die "the programs in $here/bin do not run on this machine ($(uname -m))"
    command -v cargo >/dev/null 2>&1 ||
        die "version $version is not built and cargo is missing: install Rust, or use an archive from scripts/package.sh"
    cd "$here"
    if rustup show active-toolchain >/dev/null 2>&1; then
        rustup target add "$triple"
        cargo build --release --locked --target "$triple"
    else
        cargo build --release --locked
    fi
}

# Copies program $1 over $2 in one step. A running process keeps its old file.
replace_program() {
    cp "$1" "$2.new"
    chmod 755 "$2.new"
    mv -f "$2.new" "$2"
}

is_up_to_date() {
    for name in $programs; do
        cmp -s "$source/$name" "$bin/$name" || return 1
    done
}

install_programs() {
    if is_up_to_date; then
        echo 'Programs: already up to date.'
        return
    fi
    for name in $programs; do
        if [ -f "$bin/$name" ]; then cp -p "$bin/$name" "$saved/$name"; fi
        replace_program "$source/$name" "$bin/$name"
    done
    echo "Programs: installed in $bin."
}

# One real request to the installed server, on an empty store that is removed again.
check_installed() {
    store=$(mktemp -d)
    request='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_initialize","arguments":{}}}'
    answer=$(printf '%s\n' "$request" | MMU_ROOT=$store "$bin/master-memory-unit") || answer=''
    rm -rf "${store:?}"
    case $answer in
        *'"isError":false'*) ;;
        *) return 1 ;;
    esac
}

restore_previous() {
    for name in $programs; do
        if [ -f "$saved/$name" ]; then replace_program "$saved/$name" "$bin/$name"; fi
    done
    if [ -d "$saved/skill" ]; then
        rm -rf "${omp:?}/skills/master-memory-unit"
        cp -R "$saved/skill" "$omp/skills/master-memory-unit"
    fi
    echo 'Previous programs and skill are back.'
}

print_registration() {
    root=${MMU_ROOT:-/master/memory}
    if [ ! -w "$root" ]; then
        printf 'Create the memory folder once:\n  sudo install -d -m 700 -o "$(id -un)" -g "$(id -gn)" "%s"\n' "$root"
    fi
    redis=${MMU_SHORT_REDIS_ADDR:-redis+unix://$run/redis.sock}
    cat <<EOF
Add these servers to your MCP client (omp: $omp/mcp.json, under "mcpServers"):
  "master-memory-unit": {"type": "stdio", "command": "$bin/master-memory-unit", "args": [], "timeout": 30000,
    "env": {"MMU_ROOT": "$root", "MMU_ANSWER": "text"}},
  "master-short-memory-unit": {"type": "stdio", "command": "$bin/master-short-memory-unit", "args": [], "timeout": 30000,
    "env": {"MMU_ROOT": "$root", "MMU_SHORT_REDIS_ADDR": "$redis", "MMU_ANSWER": "text"}},
  "master-memory-unit-imc": {"type": "stdio", "command": "$bin/master-memory-unit-imc", "args": [], "timeout": 30000,
    "env": {"MMU_SHORT_REDIS_ADDR": "$redis", "MMU_ANSWER": "text"}}
EOF
}

hint_text_answers() {
    if ! grep -q MMU_ANSWER "$1"; then
        echo 'omp: shorter answers for agents: add "MMU_ANSWER": "text" to the env of the three servers.'
    fi
}

# Points existing omp servers at the new programs. Changes only the three command paths and keeps the file mode.
register_omp() {
    config=$(readlink -f "$omp/mcp.json" 2>/dev/null) || config=$omp/mcp.json
    if grep -q "\"$bin/master-memory-unit\"" "$config" 2>/dev/null; then
        hint_text_answers "$config"
        return
    fi
    if ! grep -q '/MASTER_MEMORY_UNIT"' "$config" 2>/dev/null; then
        print_registration
        return
    fi
    cp -p "$config" "$config.new"
    sed -e "s#\"[^\"]*/MASTER_MEMORY_UNIT\"#\"$bin/master-memory-unit\"#" \
        -e "s#\"[^\"]*/MASTER_SHORT_MEMORY_UNIT\"#\"$bin/master-short-memory-unit\"#" \
        -e "s#\"[^\"]*/MASTER_MEMORY_UNIT_IMC\"#\"$bin/master-memory-unit-imc\"#" "$config" >"$config.new"
    mv -f "$config.new" "$config"
    echo 'omp: servers point at the new programs. New omp sessions use them.'
    hint_text_answers "$config"
}

install_skill() {
    [ -d "$omp" ] || return 0
    skill=$omp/skills/master-memory-unit
    if diff -r "$here/skills/master-memory-unit" "$skill" >/dev/null 2>&1; then return; fi
    mkdir -p "$omp/skills"
    rm -rf "${saved:?}/skill.new"
    cp -R "$here/skills/master-memory-unit" "$saved/skill.new"
    if [ -d "$skill" ]; then
        rm -rf "${saved:?}/skill"
        mv "$skill" "$saved/skill"
    fi
    mv "$saved/skill.new" "$skill"
    echo 'omp: skill master-memory-unit updated.'
}

install_redis() {
    [ ! -S "$run/redis.sock" ] || die "a Redis already uses $run/redis.sock"
    server=$(command -v redis-server || command -v valkey-server) ||
        die 'install redis or valkey with your package manager first'
    settings=${XDG_CONFIG_HOME:-$HOME/.config}
    mkdir -p "$settings/master-memory-unit"
    cp "$here/config/redis.conf" "$settings/master-memory-unit/redis.conf"
    if systemctl --user show-environment >/dev/null 2>&1; then
        mkdir -p "$settings/systemd/user"
        sed "s#@REDIS_SERVER@#$server#" "$here/config/master-memory-redis.service" \
            >"$settings/systemd/user/master-memory-redis.service"
        systemctl --user daemon-reload
        systemctl --user enable --now master-memory-redis.service
        return
    fi
    data=${XDG_STATE_HOME:-$HOME/.local/state}/master-memory-redis
    cat <<EOF
No systemd user manager here (OpenRC, runit, s6). Start Redis at login with:
  mkdir -p -m 700 $run $data && $server $settings/master-memory-unit/redis.conf --daemonize yes \\
    --unixsocket $run/redis.sock --pidfile $run/redis.pid --dir $data
EOF
}

[ -z "${SUDO_USER:-}" ] || die 'run it without sudo: it installs for the user who runs it'
case ${1:-} in
    '' | --with-redis) ;;
    --rollback)
        [ -f "$saved/master-memory-unit" ] || die 'no previous version is saved'
        restore_previous
        exit
        ;;
    --help | -h) usage; exit ;;
    *) usage >&2; exit 2 ;;
esac

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/Cargo.toml" 2>/dev/null | head -n 1)
if ! source=$(find_programs); then
    build_programs
    source=$(find_programs) || die "the build gave no usable programs of version $version for $(uname -m)"
fi

mkdir -p "$bin" "$saved"
install_programs
if ! check_installed; then
    restore_previous
    die 'the new server did not answer. Your MCP client was not changed'
fi
register_omp
install_skill
if [ "${1:-}" = --with-redis ]; then install_redis; fi
case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "Add $bin to PATH, for example in ~/.profile: PATH=\"$bin:\$PATH\"" ;;
esac
echo 'Open sessions keep the old program until they end.'

# Optional steps for this machine only. Git ignores the file, and archives do not contain it.
if [ -f "$here/install.local.sh" ]; then . "$here/install.local.sh"; fi
