//! The Waybar and Rofi adapters, driven through their real stdout and
//! environment-variable protocols. The waybar and rofi programs themselves are
//! not run; these tests cover what bide sends them.

mod support;

use serde_json::Value;
use std::time::Duration;
use support::Sandbox;

fn waybar(sandbox: &Sandbox) -> Value {
    let out = sandbox.ok(&["waybar"]);
    assert_eq!(
        out.lines().count(),
        1,
        "waybar prints one JSON object: {out}"
    );
    serde_json::from_str(&out).expect("waybar output is JSON")
}

#[test]
fn waybar_shows_idle_running_and_paused_countdowns() {
    let sandbox = Sandbox::new();
    let idle = waybar(&sandbox);
    assert_eq!(idle["text"], "");
    assert_eq!(idle["class"], serde_json::json!(["timer", "idle"]));

    sandbox.ok(&["alarm", "add", "23:59", "--label", "Wake"]);
    let alarm_only = waybar(&sandbox);
    assert_eq!(alarm_only["text"], "", "alarms are not countdowns");
    assert_eq!(alarm_only["tooltip"], "Alarm · Wake");
    assert!(sandbox
        .fails(&["waybar", "toggle"])
        .contains("no active countdown timer"));

    let later = sandbox.add_timer("1h", "Later");
    let tea = sandbox.add_timer("10m", "Tea");
    let running = waybar(&sandbox);
    let text = running["text"].as_str().unwrap();
    assert!(
        text.ends_with("Tea · 10:00") || text.ends_with("Tea · 09:59"),
        "the soonest timer is shown: {text}"
    );
    assert_eq!(running["class"], serde_json::json!(["timer", "running"]));
    assert_eq!(running["alt"], tea.as_str());
    let pct = running["percentage"].as_i64().unwrap();
    assert!((99..=100).contains(&pct), "{running}");
    let tooltip = running["tooltip"].as_str().unwrap();
    assert!(tooltip.contains("Tea · "), "{tooltip}");
    assert!(tooltip.contains("Later · "), "{tooltip}");
    assert!(tooltip.contains("Alarm · Wake · "), "{tooltip}");

    sandbox.ok(&["waybar", "toggle"]);
    assert_eq!(sandbox.show(&tea)["status"], "paused");
    let paused = waybar(&sandbox);
    assert_eq!(
        paused["class"],
        serde_json::json!(["timer", "running"]),
        "a running timer is preferred over a paused one"
    );
    assert!(
        paused["text"].as_str().unwrap().contains("Later"),
        "{paused}"
    );

    sandbox.ok(&["pause", &later]);
    let all_paused = waybar(&sandbox);
    assert_eq!(all_paused["class"], serde_json::json!(["timer", "paused"]));
    assert_eq!(all_paused["alt"], tea.as_str());

    sandbox.ok(&["waybar", "toggle"]);
    assert_eq!(sandbox.show(&tea)["status"], "running");
}

#[test]
fn waybar_watch_streams_one_object_per_second() {
    let sandbox = Sandbox::new();
    sandbox.add_timer("5m", "Stream");
    let mut watch = sandbox.spawn(&["watch", "--waybar"]);
    let lines = watch.read_lines(2, Duration::from_secs(5));
    for line in lines {
        let bar: Value = serde_json::from_str(&line).expect("each line is JSON");
        assert!(bar["text"].as_str().unwrap().contains("Stream"), "{bar}");
    }
}

fn rofi(sandbox: &Sandbox, input: Option<&str>, env: &[(&str, &str)]) -> String {
    let mut args = vec!["rofi"];
    args.extend(input);
    let out = sandbox.run_env(&args, env);
    assert_eq!(out.code, 0, "rofi {input:?} {env:?} failed: {}", out.stderr);
    out.stdout
}

fn rofi_fails(sandbox: &Sandbox, input: &str, env: &[(&str, &str)]) -> String {
    let out = sandbox.run_env(&["rofi", input], env);
    assert_eq!(
        out.code, 2,
        "rofi {input:?} {env:?} should fail: {}",
        out.stdout
    );
    out.stderr
}

#[test]
fn rofi_creates_a_timer_through_the_menu() {
    let sandbox = Sandbox::new();
    let menu = rofi(&sandbox, None, &[]);
    assert!(menu.contains("\0prompt\x1fTimers & Alarms\n"), "{menu:?}");
    assert!(menu.contains("\x1finfo\x1fnew_timer\n"), "{menu:?}");
    assert!(menu.contains("\x1finfo\x1fnew_alarm\n"), "{menu:?}");
    assert!(menu.contains("No active timers or alarms\0nonselectable\x1ftrue"));

    let ask = rofi(
        &sandbox,
        Some("New timer"),
        &[("ROFI_RETV", "1"), ("ROFI_INFO", "new_timer")],
    );
    assert!(ask.contains("\0prompt\x1fNew timer\n"), "{ask:?}");
    assert!(ask.contains("\0no-custom\x1ffalse\n"), "{ask:?}");
    // rofi closes a script menu that has no rows, so a prompt shows a hint row
    // and selects nothing, letting Enter submit what was typed.
    assert!(
        ask.contains("\0new-selection\x1f-1\n"),
        "Enter submits typed text: {ask:?}"
    );
    assert!(
        ask.contains("Type your response above, then press Enter\0nonselectable\x1ftrue\n"),
        "a prompt keeps one row so rofi stays open: {ask:?}"
    );
    assert!(ask.contains("\0data\x1ftimer_duration\n"), "{ask:?}");

    let stderr = rofi_fails(
        &sandbox,
        "5x",
        &[("ROFI_RETV", "2"), ("ROFI_DATA", "timer_duration")],
    );
    assert!(stderr.contains("invalid duration unit"), "{stderr}");

    let label = rofi(
        &sandbox,
        Some("10m"),
        &[("ROFI_RETV", "2"), ("ROFI_DATA", "timer_duration")],
    );
    assert!(label.contains("\0data\x1ftimer_label|10m\n"), "{label:?}");
    assert!(
        sandbox.items().is_empty(),
        "nothing is created before the label step"
    );

    let created = rofi(
        &sandbox,
        Some("<b>&"),
        &[("ROFI_RETV", "2"), ("ROFI_DATA", "timer_label|10m")],
    );
    let items = sandbox.items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["label"], "<b>&");
    assert_eq!(items[0]["duration_seconds"], 600);
    let id = items[0]["id"].as_str().unwrap();
    assert!(
        created.contains("&lt;b&gt;&amp;</span>"),
        "label markup is escaped: {created:?}"
    );
    assert!(
        created.contains(&format!("\x1finfo\x1fitem|{id}\n")),
        "{created:?}"
    );
    assert!(!created.contains("No active timers"));
}

#[test]
fn rofi_manages_an_existing_timer() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("10m", "Pasta");
    let item_info = format!("item|{id}");
    let actions = rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", &item_info)],
    );
    assert!(
        actions.contains("\0prompt\x1fTimer actions\n"),
        "{actions:?}"
    );
    for action in ["toggle", "add", "subtract", "restart", "cancel"] {
        assert!(
            actions.contains(&format!("\x1finfo\x1faction|{id}|{action}\n")),
            "{action}"
        );
    }

    let toggle = format!("action|{id}|toggle");
    rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", &toggle)],
    );
    assert_eq!(sandbox.show(&id)["status"], "paused");
    rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", &toggle)],
    );
    assert_eq!(sandbox.show(&id)["status"], "running");

    let add = format!("action|{id}|add");
    let ask = rofi(&sandbox, None, &[("ROFI_RETV", "1"), ("ROFI_INFO", &add)]);
    let data = format!("adjust|{id}|+");
    assert!(ask.contains(&format!("\0data\x1f{data}\n")), "{ask:?}");
    rofi(
        &sandbox,
        Some("5m"),
        &[("ROFI_RETV", "2"), ("ROFI_DATA", &data)],
    );
    let item = sandbox.show(&id);
    assert_eq!(item["duration_seconds"], 900);
    assert!(
        (895..=900).contains(&item["remaining_seconds"].as_i64().unwrap()),
        "{item}"
    );

    let shortcut = rofi(&sandbox, None, &[("BIDE_ROFI_DISPLAYED", "1")]);
    assert!(
        shortcut.contains(&format!("\x1finfo\x1faction|{id}|toggle\n")),
        "an open menu jumps to the active timer's actions: {shortcut:?}"
    );

    let cancel = format!("action|{id}|cancel");
    let menu = rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", &cancel)],
    );
    assert_eq!(sandbox.show(&id)["status"], "cancelled");
    assert!(menu.contains("No active timers or alarms"), "{menu:?}");
}

#[test]
fn rofi_creates_and_cancels_an_alarm() {
    let sandbox = Sandbox::new();
    let ask = rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", "new_alarm")],
    );
    assert!(ask.contains("\0data\x1falarm_time\n"), "{ask:?}");
    let stderr = rofi_fails(
        &sandbox,
        "25:00",
        &[("ROFI_RETV", "2"), ("ROFI_DATA", "alarm_time")],
    );
    assert!(stderr.contains("invalid alarm time"), "{stderr}");

    let label = rofi(
        &sandbox,
        Some("tomorrow 08:00"),
        &[("ROFI_RETV", "2"), ("ROFI_DATA", "alarm_time")],
    );
    assert!(
        label.contains("\0data\x1falarm_label|tomorrow 08:00\n"),
        "{label:?}"
    );
    rofi(
        &sandbox,
        Some("Wake"),
        &[
            ("ROFI_RETV", "2"),
            ("ROFI_DATA", "alarm_label|tomorrow 08:00"),
        ],
    );
    let items = sandbox.items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["kind"], "alarm");
    assert_eq!(items[0]["label"], "Wake");
    let id = items[0]["id"].as_str().unwrap();

    let info = format!("item|{id}");
    let actions = rofi(&sandbox, None, &[("ROFI_RETV", "1"), ("ROFI_INFO", &info)]);
    assert!(
        actions.contains("\0prompt\x1fAlarm actions\n"),
        "{actions:?}"
    );
    assert!(actions.contains("Scheduled for "), "{actions:?}");
    assert!(
        !actions.contains("|toggle"),
        "alarms cannot be paused: {actions:?}"
    );

    let cancel = format!("action|{id}|cancel");
    rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", &cancel)],
    );
    assert_eq!(sandbox.show(id)["status"], "cancelled");
}

#[test]
fn rofi_restarts_a_completed_timer_as_new() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("2s", "Again");
    sandbox.tick_until_status(&id, "completed", Duration::from_secs(8));
    let restart = format!("action|{id}|restart");
    rofi(
        &sandbox,
        None,
        &[("ROFI_RETV", "1"), ("ROFI_INFO", &restart)],
    );
    let item = sandbox.show(&id);
    assert_eq!(item["status"], "running", "{item}");
    assert!(item["completed_at"].is_null(), "{item}");
    assert!(item["notified_at"].is_null(), "{item}");
}

#[test]
fn rofi_subtracting_past_zero_notifies() {
    let sandbox = Sandbox::new();
    let id = sandbox.add_timer("10m", "Soup");
    let data = format!("adjust|{id}|-");
    rofi(
        &sandbox,
        Some("1h"),
        &[("ROFI_RETV", "2"), ("ROFI_DATA", &data)],
    );
    assert_eq!(sandbox.show(&id)["status"], "completed");
    assert_eq!(sandbox.notifications(), ["Timer complete\tSoup"]);
}
