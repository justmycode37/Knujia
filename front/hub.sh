#!/bin/sh
# Runs the hub in its sandbox, until nothing happens any more. The function in front of it starts this as root, more
# than once if several people come at the same moment, with: the hash of the packed program, the address of the hub,
# the second at which the sandbox is taken away, and where the program was just put, if it was. FRONT and PASS are secrets, and the hub gets only the first one.
umask 077
# Whatever goes on has a minute to come to its end.
program=/opt/knujia/$1 origin=$2 end=$(($3 - 60))
mkdir -p /opt/knujia /run/knujia
chmod 755 /opt/knujia /run/knujia
# All of it is there by now, and this is one step. So nobody ever sees half of it, also if two bring it.
[ -z "$4" ] || mv -f "$4" "/tmp/$1.gz"
exec 9>/run/knujia/lock
flock -n 9 || exit 0

# From then on every second costs something for nothing. The lock stays, so that nobody starts the hub in a sandbox that is
# about to end. Everybody can read what a program was started with, so the secrets come another way.
end_with() {
  sync
  printf 'header = "knujia-front: %s"\nheader = "x-vercel-protection-bypass: %s"\n' "$FRONT" "$PASS" |
    curl -sS --config - --max-time 60 --retry 3 -X POST "$origin/api/asleep$1"
  exit 0
}

if [ ! -x "$program" ]; then
  # Everybody in here can write to /tmp, so it is looked at where nobody else can.
  cp -P "/tmp/$1.gz" "$program.gz" 2>/dev/null || exit 3
  echo "$1  $program.gz" | sha256sum --check --quiet || exit 3
  find /opt/knujia -type f ! -name "$1.gz" -delete
  gunzip -c "$program.gz" >"$program.new" && chmod 755 "$program.new" && mv "$program.new" "$program"
  rm -f "$program.gz" "/tmp/$1.gz"
fi

# The hub is nobody in particular: it can write to its own places on the drive, and never gets more rights. The top of
# the drive is not one of them, or it could put a link there for us to follow.
id hub >/dev/null 2>&1 || useradd --system --home-dir /data/home --shell /usr/sbin/nologin hub
chown root:root /data
chmod 755 /data
mkdir -p /data/home /data/tmp
chown -h hub:hub /data/home /data/tmp
chmod 700 /data/home /data/tmp
# What came from another drive (drive.mjs bring) belongs to nobody here, and a new system may count its users otherwise.
[ "$(stat -c %U /data/home/.knujia 2>/dev/null || echo hub)" = hub ] || chown -Rh hub:hub /data/home
printf %s "$FRONT" >/run/knujia/front
chown hub /run/knujia/front

fails=0
while begun=$(date +%s) && [ "$begun" -lt "$end" ]; do
  env -i PATH=/usr/bin:/bin HOME=/data/home TMPDIR=/data/tmp KNUJIA_HOME=/data/home/.knujia \
    setpriv --reuid hub --regid hub --clear-groups --no-new-privs --inh-caps=-all --ambient-caps=-all --bounding-set=-all \
    sh -c 'mkdir -p "$KNUJIA_HOME/hub" && exec "$0" "$@" 2>>"$KNUJIA_HOME/hub/hub.log"' \
    "$program" serve --host 0.0.0.0 --public "$origin" --front /run/knujia/front --until "$end" 9>&- && break
  # One that ran for a while begins again. One that can't even begin has no use of the rest of the time.
  if [ $(($(date +%s) - begun)) -gt 20 ]; then fails=0; else fails=$((fails + 1)); fi
  [ "$fails" -lt 5 ] || end_with '?broken'
  sleep 1
done
end_with
