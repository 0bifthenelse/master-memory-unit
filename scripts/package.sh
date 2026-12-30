#!/bin/sh
# Packs the static programs, the installer and the documentation into dist/ for machines without Rust. Builds nothing.
set -eu
cd "$(dirname -- "$0")/.."

triple=$(uname -m)-unknown-linux-musl
built=target/$triple/release
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
name=master-memory-unit-$version-$triple

stage=$(mktemp -d)
trap 'rm -rf "${stage:?}"' EXIT
mkdir -p "$stage/$name/bin" dist
for program in master-memory-unit master-short-memory-unit master-memory-unit-imc memory-unit; do
    if [ "$("$built/$program" --version 2>/dev/null)" != "$program $version" ]; then
        printf 'package.sh: %s is missing or is not version %s. Build it first:\n  cargo build --release --locked --target %s\n' \
            "$built/$program" "$version" "$triple" >&2
        exit 1
    fi
    cp "$built/$program" "$stage/$name/bin/"
    chmod 755 "$stage/$name/bin/$program"
done
cp -R install.sh README.md docs license.txt notice.txt skills "$stage/$name/"
mkdir "$stage/$name/config"
cp config/redis.conf config/master-memory-redis.service "$stage/$name/config/"

tar -C "$stage" -czf "dist/$name.tar.gz" "$name"
printf 'dist/%s.tar.gz\n' "$name"
