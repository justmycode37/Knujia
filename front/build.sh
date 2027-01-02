#!/bin/sh
# build.sh <directory> [<kind>…]: knujia for other people's computers, built on a Mac, because nobody else's minutes are
# ours to spend. Everything that it needs comes into <directory>/tools, and nothing onto this computer; the programs are
# in <directory>/programs then. Kinds: linux-x86_64, which is the hub at Vercel, linux-aarch64, macos-aarch64, macos-x86_64.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$1/tools" "$1/programs"
all=$(cd "$1" && pwd) tools=$all/tools
shift
[ $# -gt 0 ] || set -- linux-x86_64 linux-aarch64 macos-aarch64 macos-x86_64
rustup=$(command -v rustup)
export RUSTUP_HOME="$tools/rustup" CARGO_HOME="$tools/cargo" CARGO_TARGET_DIR="$tools/target"
[ -d "$RUSTUP_HOME/toolchains" ] || "$rustup" toolchain install stable --profile minimal --no-self-update
[ -x "$tools/zig/bin/cargo-zigbuild" ] || { python3 -m venv "$tools/zig" && "$tools/zig/bin/pip" install --quiet cargo-zigbuild==0.25.1 ziglang==0.17.1; }
export PATH="$tools/zig/bin:$(dirname "$rustup"):/usr/bin:/bin"
cd "$here"
for kind in "$@"; do
  case $kind in
    linux-*) target=${kind#linux-}-unknown-linux-musl how=zigbuild ;;
    macos-*) target=${kind#macos-}-apple-darwin how=build ;;
    *) echo "There is no program for $kind." >&2; exit 1 ;;
  esac
  "$rustup" target add "$target"
  nice cargo "$how" --release --locked -p knujia --target "$target"
  cp "$CARGO_TARGET_DIR/$target/release/knujia" "$all/programs/$kind"
done
ls -l "$all/programs"
