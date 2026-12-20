#!/usr/bin/env bash
# Runs bide against a real Linux desktop session:
#   notifications  bide's built-in notify-send and paplay commands, delivering
#                  over D-Bus to a stand-in notification daemon and playing
#                  through PulseAudio into a null sink
#   rofi           the real rofi binary in script mode on a virtual X display
#   systemd        the shipped bide.timer and bide.service as user units
#
# Usage: tests/desktop/run.sh BIDE_BINARY [all|notifications|rofi|systemd]
# Needs: libnotify-bin pulseaudio pulseaudio-utils sound-theme-freedesktop
#        python3-dbus python3-gi rofi xvfb xdotool, and a systemd user manager.
# The systemd part installs into the real $HOME, so run it only on a
# disposable machine such as a CI runner.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="$(realpath "${1:?usage: run.sh BIDE_BINARY [part]}")"
PART="${2:-all}"
OUT="$(mkdir -p "${DESKTOP_OUTPUT:-target/desktop}" && realpath "${DESKTOP_OUTPUT:-target/desktop}")"
RESULTS="$OUT/results.txt"
EXPECTED_CHECKS=14

pass() { echo "ok - $1" | tee -a "$RESULTS"; }
fail() { echo "not ok - $1" | tee -a "$RESULTS" >&2; exit 1; }

# Prints an item's status straight from a state file, without running bide.
status_of() {
  python3 - "$1" "$2" <<'EOF'
import json, sys
try:
    state = json.load(open(sys.argv[1]))
except FileNotFoundError:
    print("missing"); sys.exit()
print(next((i["status"] for i in state["items"] if i["id"] == sys.argv[2]), "missing"))
EOF
}

# Runs `bide tick` until the item completes, appending tick stderr to $3.
tick_until_completed() {
  local state="$1" id="$2" errors="$3"
  for _ in $(seq 1 50); do
    "$BIN" tick 2>>"$errors" || fail "tick exited non-zero"
    [ "$(status_of "$state" "$id")" = completed ] && return 0
    sleep 0.2
  done
  fail "timer $id never completed"
}

wait_for() {
  local what="$1"; shift
  for _ in $(seq 1 100); do
    "$@" >/dev/null 2>&1 && return 0
    sleep 0.1
  done
  fail "timed out waiting for $what"
}

notifications() {
  local tmp; tmp="$(mktemp -d)"
  export XDG_STATE_HOME="$tmp/state" XDG_CONFIG_HOME="$tmp/config"
  local state="$XDG_STATE_HOME/bide/state.json" log="$OUT/notifications.jsonl"
  rm -f "$log"

  export XDG_RUNTIME_DIR="$tmp/runtime"
  mkdir -m 700 "$XDG_RUNTIME_DIR"
  pulseaudio --daemonize=no --exit-idle-time=-1 --disallow-exit \
    --log-target="file:$OUT/pulseaudio.log" &
  local pulse=$!
  python3 "$HERE/notification_server.py" "$log" &
  local server=$!
  trap 'kill $server $pulse 2>/dev/null || true; rm -rf "$tmp"' RETURN
  wait_for "PulseAudio" pactl info
  pactl load-module module-null-sink sink_name=bide_test >/dev/null
  pactl set-default-sink bide_test
  wait_for "the notification daemon" gdbus call --session \
    --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.GetServerInformation

  # No config.json: bide uses its built-in notify-send and sound commands.
  local id; id="$("$BIN" timer add 2s --label Tea)"
  tick_until_completed "$state" "$id" "$OUT/notify-ticks.err"
  if grep -q "bide: warning" "$OUT/notify-ticks.err"; then
    fail "default notification and sound commands succeed: $(cat "$OUT/notify-ticks.err")"
  fi
  pass "the default notify-send and paplay commands succeed"

  python3 - "$log" <<'EOF' || fail "notify-send delivered the expected notification"
import json, sys
records = [json.loads(line) for line in open(sys.argv[1])]
assert len(records) == 1, records
r = records[0]
assert r["summary"] == "Timer complete", r
assert r["body"] == "Tea", r
assert r["urgency"] == 2, r
assert r["expire_timeout"] == 0, r
EOF
  pass "notify-send delivers one critical, persistent 'Timer complete: Tea' notification over D-Bus"

  "$BIN" tick 2>>"$OUT/notify-ticks.err"
  "$BIN" list >/dev/null
  [ "$(wc -l <"$log")" -eq 1 ] || fail "later ticks don't notify again"
  pass "later ticks don't notify again"

  # Without a notification daemon, notify-send fails: bide warns once and
  # keeps the expiry.
  kill "$server"; wait "$server" 2>/dev/null || true
  local second; second="$("$BIN" timer add 2s --label Unheard)"
  : >"$OUT/failed-ticks.err"
  tick_until_completed "$state" "$second" "$OUT/failed-ticks.err"
  grep -q "bide: warning: notification for $second failed" "$OUT/failed-ticks.err" \
    || fail "a missing notification daemon is reported: $(cat "$OUT/failed-ticks.err")"
  pass "a missing notification daemon is reported as a warning"
  : >"$OUT/failed-ticks.err"
  "$BIN" tick 2>>"$OUT/failed-ticks.err"
  if grep -q "bide: warning" "$OUT/failed-ticks.err"; then
    fail "a failed delivery is not retried"
  fi
  [ "$(status_of "$state" "$second")" = completed ] || fail "the expiry is kept"
  pass "a failed delivery is kept as completed and not retried"
}

rofi_flow() {
  local tmp; tmp="$(mktemp -d)"
  export XDG_STATE_HOME="$tmp/state" XDG_CONFIG_HOME="$tmp/config" HOME="$tmp"
  local state="$XDG_STATE_HOME/bide/state.json"
  export DISPLAY=:99
  Xvfb "$DISPLAY" -screen 0 1280x800x24 >"$OUT/xvfb.log" 2>&1 &
  local xvfb=$!
  trap 'kill $xvfb 2>/dev/null || true; rm -rf "$tmp"' RETURN
  wait_for "Xvfb" xdpyinfo

  # Opens rofi in bide's script mode, types each step followed by Enter, then
  # waits for rofi to exit. "<Escape>" presses Escape instead; bide returns to
  # its main menu after each action, so every session ends with one.
  rofi_session() {
    rofi -no-config -show bide -modi "bide:$BIN rofi" >"$OUT/rofi.log" 2>&1 &
    local rofi=$!
    wait_for "the rofi window" xdotool search --sync --onlyvisible --class rofi
    local step
    for step in "$@"; do
      if [ "$step" = "<Escape>" ]; then
        xdotool key Escape
      else
        xdotool type --delay 40 "$step"
        sleep 0.3
        xdotool key Return
      fi
      sleep 0.7
    done
    for _ in $(seq 1 50); do
      kill -0 "$rofi" 2>/dev/null || return 0
      sleep 0.1
    done
    kill "$rofi" 2>/dev/null || true
    fail "rofi did not close"
  }

  rofi_session "New timer" "10m" "Tea" "<Escape>"
  python3 - "$state" <<'EOF' || fail "rofi creates a 10 minute timer labelled Tea"
import json, sys
items = json.load(open(sys.argv[1]))["items"]
assert len(items) == 1, items
assert items[0]["label"] == "Tea" and items[0]["duration_seconds"] == 600, items
assert items[0]["status"] == "running", items
EOF
  pass "the real rofi creates a timer through bide's script mode"

  local id; id="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["items"][0]["id"])' "$state")"
  rofi_session "Tea" "Pause" "<Escape>"
  [ "$(status_of "$state" "$id")" = paused ] || fail "rofi pauses the timer"
  pass "the real rofi pauses a timer from its actions menu"

  rofi_session "Tea" "Cancel" "<Escape>"
  [ "$(status_of "$state" "$id")" = cancelled ] || fail "rofi cancels the timer"
  pass "the real rofi cancels a timer"

  rofi_session "New timer" "5x" "<Escape>"
  python3 - "$state" <<'EOF' || fail "an invalid rofi duration creates nothing"
import json, sys
assert len(json.load(open(sys.argv[1]))["items"]) == 1
EOF
  pass "an invalid duration typed into rofi creates nothing"
}

systemd_timer() {
  unset XDG_STATE_HOME XDG_CONFIG_HOME
  export XDG_RUNTIME_DIR="/run/user/$(id -u)"
  sudo loginctl enable-linger "$USER"
  wait_for "the systemd user manager" test -S "$XDG_RUNTIME_DIR/bus"
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
  wait_for "systemctl --user" systemctl --user show-environment

  local units="$HOME/.config/systemd/user" state="$HOME/.local/state/bide/state.json"
  local log="$OUT/systemd-notify.log"
  rm -rf "$HOME/.local/state/bide" "$log"
  install -Dm755 "$BIN" "$HOME/.local/bin/bide"
  install -Dm644 "$HERE/../../systemd/bide.service" "$units/bide.service"
  install -Dm644 "$HERE/../../systemd/bide.timer" "$units/bide.timer"
  mkdir -p "$HOME/.config/bide"
  python3 - "$log" "$HOME/.config/bide/config.json" <<'EOF2'
import json, shlex, sys
log, path = sys.argv[1:]
command = "printf '%s\\t%s\\n' \"$1\" \"$2\" >> " + shlex.quote(log)
json.dump({"notify_command": command, "sound_command": "true"}, open(path, "w"))
EOF2
  trap 'systemctl --user disable --now bide.timer >/dev/null 2>&1 || true' RETURN

  systemd-analyze --user verify "$units/bide.service" "$units/bide.timer" \
    >"$OUT/systemd-verify.log" 2>&1 || fail "the units verify: $(cat "$OUT/systemd-verify.log")"
  pass "systemd-analyze verifies bide.service and bide.timer"

  systemctl --user daemon-reload
  systemctl --user enable --now bide.timer
  systemctl --user is-active --quiet bide.timer || fail "bide.timer is active"
  pass "bide.timer enables and starts as a user unit"

  local id; id="$("$HOME/.local/bin/bide" timer add 3s --label Systemd)"
  # Only the timer runs bide from here on; the state file is read directly.
  for _ in $(seq 1 60); do
    [ "$(status_of "$state" "$id")" = completed ] && break
    sleep 1
  done
  [ "$(status_of "$state" "$id")" = completed ] \
    || fail "the systemd timer completes the timer: $(systemctl --user status bide.service bide.timer --no-pager 2>&1)"
  pass "bide.timer runs bide tick and completes a due timer on its own"

  [ "$(cat "$log")" = "$(printf 'Timer complete\tSystemd')" ] \
    || fail "the timer's run notifies once: $(cat "$log" 2>&1)"
  pass "the systemd-run tick notifies exactly once"

  local result; result="$(systemctl --user show bide.service -p Result --value)"
  [ "$result" = success ] || fail "bide.service succeeds (Result=$result)"
  pass "bide.service exits successfully"
}

case "$PART" in
  notifications) notifications ;;
  rofi) rofi_flow ;;
  systemd) systemd_timer ;;
  all)
    : >"$RESULTS"
    dbus-run-session -- bash "$0" "$BIN" notifications
    bash "$0" "$BIN" rofi
    bash "$0" "$BIN" systemd
    passed="$(grep -c '^ok - ' "$RESULTS" || true)"
    echo "desktop: $passed of $EXPECTED_CHECKS checks passed"
    [ "$passed" -eq "$EXPECTED_CHECKS" ] || fail "expected $EXPECTED_CHECKS checks; some did not run"
    ;;
  *) echo "unknown part: $PART" >&2; exit 2 ;;
esac
