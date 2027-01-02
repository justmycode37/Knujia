#!/bin/sh
# first.sh <knujia> <front>: puts the first page into what pack.sh has made, as a hub shows it on which nobody is, with the
# styles and scripts that it needs. Vercel keeps them, so whoever looks at it neither wakes the hub up nor waits for it.
# <knujia> is the same version, for this computer.
set -eu
knujia=$1 to=$2/public home=$(mktemp -d)
openssl rand -hex 32 >"$home/front"
# It is asked for before the hub may have made it.
: >"$home/said"
env -i PATH=/usr/bin:/bin HOME="$home" KNUJIA_HOME="$home/hub" "$knujia" serve --public https://hub.example --front "$home/front" --port 0 >"$home/said" 2>"$home/log" &
hub=$!
trap 'kill "$hub" 2>/dev/null; wait "$hub" 2>/dev/null || :; rm -rf "$home"' EXIT
at=
until at=$(sed -n 's/^The hub is at //p' "$home/said") && [ -n "$at" ]; do
  kill -0 "$hub" 2>/dev/null || { cat "$home/log" >&2; exit 1; }
  sleep 0.1
done
printf 'header = "knujia-front: %s"\nheader = "accept: text/html"\n' "$(cat "$home/front")" >"$home/curl"
get() { mkdir -p "$(dirname "$to$1")" && curl -fsS --config "$home/curl" "$at$2" -o "$to$1"; }
get /first.html /
for file in $(grep -oE '(src|href)="/[^"]*\.(css|js|svg|png)"' "$to/first.html" | cut -d'"' -f2); do get "$file" "$file"; done
# What has its version in its address never changes. Of another version only the hub knows whether it has it.
sed "s|/assets/0/|/assets/$(ls "$to/assets")/|" "$2/vercel.json" >"$home/vercel.json" && cp "$home/vercel.json" "$2/vercel.json"
