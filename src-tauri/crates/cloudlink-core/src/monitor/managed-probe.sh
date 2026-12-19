# Shared by activation, stop and uninstall. Check every path before the first write.
set -eu
conflict() { echo CLOUDLINK_ERR=UNMANAGED_CONFLICT >&2; exit 42; }
if [ "$SCOPE" = system ]; then
  umask 022
  BASE=/opt/cloudlink-probe
  DATA_DIR=/var/lib/cloudlink-probe
  UNIT_DIR=/etc/systemd/system
  ctl() { systemctl "$@"; }
  probe() { runuser -u cloudlink-probe -- "$BIN" "$@"; }
else
  umask 077
  BASE="$HOME/.local/share/cloudlink-probe"
  DATA_DIR="$BASE/data"
  UNIT_DIR="$HOME/.config/systemd/user"
  export XDG_RUNTIME_DIR="/run/user/$(id -u)"
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
  ctl() { systemctl --user "$@"; }
  probe() { "$BIN" "$@"; }
fi
NAME=cloudlink-probe.service
UNIT="$UNIT_DIR/$NAME"
BIN_DIR="$BASE/bin"
BIN="$BIN_DIR/cloudlink-probe"
MARKER="$BASE/.cloudlink.json"
DATA_MARKER="$DATA_DIR/.cloudlink.json"
DB_PATH="$DATA_DIR/probe.db"

# Serialize concurrent SSH sessions without creating a lock file in an unverified directory.
LOCK_ROOT=/opt
if [ "$SCOPE" = user ]; then LOCK_ROOT="$HOME"; fi
exec 9<"$LOCK_ROOT"
flock -n 9 || exit 42
for dir in "$BASE" "$BIN_DIR" "$DATA_DIR" "$UNIT_DIR"; do
  while [ "$dir" != / ]; do
    [ ! -L "$dir" ] || conflict
    if [ -e "$dir" ]; then [ -d "$dir" ] || conflict; fi
    dir=$(dirname -- "$dir")
  done
done
for file in "$BIN" "$MARKER" "$UNIT" "$BIN.prev" "$MARKER.prev" "$BASE/$NAME.prev" \
            "$DATA_MARKER" "$DB_PATH" "$DB_PATH-wal" "$DB_PATH-shm" "$DB_PATH-journal"; do
  [ ! -L "$file" ] || conflict
  if [ -e "$file" ]; then
    [ -f "$file" ] && [ "$(stat -c %h "$file")" = 1 ] || conflict
  fi
done
if [ -d "$DATA_DIR" ]; then
  [ -f "$DATA_MARKER" ] && [ "$(cat "$DATA_MARKER")" = '{"managedBy":"cloudlink","kind":"cloudlink-probe-data"}' ] || conflict
fi
if [ -f "$MARKER" ]; then
  grep -q '^[{]"managedBy":"cloudlink","kind":"cloudlink-probe",' "$MARKER" || conflict
  grep -Fq "\"serviceScope\":\"$SCOPE\"" "$MARKER" || conflict
  [ -f "$BIN" ] || conflict
  HASH=$(sha256sum "$BIN" | cut -d ' ' -f 1)
  grep -Fq "\"sha256\":\"$HASH\"" "$MARKER" || conflict
elif [ -d "$BASE" ]; then
  # A user uninstall can leave just the separately marked history in BASE.
  [ "$SCOPE" = user ] && [ -f "$DATA_MARKER" ] && [ -z "$(find "$BASE" -mindepth 1 -maxdepth 1 ! -name data -print -quit)" ] || conflict
fi
if [ -e "$UNIT" ]; then
  [ -f "$MARKER" ] && [ "$(head -n 1 "$UNIT")" = '# Managed-By: cloudlink-probe' ] || conflict
elif [ -e "$BIN" ]; then
  conflict
fi
if [ -f "$MARKER.prev" ] || [ -f "$BIN.prev" ]; then
  [ -f "$MARKER.prev" ] && [ -f "$BIN.prev" ] || conflict
  grep -q '^[{]"managedBy":"cloudlink","kind":"cloudlink-probe",' "$MARKER.prev" || conflict
  HASH=$(sha256sum "$BIN.prev" | cut -d ' ' -f 1)
  grep -Fq "\"sha256\":\"$HASH\"" "$MARKER.prev" || conflict
fi
if [ -e "$BASE/$NAME.prev" ]; then
  [ "$(head -n 1 "$BASE/$NAME.prev")" = '# Managed-By: cloudlink-probe' ] || conflict
fi
