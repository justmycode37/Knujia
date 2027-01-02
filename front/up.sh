#!/bin/sh
# up.sh <programs> <knujia> [<address>]: brings this version to Vercel. <programs> is what build.sh has made, and <knujia>
# the one of them that runs here. Without an address it is a preview with a sandbox and a drive of its own, and only who
# may see the project gets to it. With the address of the project, such as https://knujia.com, it is the real one. Nobody
# notices: a hub that is awake goes on, and the next time it wakes up it is the new one, after 45 minutes at most.
set -eu
here=$(cd "$(dirname "$0")" && pwd) all=$(mktemp -d)
trap 'rm -rf "$all"' EXIT
[ -d "$here/.vercel" ] || { echo "Which project on Vercel is it? Say so once: cd '$here' && vercel link" >&2; exit 1; }
sh "$here/pack.sh" "$1" "$all/front"
sh "$here/first.sh" "$2" "$all/front"
cp -R "$here/.vercel" "$all/front"
cd "$all/front"
kind=preview
[ -z "${3:-}" ] || kind=production
# The secret between the front and the hub. All tokens are signed with it, so it stays for ever.
vercel env ls "$kind" 2>/dev/null </dev/null | grep -q KNUJIA_FRONT || openssl rand -hex 32 | tr -d '\n' | vercel env add KNUJIA_FRONT "$kind" --sensitive >/dev/null
vercel deploy --target="$kind" --yes </dev/null 2>"$all/log" >"$all/url" || { cat "$all/log" >&2; exit 1; }
cat "$all/url"
[ "$kind" = preview ] || curl -fsS "$3/first.html" | cmp - public/first.html || { echo "$3 still shows something else. vercel rollback goes back to the last one." >&2; exit 1; }
