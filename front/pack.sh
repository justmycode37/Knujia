#!/bin/sh
# pack.sh <programs> <to>: puts together what goes to Vercel. <programs> is a directory with knujia for each kind of
# computer, such as linux-x86_64, and <to> is a new one. Strangers can't use up what is free in a month with something
# that they don't find: the programs lie at an address that is new each time, and only the hub says it, to whoever has
# an invitation. What it says is in programs.txt, with the SHA-256 that the script compares.
set -eu
from=$1 to=$2 here=$(dirname "$0") there=$(openssl rand -hex 16)
[ -f "$from/linux-x86_64" ] || { echo "$from/linux-x86_64 is missing, and the hub itself runs with that." >&2; exit 1; }
mkdir "$to"
cp -R "$here/api" "$here/public" "$here/hub.sh" "$here/asleep.html" "$here/package.json" "$here/package-lock.json" "$here/vercel.json" "$to"
mkdir -p "$to/public/program/$there"
printf %s "$there" >"$to/programs.txt"
for program in "$from"/*-*; do
  kind=$(basename "$program") packed="$to/public/program/$there/$(basename "$program").gz"
  gzip -9nc "$program" >"$packed"
  printf ' %s=%s' "$kind" "$(shasum -a 256 <"$packed" | cut -c1-64)" >>"$to/programs.txt"
done
cp "$to/public/program/$there/linux-x86_64.gz" "$to"
