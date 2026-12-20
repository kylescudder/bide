# Bide

Bide is a lightweight Linux CLI for persistent countdown timers and one-off
wall-clock alarms. It keeps scheduling, recovery, persistence, and notification
logic behind one scriptable interface so desktop adapters do not need to know
how time is managed.

## Install

### Arch Linux / AUR

Once the initial AUR package is published:

```sh
paru -S bide-bin
systemctl --user enable --now bide.timer
```

The binary package installs the executable and user systemd definitions. It
does not enable user units during package installation.

### GitHub release

Download the versioned binary for your architecture from GitHub Releases, place
it at `~/.local/bin/bide`, then install the files in `systemd/` to
`~/.config/systemd/user/` and run:

```sh
systemctl --user daemon-reload
systemctl --user enable --now bide.timer
```

The persistent user timer invokes a short-lived process every 15 seconds. There
is no daemon. `Persistent=true` recovers missed activations after the user
manager starts; Bide itself records notification delivery before returning,
so overdue items are processed once. A user service cannot wake powered-off
hardware, but overdue items are recovered after boot/login.

## CLI

```sh
bide timer add '1h 30m' --label Laundry
bide alarm add 'tomorrow 08:00' --label 'Wake up'
bide list
bide list --json
bide show ID --json
bide pause ID
bide resume ID
bide adjust ID +5m
bide adjust ID -30s
bide cancel ID
bide restart ID
bide waybar
bide watch --waybar
```

Durations accept combinations of `h`, `m`, and `s`. Alarms accept `HH:MM`,
`tomorrow HH:MM`, and `YYYY-MM-DD HH:MM` in the current local timezone. A bare
time already passed today means tomorrow. Explicit past dates and ambiguous or
nonexistent local DST times are rejected.

`adjust` adds or subtracts time from a running or paused timer. Subtracting
past zero completes the timer straight away and sends its notification.
Adding time to a completed timer starts it again for that long; subtracting
from a completed timer is rejected.

Commands print actionable errors to stderr and return 2 for invalid input or a
failed operation. IDs are UUIDv4 values and may be addressed by an unambiguous
prefix.

## State and timing

State is an atomic, locked JSON document at
`$XDG_STATE_HOME/bide/state.json` (normally
`~/.local/state/bide/state.json`). Its top-level `schema_version` is `1`.
Items include stable `id`, `kind`, `status`, timestamps, timer duration and
remaining values, and the reserved nullable `recurrence` field.

Running timers use Linux `CLOCK_BOOTTIME`, which advances over suspend and is
immune to wall-clock changes. Across reboot, the persisted wall deadline is
used for overdue recovery. Alarms are stored as UTC instants resolved from the
local timezone when created.

Configuration may be written to `$XDG_CONFIG_HOME/bide/config.json`:

```json
{
  "notify_command": "notify-send -u critical -t 0 -- \"$1\" \"$2\"",
  "sound_command": "canberra-gtk-play -i complete"
}
```

Notification command arguments are title (`$1`) and label/body (`$2`). If either
command fails, the command that processed the expiry (usually `tick`) prints
`bide: warning: notification for ID failed: …` to stderr and still exits 0, so
the systemd unit doesn't enter a failed state. The expiry is kept and the
delivery is not retried, so a broken notifier never causes duplicates.

## Waybar contract

`bide waybar` emits exactly one JSON object. `text` is empty when there is
no active countdown. Otherwise it contains the soonest countdown. `tooltip`
lists active timers and upcoming alarms; `class` is `timer` plus `running`,
`paused`, or `idle`; `percentage` is present for active timers; and `alt` is the
displayed stable ID. `watch --waybar` emits one object per line each second so
Waybar refreshes promptly without starting additional processes.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Releasing and AUR publication

Pushing a `v*` tag runs `.github/workflows/release.yml`, builds locked
`x86_64` and `aarch64` Linux binaries, and publishes versioned archives to a
GitHub Release. A maintainer then explicitly runs the **Publish AUR package
(manual)** workflow with that release version. It calculates release and
systemd-file checksums, generates the versioned `bide-bin` PKGBUILD, and pushes
it to the AUR without force-pushing. AUR credentials are therefore never needed
by ordinary CI or GitHub Release jobs, and unavailable credentials cannot turn
a normal release red.

Repository maintainers must configure these GitHub Actions secrets:

- `AUR_USERNAME`: the name recorded in AUR commits
- `AUR_EMAIL`: the email recorded in AUR commits
- `AUR_SSH_PRIVATE_KEY`: an SSH private key whose public key is registered at
  `https://aur.archlinux.org/account/`

The AUR account must own or be a co-maintainer of `bide-bin`. For the first
publication, ensure the package name is available; the workflow's first SSH push
creates it. New-account registration is currently unavailable because of the
AUR's global anti-abuse pause. New maintainers must wait for registration to
reopen and monitor Arch Linux news and the `aur-general` mailing list for status
updates. Once access is available, run the workflow for an existing release by
supplying its version without the `v` prefix. No AUR credential is required for
ordinary CI or GitHub Release builds.

## Tests

`cargo test` runs the unit tests in `src/lib.rs` and the end-to-end tests in
`tests/`. The end-to-end tests run the built `bide` binary as separate processes,
the way the systemd tick does. Each test gets its own temporary
`XDG_STATE_HOME` and `XDG_CONFIG_HOME`. Its notification and sound commands are
replaced with scripts that log each call, so no desktop notification or sound
plays. The tests cover:

- timer and alarm expiry, with exactly one notification
- pause, resume, adjust, restart and cancel
- invalid input
- ID prefixes
- concurrent writers
- corrupt state
- recovery after a reboot
- the Waybar and Rofi output protocols

`bash scripts/check-tests.sh` runs the same tests and also fails if any test is
ignored or filtered out, if a test target is missing, or if fewer than
`MIN_TESTS` tests ran. Raise `MIN_TESTS` in that script when you add tests.
Pull requests run it in the **E2E tests** job.

bide is Linux-only (`CLOCK_BOOTTIME`, `/proc`). On macOS, run the tests in a
container:

```sh
docker run --rm -v "$PWD":/src -w /src -e CARGO_TARGET_DIR=/tmp/target rust:1 bash scripts/check-tests.sh
```

### Desktop integration

`tests/desktop/run.sh target/debug/bide` runs bide against a real Linux
session, and the **Desktop integration** CI job runs it on every pull request:

- **Notifications:** with no config, bide's built-in `notify-send` delivers
  over D-Bus to a small stand-in notification daemon
  (`tests/desktop/notification_server.py`), and `paplay` plays the
  completion sound into a PulseAudio null sink. The checks cover exactly one
  critical, persistent notification, and a warning without a retry when no
  daemon is running.
- **Rofi:** the real `rofi` binary runs bide's script mode on a virtual X
  display (Xvfb), driven by `xdotool`. It creates, pauses and cancels a timer
  and rejects an invalid duration.
- **systemd:** `bide.service` and `bide.timer` are installed as user units,
  verified with `systemd-analyze`, enabled, and must complete a due timer and
  notify once with no other command running.

The script installs into the real `$HOME`, so run it on a disposable machine
or container. It fails unless all 14 checks run.

### Not covered

- **Waybar rendering:** this needs a Wayland compositor. Only the JSON
  contract is tested.
- **`canberra-gtk-play`:** only the `paplay` fallback in the default sound
  command runs.
- **Real suspend and resume, and a real reboot:** reboot recovery is
  simulated by rewriting the persisted `boot_id`.
- **Wall-clock jumps on a live system:** these are unit-tested with a fake
  clock.
- **aarch64:** builds only in the release workflow.
