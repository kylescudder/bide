//! End-to-end journeys through the built `bide` binary. Every step is a fresh
//! process sharing only the persisted state file, as with the systemd tick.

mod support;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::Value;
use std::{collections::HashSet, fs, process::Stdio, time::Duration};
use support::Sandbox;

const EXPIRY_LIMIT: Duration = Duration::from_secs(8);

fn remaining(item: &Value) -> i64 {
    item["remaining_seconds"]
        .as_i64()
        .expect("remaining_seconds")
}

#[test]
fn a_fresh_install_lists_nothing() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.ok(&["list"]), "");
    assert!(sandbox.items().is_empty());
}

#[test]
fn a_timer_expires_and_notifies_exactly_once() {
    let sandbox = Sandbox::new();
    // The boot clock has whole-second resolution, so a 1s timer can already be
    // due by the next command. 2s guarantees it is still running here.
    let id = sandbox.add_timer("2s", "Tea");
    assert_eq!(sandbox.show(&id)["status"], "running");
    assert!(sandbox.notifications().is_empty());

    let item = sandbox.tick_until_status(&id, "completed", EXPIRY_LIMIT);
    assert!(item["completed_at"].is_string(), "{item}");
    assert!(item["notified_at"].is_string(), "{item}");
    assert_eq!(sandbox.notifications(), ["Timer complete\tTea"]);
    assert_eq!(sandbox.sounds(), ["played"]);

    sandbox.ok(&["tick"]);
    sandbox.ok(&["list"]);
    assert_eq!(sandbox.notifications().len(), 1, "no repeat notification");
    assert_eq!(sandbox.sounds().len(), 1, "no repeat sound");
}

#[test]
fn an_unlabelled_timer_notifies_with_its_title() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("1s", "");
    sandbox.tick_until_status(&id, "completed", EXPIRY_LIMIT);
    assert_eq!(sandbox.notifications(), ["Timer complete\tTimer complete"]);
}

#[test]
fn an_alarm_fires_at_its_wall_clock_time() {
    let sandbox = Sandbox::new();
    let when = (Utc::now() + ChronoDuration::seconds(2)).to_rfc3339();
    let id = sandbox
        .ok(&["alarm", "add", &when, "--label", "Standup"])
        .trim()
        .to_string();
    uuid::Uuid::parse_str(&id).expect("alarm add prints a UUID");

    let items = sandbox.items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["kind"], "alarm");
    assert_eq!(items[0]["status"], "running");
    let deadline: DateTime<Utc> = items[0]["deadline"].as_str().unwrap().parse().unwrap();
    assert_eq!(deadline, when.parse::<DateTime<Utc>>().unwrap());

    sandbox.tick_until_status(&id, "completed", EXPIRY_LIMIT);
    assert_eq!(sandbox.notifications(), ["Alarm\tStandup"]);
}

#[test]
fn a_failed_notification_still_completes_once_without_retrying() {
    let sandbox = Sandbox::with_failing_notifier();
    let id = sandbox.add_timer("1s", "Laundry");
    std::thread::sleep(Duration::from_millis(1100));
    let mut warnings = String::new();
    let started = std::time::Instant::now();
    // Read the file directly: `show` would refresh and deliver the warning itself.
    while sandbox.read_state()["items"][0]["status"] != "completed" {
        assert!(started.elapsed() < EXPIRY_LIMIT, "timer never completed");
        let tick = sandbox.run(&["tick"]);
        assert_eq!(tick.code, 0, "a failed delivery doesn't fail the tick");
        warnings.push_str(&tick.stderr);
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(
        warnings.trim(),
        format!(
            "bide: warning: notification for {id} failed: notification or sound command failed"
        ),
        "the tick reports the failed delivery once"
    );
    assert!(sandbox.show(&id)["notified_at"].is_string());
    assert_eq!(sandbox.notifications(), ["Timer complete\tLaundry"]);

    let again = sandbox.run(&["tick"]);
    assert_eq!(again.code, 0);
    assert_eq!(again.stderr, "", "no warning without a new delivery");
    assert_eq!(
        sandbox.show(&id)["status"],
        "completed",
        "expiry is not rolled back"
    );
    assert_eq!(
        sandbox.notifications().len(),
        1,
        "a failed delivery is not retried"
    );
}

#[test]
fn a_paused_timer_keeps_its_remaining_time_across_processes() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("1h", "E2E laundry");
    let listed = sandbox.ok(&["list"]);
    assert!(listed.starts_with(&id[..8]), "{listed}");
    assert!(listed.contains("Timer\tRunning\tE2E laundry"), "{listed}");

    sandbox.ok(&["pause", &id]);
    let paused = sandbox.show(&id);
    assert_eq!(paused["status"], "paused");
    assert!(paused["deadline"].is_null());
    let frozen = remaining(&paused);
    assert!((3590..=3600).contains(&frozen), "{paused}");

    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        remaining(&sandbox.show(&id)),
        frozen,
        "paused time must not run"
    );

    sandbox.ok(&["resume", &id]);
    let resumed = sandbox.show(&id);
    assert_eq!(resumed["status"], "running");
    assert_eq!(remaining(&resumed), frozen);
    let deadline: DateTime<Utc> = resumed["deadline"].as_str().unwrap().parse().unwrap();
    let until = (deadline - Utc::now()).num_seconds();
    assert!(
        (frozen - 5..=frozen).contains(&until),
        "deadline {deadline}"
    );

    sandbox.ok(&["cancel", &id]);
    assert_eq!(sandbox.show(&id)["status"], "cancelled");
    assert_eq!(sandbox.items().len(), 1);
}

#[test]
fn a_timer_can_be_adjusted_and_restarted() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("10m", "Oven");
    sandbox.ok(&["adjust", &id, "+5m"]);
    let item = sandbox.show(&id);
    assert!((895..=900).contains(&remaining(&item)), "{item}");
    assert_eq!(item["duration_seconds"], 900);

    sandbox.ok(&["adjust", &id, "-2m"]);
    let item = sandbox.show(&id);
    assert!((775..=780).contains(&remaining(&item)), "{item}");
    assert_eq!(item["duration_seconds"], 780);
    assert!(sandbox
        .fails(&["adjust", &id, "5m"])
        .contains("must start with + or -"));

    // 2s, not 1s: the restarted timer must still be running when shown.
    let short = sandbox.add_timer("2s", "Eggs");
    sandbox.tick_until_status(&short, "completed", EXPIRY_LIMIT);
    assert_eq!(sandbox.notifications().len(), 1);

    sandbox.ok(&["restart", &short]);
    let restarted = sandbox.show(&short);
    assert_eq!(restarted["status"], "running");
    assert_eq!(restarted["remaining_seconds"], 2);
    assert!(restarted["completed_at"].is_null(), "{restarted}");
    assert!(restarted["notified_at"].is_null(), "{restarted}");

    sandbox.tick_until_status(&short, "completed", EXPIRY_LIMIT);
    assert_eq!(
        sandbox.notifications(),
        ["Timer complete\tEggs", "Timer complete\tEggs"],
        "a restarted timer notifies again"
    );
}

#[test]
fn subtracting_past_zero_completes_the_timer_and_notifies_once() {
    let sandbox = Sandbox::new();
    let running = sandbox.add_timer("10m", "Bread");
    let paused = sandbox.add_timer("10m", "Rice");
    sandbox.ok(&["pause", &paused]);

    sandbox.ok(&["adjust", &running, "-1h"]);
    sandbox.ok(&["adjust", &paused, "-10m"]);
    for id in [&running, &paused] {
        let item = sandbox.show(id);
        assert_eq!(item["status"], "completed", "{item}");
        assert!(item["notified_at"].is_string(), "{item}");
    }
    sandbox.ok(&["tick"]);
    assert_eq!(
        sandbox.notifications(),
        ["Timer complete\tBread", "Timer complete\tRice"]
    );
}

#[test]
fn adding_time_to_a_completed_timer_runs_it_again() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("1s", "Snooze");
    sandbox.tick_until_status(&id, "completed", EXPIRY_LIMIT);
    let before = sandbox.state_bytes();
    assert!(sandbox
        .fails(&["adjust", &id, "-5m"])
        .contains("a completed timer can only be extended"));
    assert_eq!(sandbox.state_bytes(), before);

    sandbox.ok(&["adjust", &id, "+5m"]);
    let item = sandbox.show(&id);
    assert_eq!(item["status"], "running", "{item}");
    assert_eq!(item["remaining_seconds"], 300);
    assert_eq!(item["duration_seconds"], 300);
    assert!(item["completed_at"].is_null() && item["notified_at"].is_null());
}

#[test]
fn an_empty_id_matches_nothing() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("1h", "Only");
    let before = sandbox.state_bytes();
    for args in [&["cancel", ""][..], &["pause", " "], &["show", ""]] {
        assert!(
            sandbox.fails(args).contains("must not be empty"),
            "{args:?}"
        );
    }
    assert_eq!(sandbox.state_bytes(), before);
    assert_eq!(sandbox.show(&id)["status"], "running");
}

#[test]
fn invalid_input_fails_without_changing_state() {
    let mut sandbox = Sandbox::new();
    sandbox.tz = "Europe/London".into();
    let timer = sandbox.add_timer("1h", "Kept");
    let alarm = sandbox
        .ok(&["alarm", "add", "tomorrow 08:00", "--label", "Wake"])
        .trim()
        .to_string();
    let before = sandbox.state_bytes();

    let cases: &[(&[&str], &str)] = &[
        (&["timer", "add", "0s"], "greater than zero"),
        (&["timer", "add", ""], "greater than zero"),
        (&["timer", "add", "5x"], "invalid duration unit 'x'"),
        (&["timer", "add", "m"], "expected a number before 'm'"),
        (
            &["timer", "add", "99999999999999999h"],
            "duration is too large",
        ),
        (&["timer", "add"], "Usage"),
        (&["alarm", "add", "25:00"], "invalid alarm time"),
        (
            &["alarm", "add", "tomorrow 8am"],
            "expected 'tomorrow HH:MM'",
        ),
        (
            &["alarm", "add", "2020-01-01 09:15"],
            "must be in the future",
        ),
        (
            &["alarm", "add", "2020-01-01T09:15:00Z"],
            "must be in the future",
        ),
        (&["alarm", "add", "2027-03-28 01:30"], "does not exist"),
        (&["alarm", "add", "2027-10-31 01:30"], "ambiguous"),
        (&["pause", &alarm], "only a running timer can be paused"),
        (&["resume", &timer], "only a paused timer can be resumed"),
        (&["restart", &alarm], "only timers can be restarted"),
        (
            &["adjust", &alarm, "+5m"],
            "only an active or completed timer",
        ),
        (&["adjust", &timer, "+0s"], "greater than zero"),
        (&["cancel", "zzzz"], "item 'zzzz' not found"),
        (&["show", "zzzz"], "item 'zzzz' not found"),
        (&["watch"], "watch currently requires --waybar"),
    ];
    for (args, expected) in cases {
        let stderr = sandbox.fails(args);
        assert!(
            stderr.contains(expected),
            "bide {args:?}: expected {expected:?} in {stderr:?}"
        );
        assert_eq!(sandbox.state_bytes(), before, "bide {args:?} changed state");
    }
}

#[test]
fn rejected_input_on_a_fresh_install_creates_no_state() {
    let sandbox = Sandbox::new();
    sandbox.fails(&["timer", "add", "soon"]);
    assert!(!sandbox.state_path().exists());
}

#[test]
fn an_ambiguous_id_prefix_is_refused_and_a_unique_one_works() {
    let sandbox = Sandbox::new();
    // 17 UUIDs guarantee two share a first hex digit.
    let ids: Vec<String> = (0..17)
        .map(|n| sandbox.add_timer("1h", &format!("T{n}")))
        .collect();
    let first = |id: &String| id[..1].to_string();
    let shared = ids
        .iter()
        .map(first)
        .find(|c| ids.iter().filter(|id| first(id) == *c).count() > 1)
        .unwrap();
    let before = sandbox.state_bytes();
    assert!(sandbox.fails(&["cancel", &shared]).contains("is ambiguous"));
    assert_eq!(sandbox.state_bytes(), before);

    let target = &ids[3];
    let prefix = &target[..8];
    assert_eq!(ids.iter().filter(|id| id.starts_with(prefix)).count(), 1);
    sandbox.ok(&["cancel", prefix]);
    for item in sandbox.items() {
        let expected = if item["id"] == target.as_str() {
            "cancelled"
        } else {
            "running"
        };
        assert_eq!(item["status"], expected, "{item}");
    }
}

#[test]
fn concurrent_commands_do_not_lose_updates() {
    let sandbox = Sandbox::new();
    let children: Vec<_> = (0..20)
        .map(|n| {
            let mut command = sandbox.command(&["timer", "add", "1h", "--label", &format!("P{n}")]);
            command.stderr(Stdio::inherit());
            command.spawn().expect("spawn bide")
        })
        .collect();
    let mut printed = HashSet::new();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        printed.insert(String::from_utf8(out.stdout).unwrap().trim().to_string());
    }
    let stored: HashSet<String> = sandbox
        .items()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(printed.len(), 20);
    assert_eq!(stored, printed, "every concurrent add must be persisted");
    let leftovers: Vec<_> = fs::read_dir(sandbox.state_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn a_corrupt_state_file_is_refused_and_left_untouched() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.state_dir()).unwrap();
    fs::write(sandbox.state_path(), "{garbage").unwrap();
    for args in [&["list"][..], &["timer", "add", "1m"], &["tick"]] {
        assert!(
            sandbox.fails(args).contains("invalid state file"),
            "{args:?}"
        );
        assert_eq!(
            fs::read_to_string(sandbox.state_path()).unwrap(),
            "{garbage"
        );
    }
}

#[test]
fn timers_from_a_previous_boot_use_their_wall_clock_deadline() {
    let sandbox = Sandbox::new();
    let overdue = sandbox.add_timer("1h", "Overdue");
    let pending = sandbox.add_timer("1h", "Pending");
    let mut state = sandbox.read_state();
    for item in state["items"].as_array_mut().unwrap() {
        let offset = if item["id"] == overdue.as_str() {
            -5
        } else {
            600
        };
        item["boot_id"] = "previous-boot".into();
        item["started_boottime_seconds"] = 999_999_999.into();
        item["deadline"] = (Utc::now() + ChronoDuration::seconds(offset))
            .to_rfc3339()
            .into();
    }
    sandbox.write_state(&state);

    sandbox.ok(&["tick"]);
    assert_eq!(sandbox.show(&overdue)["status"], "completed");
    assert_eq!(sandbox.notifications(), ["Timer complete\tOverdue"]);
    assert_eq!(sandbox.show(&pending)["status"], "running");

    let bar: Value = serde_json::from_str(&sandbox.ok(&["waybar"])).unwrap();
    let text = bar["text"].as_str().unwrap();
    assert!(
        text.ends_with("Pending · 10:00") || text.ends_with("Pending · 09:59"),
        "remaining time must come from the deadline, not the old boot clock: {text}"
    );
}

#[test]
fn a_rejected_command_keeps_the_expiry_it_processed() {
    // Each command first processes a timer that is due but still recorded as
    // running (notifying once), then rejects its own input. The expiry must be
    // saved anyway, or the next tick would send the notification again.
    type Case<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], &'a str);
    let cases: [Case; 3] = [
        (
            &["pause", "{id}"],
            &[],
            "only a running timer can be paused",
        ),
        (&["adjust", "{id}", "-30s"], &[], "only be extended"),
        (
            &["rofi", "5x"],
            &[("ROFI_RETV", "2"), ("ROFI_DATA", "adjust|{id}|-")],
            "invalid duration unit",
        ),
    ];
    let sandboxes: Vec<(Sandbox, String)> = cases
        .iter()
        .map(|_| {
            let sandbox = Sandbox::new();
            let id = sandbox.add_timer("1s", "Due");
            (sandbox, id)
        })
        .collect();
    std::thread::sleep(Duration::from_millis(2100));

    for ((args, env, expected), (sandbox, id)) in cases.iter().zip(&sandboxes) {
        assert_eq!(sandbox.read_state()["items"][0]["status"], "running");
        let args: Vec<String> = args.iter().map(|a| a.replace("{id}", id)).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.replace("{id}", id)))
            .collect();
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let out = sandbox.run_env(&args, &env);
        assert_eq!(out.code, 2, "{args:?} should be rejected: {}", out.stdout);
        assert!(out.stderr.contains(expected), "{args:?}: {}", out.stderr);

        assert_eq!(
            sandbox.read_state()["items"][0]["status"],
            "completed",
            "{args:?}"
        );
        sandbox.ok(&["tick"]);
        assert_eq!(sandbox.notifications(), ["Timer complete\tDue"], "{args:?}");
    }
}
