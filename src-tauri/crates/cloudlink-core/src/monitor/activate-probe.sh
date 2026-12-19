[ -f "$STAGE_BIN" ] && [ ! -L "$STAGE_BIN" ] || conflict
if [ "$SCOPE" = system ]; then
  # Dedicated least-privilege system account (never docker or sudo groups)
  if ! id -u cloudlink-probe >/dev/null 2>&1; then
    NOLOGIN=/usr/sbin/nologin
    [ -x "$NOLOGIN" ] || NOLOGIN=/sbin/nologin
    [ -x "$NOLOGIN" ] || NOLOGIN=/bin/false
    if command -v useradd >/dev/null 2>&1; then
      useradd --system --no-create-home --shell "$NOLOGIN" cloudlink-probe
    elif command -v adduser >/dev/null 2>&1; then
      adduser --system --no-create-home --group --shell "$NOLOGIN" cloudlink-probe
    else
      echo "CLOUDLINK_ERR=PERMISSION_DENIED" >&2
      exit 44
    fi
  fi
  command -v runuser >/dev/null || exit 44
  install -d -m 0755 "$BASE" "$BIN_DIR"
  install -d -m 0750 -o cloudlink-probe -g cloudlink-probe "$DATA_DIR"
  SERVICE_USER='User=cloudlink-probe
Group=cloudlink-probe'
  HARDENING='PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes
CapabilityBoundingSet=
ReadWritePaths=/var/lib/cloudlink-probe'
  TARGET=multi-user.target
else
  mkdir -p "$BASE" "$BIN_DIR" "$DATA_DIR" "$UNIT_DIR"
  chmod 0700 "$DATA_DIR"
  SERVICE_USER=''
  HARDENING=''
  TARGET=default.target
fi
if [ ! -f "$DATA_MARKER" ]; then
  (set -C; echo '{"managedBy":"cloudlink","kind":"cloudlink-probe-data"}' > "$DATA_MARKER")
fi

WORK=$(mktemp -d "$BASE/.activate.XXXXXX")
UNIT_TMP=$(mktemp "$UNIT_DIR/.cloudlink-probe.XXXXXX")
cleanup() {
  rm -f -- "$UNIT_TMP" "$WORK/bin" "$WORK/marker" "$WORK/old-bin" "$WORK/old-marker" "$WORK/old-unit"
  rmdir "$WORK" 2>/dev/null || true
}
trap cleanup EXIT
install -m 0755 "$STAGE_BIN" "$WORK/bin"
[ "$(sha256sum "$WORK/bin" | cut -d ' ' -f 1)" = "$EXPECTED_SHA" ] || exit 41
printf '%s\n' "$NEW_MARKER" > "$WORK/marker"
cat > "$UNIT_TMP" <<CLOUDLINK_UNIT_EOF
# Managed-By: cloudlink-probe
[Unit]
Description=CloudLink Low-Privilege Telemetry Probe
After=network.target
StartLimitIntervalSec=60
StartLimitBurst=10

[Service]
Type=simple
$SERVICE_USER
ExecStart="$BIN" run --db "$DB_PATH" --interval-secs $INTERVAL --flush-secs $FLUSH --retention-days $RETENTION --budget-mib $BUDGET
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes
$HARDENING

[Install]
WantedBy=$TARGET
CLOUDLINK_UNIT_EOF
chmod 0644 "$UNIT_TMP"
WAS_ACTIVE=0
WAS_ENABLED=0
if [ -f "$BIN" ]; then
  cp -p "$BIN" "$WORK/old-bin"
  cp -p "$MARKER" "$WORK/old-marker"
  cp -p "$UNIT" "$WORK/old-unit"
  ctl is-active --quiet "$NAME" && WAS_ACTIVE=1
  ctl is-enabled --quiet "$NAME" && WAS_ENABLED=1
fi
rollback() {
  trap - EXIT HUP INT TERM
  set +e
  ctl disable --now "$NAME" >/dev/null 2>&1
  if [ ! -f "$WORK/old-bin" ]; then
    rm -f -- "$UNIT" "$BIN" "$MARKER"
    ctl daemon-reload
    cleanup
    rmdir "$BIN_DIR" "$BASE" 2>/dev/null
    exit 45
  fi
  # Leave recovery copies in place if restoration itself fails.
  mv -f "$WORK/old-bin" "$BIN" && mv -f "$WORK/old-marker" "$MARKER" &&
    cp -p "$WORK/old-unit" "$UNIT_TMP" && mv -f "$UNIT_TMP" "$UNIT" && ctl daemon-reload || exit 47
  ctl reset-failed "$NAME" >/dev/null 2>&1
  if [ "$WAS_ENABLED" = 1 ]; then ctl enable "$NAME" >/dev/null 2>&1 || exit 47; fi
  if [ "$WAS_ACTIVE" = 1 ]; then
    ctl restart "$NAME" && ctl is-active --quiet "$NAME" || exit 47
  fi
  probe snapshot --db "$DB_PATH" --json >/dev/null || exit 47
  cleanup
  echo CLOUDLINK_ERR=HEALTH_FAILED_ROLLED_BACK >&2
  exit 46
}
trap rollback EXIT
trap 'exit 45' HUP INT TERM
mv -f "$WORK/bin" "$BIN"
mv -f "$WORK/marker" "$MARKER"
mv -f "$UNIT_TMP" "$UNIT"
ctl daemon-reload
ctl reset-failed "$NAME" >/dev/null 2>&1 || true
ctl enable "$NAME" >/dev/null 2>&1
ctl restart "$NAME"
# The daemon persists this invocation after committing its own startup sample.
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
  if ctl is-active --quiet "$NAME"; then
    CLOUDLINK_EXPECT_INVOCATION=$(ctl show -p InvocationID --value "$NAME")
    export CLOUDLINK_EXPECT_INVOCATION
    if [ -n "$CLOUDLINK_EXPECT_INVOCATION" ] && OUT=$(probe health --db "$DB_PATH" --max-age-secs 90 --json 2>/dev/null) &&
        [ "$CLOUDLINK_EXPECT_INVOCATION" = "$(ctl show -p InvocationID --value "$NAME")" ] && ctl is-active --quiet "$NAME"; then
      trap - EXIT HUP INT TERM
      cleanup
      printf '%s\n' "$OUT"
      exit 0
    fi
  fi
  sleep 1
done
exit 45
