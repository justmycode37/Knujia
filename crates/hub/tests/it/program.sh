#!/bin/sh
# Stands in for the programs that agents run in, under their names (see crew.rs). There is only one
# of it, because macOS examines every new program before it runs for the first time, which takes long.
name=${0##*/}
root=${0%/bin/*}
case "$1 $2" in
'auth status' | 'login status' | 'usage --json')
    if [ -e "$root/asked-$name" ]; then . "$root/asked-$name"; fi
    exit
    ;;
esac
me=${PWD##*/}
# In one line, and in one piece, because several may start at the same time.
(set -f; IFS='
'; echo "$me $$" $* > "$root/log/$$")
cat "$root/log/$$" >> "$root/log/starts"
if [ -e "$root/does-$name" ]; then . "$root/does-$name"; else . "$root/does"; fi
