//! Shared harness for tests that run the built `bide` binary as separate processes.
//!
//! Each `Sandbox` owns throwaway XDG state and config directories, so tests never
//! touch the developer's real timers. The notification and sound commands are the
//! only things replaced: `config.json` points them at shell snippets that append
//! to log files, which is bide's outbound boundary to `notify-send` and audio.
#![allow(dead_code)]

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub const BIN: &str = env!("CARGO_BIN_EXE_bide");
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub struct Sandbox {
    dir: TempDir,
    pub tz: String,
}

impl Sandbox {
    /// A sandbox whose notification and sound commands succeed and log each call.
    pub fn new() -> Self {
        Self::with_notifier("exit 0")
    }

    /// A sandbox whose notification command logs the attempt, then fails.
    pub fn with_failing_notifier() -> Self {
        Self::with_notifier("exit 1")
    }

    fn with_notifier(notify_result: &str) -> Self {
        let dir = tempfile::tempdir().expect("create sandbox directory");
        let root = dir.path().display().to_string();
        assert!(!root.contains('\''), "sandbox path must not contain quotes");
        let config = serde_json::json!({
            "notify_command": format!(
                "printf '%s\\t%s\\n' \"$1\" \"$2\" >> '{root}/notify.log'; {notify_result}"
            ),
            "sound_command": format!("echo played >> '{root}/sound.log'"),
        });
        let config_dir = dir.path().join("config/bide");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("config.json"), config.to_string()).unwrap();
        Self {
            dir,
            tz: "UTC".into(),
        }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root().join("state/bide")
    }

    pub fn state_path(&self) -> PathBuf {
        self.state_dir().join("state.json")
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        command
            .args(args)
            .env("XDG_STATE_HOME", self.root().join("state"))
            .env("XDG_CONFIG_HOME", self.root().join("config"))
            .env("HOME", self.root())
            .env("TZ", &self.tz)
            .env_remove("ROFI_RETV")
            .env_remove("ROFI_INFO")
            .env_remove("ROFI_DATA")
            .env_remove("BIDE_ROFI_DISPLAYED")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Runs bide with extra environment variables, killing it if it hangs.
    pub fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = self.command(args);
        command.envs(env.iter().copied());
        finish(command.spawn().expect("spawn bide"), args)
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    /// Runs bide and asserts it succeeded, returning stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(out.code, 0, "bide {args:?} failed: {}", out.stderr);
        out.stdout
    }

    /// Runs bide and asserts it failed with exit code 2, returning stderr.
    pub fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(
            out.code, 2,
            "bide {args:?} should fail with 2; stdout: {} stderr: {}",
            out.stdout, out.stderr
        );
        out.stderr
    }

    pub fn add_timer(&self, duration: &str, label: &str) -> String {
        let id = self
            .ok(&["timer", "add", duration, "--label", label])
            .trim()
            .to_string();
        uuid::Uuid::parse_str(&id).expect("timer add prints a UUID");
        id
    }

    pub fn show(&self, id: &str) -> Value {
        serde_json::from_str(&self.ok(&["show", id, "--json"])).expect("show --json is JSON")
    }

    pub fn items(&self) -> Vec<Value> {
        let list: Value =
            serde_json::from_str(&self.ok(&["list", "--json"])).expect("list --json is JSON");
        assert_eq!(list["schema_version"], 1);
        list["items"].as_array().expect("items array").clone()
    }

    pub fn state_bytes(&self) -> Vec<u8> {
        fs::read(self.state_path()).expect("read state file")
    }

    pub fn write_state(&self, state: &Value) {
        fs::write(self.state_path(), serde_json::to_vec_pretty(state).unwrap()).unwrap()
    }

    pub fn read_state(&self) -> Value {
        serde_json::from_slice(&self.state_bytes()).expect("state file is JSON")
    }

    pub fn notifications(&self) -> Vec<String> {
        log_lines(&self.root().join("notify.log"))
    }

    pub fn sounds(&self) -> Vec<String> {
        log_lines(&self.root().join("sound.log"))
    }

    /// Runs `bide tick` until the item reaches `status`, failing after `limit`.
    pub fn tick_until_status(&self, id: &str, status: &str, limit: Duration) -> Value {
        let start = Instant::now();
        loop {
            let out = self.run(&["tick"]);
            assert_eq!(out.code, 0, "tick failed: {}", out.stderr);
            let item = self.show(id);
            if item["status"] == status {
                return item;
            }
            assert!(
                start.elapsed() < limit,
                "item {id} never became {status}; last state: {item}"
            );
            thread::sleep(Duration::from_millis(200));
        }
    }

    /// Starts a long-running bide process that is killed when the guard drops.
    pub fn spawn(&self, args: &[&str]) -> ChildGuard {
        ChildGuard(self.command(args).spawn().expect("spawn bide"))
    }
}

pub struct ChildGuard(pub Child);

impl ChildGuard {
    /// Reads up to `count` stdout lines, failing if they don't arrive within `limit`.
    pub fn read_lines(&mut self, count: usize, limit: Duration) -> Vec<String> {
        let stdout = self.0.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + limit;
        let mut lines = vec![];
        while lines.len() < count {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) => lines.push(line),
                Err(_) => panic!("expected {count} lines within {limit:?}, got {lines:?}"),
            }
        }
        lines
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn finish(mut child: Child, args: &[&str]) -> Output {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out_reader = thread::spawn(move || {
        let mut s = String::new();
        stdout.read_to_string(&mut s).unwrap();
        s
    });
    let err_reader = thread::spawn(move || {
        let mut s = String::new();
        stderr.read_to_string(&mut s).unwrap();
        s
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > COMMAND_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("bide {args:?} did not finish within {COMMAND_TIMEOUT:?}");
        }
        thread::sleep(Duration::from_millis(10));
    };
    Output {
        code: status.code().expect("bide exited without a status code"),
        stdout: out_reader.join().unwrap(),
        stderr: err_reader.join().unwrap(),
    }
}

fn log_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}
