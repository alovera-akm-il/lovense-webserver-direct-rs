#!/usr/bin/env bash
# Tests for install.sh and uninstall.sh. They run in a temporary home with a fake systemctl, so nothing on this machine's
# systemd, home directory or ports is touched.
#
#   scripts/service/test_service.sh
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PASS=0
FAIL=0
T="$(mktemp -d)"
trap 'rm -rf "$T"; [ -z "${LISTENER:-}" ] || kill "$LISTENER" 2>/dev/null' EXIT

ok() { PASS=$((PASS + 1)); printf 'PASS %s\n' "$1"; }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL %s\n' "$1"; [ -z "${2:-}" ] || printf '     %s\n' "$2"; }
check() { if eval "$2"; then ok "$1"; else bad "$1" "${3:-}"; fi; }

# a fresh home with a fake systemctl that logs what it is asked and answers like a systemd with the service installed
fresh() {
    H="$T/home$RANDOM"
    mkdir -p "$H/bin"
    mkdir -p "$H/run"
    export HOME="$H" XDG_CONFIG_HOME="" XDG_RUNTIME_DIR="$H/run"
    unset LOVENSE_CONFIG_DIR LOVENSE_LOG_DIR
    LOG="$H/systemctl.log"
    cat > "$H/bin/systemctl" <<FAKE
#!/bin/sh
echo "\$*" >> "$LOG"
case "\$*" in
    *"list-unit-files"*) [ -e "$H/.config/systemd/user/lovense-webserver-direct.service" ] && echo "lovense-webserver-direct.service enabled" ;;
    *"show -p MainPID"*) echo 0 ;;
    *"list-units"*) [ -e "$H/other-active" ] && echo "lovense-server.service loaded active running Lovense toy control server" ;;
esac
exit 0
FAKE
    chmod +x "$H/bin/systemctl"
    printf '#!/bin/sh\necho fake program\n' > "$H/fake-binary"
    chmod +x "$H/fake-binary"
    export SYSTEMCTL="$H/bin/systemctl"
    mkdir -p "$H/sys-bt/hci0"; export BT_SYSFS="$H/sys-bt"
    unset UNIT_DIR
    UNIT="$H/.config/systemd/user/lovense-webserver-direct.service"
}
install() { "$HERE/install.sh" --binary "$H/fake-binary" --port 47991 "$@" 2>&1; }
calls() { cat "$LOG" 2>/dev/null; }

# ---- a dry run changes nothing and shows the unit
fresh
out="$("$HERE/install.sh" --dry-run --binary "$H/fake-binary" --port 47991 2>&1)"
check "a dry run writes nothing" '[ ! -e "$H/.local" ] && [ ! -e "$UNIT" ] && [ ! -e "$LOG" ]'
check "a dry run shows the unit" 'grep -q "ExecStart=.*lovense-webserver-direct --port 47991" <<<"$out" && grep -q "Dry run" <<<"$out"'

# ---- a normal install
fresh
out="$(install)"
check "the program is installed, executable" '[ -x "$H/.local/bin/lovense-webserver-direct" ]'
check "the Wi-Fi wait is not installed by default (the default listens on every interface)" '[ ! -e "$H/.local/bin/lovense-webserver-direct-wait-for-wifi" ]'
check "the unit is written" '[ -f "$UNIT" ]'
check "the unit starts the installed program on the port" 'grep -q "^ExecStart=$H/.local/bin/lovense-webserver-direct --port 47991$" "$UNIT"'
check "and the unit does not wait for it" '! grep -q ExecStartPre "$UNIT"'
check "the unit pins the settings folder" 'grep -q "^Environment=LOVENSE_CONFIG_DIR=$H/.config/lovense-webserver-direct$" "$UNIT"'
check "the unit restarts on failure, but not forever" 'grep -q "^Restart=on-failure" "$UNIT" && grep -q "^StartLimitBurst=" "$UNIT"'
check "the unit starts at login" 'grep -q "^WantedBy=default.target" "$UNIT"'
check "systemd is told in the right order" '[ "$(calls | sed -n 1p)" = "--user daemon-reload" ] && [ "$(calls | sed -n 2p)" = "--user enable lovense-webserver-direct.service" ] && calls | grep -q "^--user restart lovense-webserver-direct.service$"' "$(calls)"
check "it does not touch the settings folder" '[ ! -e "$H/.config/lovense-webserver-direct" ]'
if command -v systemd-analyze >/dev/null 2>&1; then
    v="$(systemd-analyze --user verify "$UNIT" 2>&1 | grep -F -e "$UNIT" -e "lovense-webserver-direct" || true)"    # other units on this machine may warn; only ours counts
    check "systemd-analyze accepts the unit" '[ -z "$v" ]' "$v"
fi

# ---- running it again updates in place
before="$(md5sum < "$UNIT")"
printf '#!/bin/sh\necho newer program\n' > "$H/fake-binary"
out="$(install)"
check "running it again keeps the unit the same" '[ "$(md5sum < "$UNIT")" = "$before" ]'
check "and replaces the program" 'grep -q "newer program" "$H/.local/bin/lovense-webserver-direct"'
check "and restarts the service" '[ "$(calls | grep -c "^--user restart")" = 2 ]'
check "no half-written files are left behind" '[ -z "$(find "$H/.local" "$H/.config/systemd" -name "*.new.*")" ]'

# ---- options
fresh; install --no-start >/dev/null
check "--no-start enables but does not start" 'calls | grep -q "^--user enable" && ! calls | grep -q "^--user restart"'
fresh; install --no-enable >/dev/null
check "--no-enable starts but does not enable" '! calls | grep -q "^--user enable" && calls | grep -q "^--user restart"'
fresh; install --wait-for-wifi >/dev/null
check "--wait-for-wifi installs the helper and the unit waits for the Wi-Fi first" '[ -x "$H/.local/bin/lovense-webserver-direct-wait-for-wifi" ] && grep -q "^ExecStartPre=$H/.local/bin/lovense-webserver-direct-wait-for-wifi 60$" "$UNIT"'
fresh; "$HERE/install.sh" --binary "$H/fake-binary" --prefix "$H/apps" --name toys >/dev/null 2>&1
check "--prefix and --name are honoured" '[ -x "$H/apps/lovense-webserver-direct" ] && [ -f "$H/.config/systemd/user/toys.service" ] && calls | grep -q "enable toys.service"'
fresh; install -- --bind 127.0.0.1 --log-dir "my logs" --config-dir 'x/y?a=1&b=$2%' >/dev/null
check "extra program arguments are passed, quoted for systemd" 'grep -q "^ExecStart=.*--bind 127.0.0.1 --log-dir \"my logs\" --config-dir \"x/y?a=1&b=\$\$2%%\"$" "$UNIT"' "$(grep ExecStart= "$UNIT")"
fresh; mkdir -p "$H/.config/lovense-webserver-direct"; echo '{ "port": 47992 }' > "$H/.config/lovense-webserver-direct/preferences.json"
out="$("$HERE/install.sh" --binary "$H/fake-binary" 2>&1)"
check "the port from preferences.json is the one reported" 'grep -q "localhost:47992" <<<"$out"' "$out"

fresh; install --adapter hci0 --port 47991 >/dev/null
check "--adapter is passed to the program" 'grep -q "^ExecStart=$H/.local/bin/lovense-webserver-direct --port 47991 --adapter hci0$" "$UNIT"' "$(grep ExecStart= "$UNIT")"
fresh; out="$(install)"
check "the unit gives the program time to stop the toys" 'grep -q "^TimeoutStopSec=15$" "$UNIT"'
check "no warnings when a Bluetooth adapter is there and nothing else runs" '! grep -q -e "^Note:" -e "^Warning:" <<<"$out"' "$out"
fresh; rm -r "$H/sys-bt/hci0"; out="$(install)"
check "no Bluetooth adapter is said plainly, and the install still happens" 'grep -q "no Bluetooth adapter" <<<"$out" && [ -f "$UNIT" ]' "$out"
fresh; touch "$H/other-active"; out="$(install)"
check "another running Lovense service is warned about, not touched" 'grep -q "another Lovense service is running: lovense-server.service" <<<"$out" && ! calls | grep -q "stop\|disable"' "$out $(calls)"

# ---- refusals
fresh
for args in "--port abc" "--port 70000" "--name bad/name" "--adapter -x" "--adapter" "--bogus" "--binary"; do
    "$HERE/install.sh" $args >/dev/null 2>&1
    check "refuses: install.sh $args" '[ $? -ne 0 ]'
done
check "a refusal changes nothing" '[ ! -e "$H/.local" ] && [ ! -e "$LOG" ]'
fresh
mkdir -p "$T/repo/scripts/service" && cp "$HERE"/*.sh "$T/repo/scripts/service/"     # a checkout with nothing built in it
out="$("$T/repo/scripts/service/install.sh" --no-build --prefix "$H/apps" 2>&1)"; rc=$?
check "no program and --no-build is an error that says what to do" '[ "$rc" -ne 0 ] && grep -q "cargo build --release" <<<"$out"' "rc=$rc $out"
check "and installs nothing" '[ ! -e "$H/apps" ] && [ ! -e "$UNIT" ]' 

# ---- something else is on the port: installed, not started
fresh
python3 -c "import socket,time; s=socket.socket(); s.bind(('0.0.0.0',47993)); s.listen(1); time.sleep(60)" &
LISTENER=$!
sleep 0.5
out="$("$HERE/install.sh" --binary "$H/fake-binary" --port 47993 2>&1)"
check "a busy port is reported and the service is not started" 'grep -q "Port 47993 is already in use" <<<"$out" && ! calls | grep -q "^--user restart"' "$out"
check "but it is still installed and enabled" '[ -f "$UNIT" ] && calls | grep -q "^--user enable"'
kill "$LISTENER" 2>/dev/null; wait "$LISTENER" 2>/dev/null; LISTENER=""

# ---- uninstall
fresh; install >/dev/null; mkdir -p "$H/.config/lovense-webserver-direct/sessions"; echo keep > "$H/.config/lovense-webserver-direct/sessions/a.json"
: > "$LOG"
out="$("$HERE/uninstall.sh" 2>&1)"
check "uninstall stops and disables the service" 'calls | grep -q "^--user disable --now lovense-webserver-direct.service"' "$(calls)"
check "uninstall removes the unit and the program" '[ ! -e "$UNIT" ] && [ ! -e "$H/.local/bin/lovense-webserver-direct" ] && [ ! -e "$H/.local/bin/lovense-webserver-direct-wait-for-wifi" ]'
check "uninstall keeps your settings and sessions" '[ "$(cat "$H/.config/lovense-webserver-direct/sessions/a.json")" = keep ] && grep -q "are kept" <<<"$out"'
check "uninstall reloads systemd" 'calls | grep -q "^--user daemon-reload"'
out="$("$HERE/uninstall.sh" 2>&1)"
check "uninstall twice is harmless" '[ $? -eq 0 ]' "$out"

fresh; install >/dev/null
out="$("$HERE/uninstall.sh" --keep-program 2>&1)"
check "--keep-program leaves the program" '[ -x "$H/.local/bin/lovense-webserver-direct" ] && [ ! -e "$UNIT" ]'

fresh; install >/dev/null; mkdir -p "$H/.config/lovense-webserver-direct/sessions"; echo keep > "$H/.config/lovense-webserver-direct/sessions/a.json"
out="$("$HERE/uninstall.sh" --purge </dev/null 2>&1)"
check "--purge with no terminal to ask on deletes nothing, not even the service" '[ $? -ne 0 ] || [ -e "$UNIT" ]' "$out"
check "and says why" 'grep -q "no terminal" <<<"$out" && [ -e "$UNIT" ] && [ -e "$H/.config/lovense-webserver-direct/sessions/a.json" ]' "$out"
out="$("$HERE/uninstall.sh" --dry-run --purge 2>&1)"
check "a dry-run purge lists what it would delete and deletes nothing" 'grep -q "would run: rm -rf" <<<"$out" && [ -e "$H/.config/lovense-webserver-direct/sessions/a.json" ]'

# ---- the Wi-Fi wait never blocks a start
out="$(sh "$HERE/wait-for-wifi.sh" 0 2>&1)"
check "the wait helper always exits 0, even when time is up" '[ $? -eq 0 ]' "$out"
start=$(date +%s); sh "$HERE/wait-for-wifi.sh" 2 >/dev/null 2>&1; rc=$?; took=$(( $(date +%s) - start ))
check "and never takes longer than it was given" '[ "$rc" = 0 ] && [ "$took" -le 3 ]' "rc=$rc took=$took"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" = 0 ]
