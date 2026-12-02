use amdir::config::DEFAULT_CONFIG;
use assert_cmd::Command;
use serde_json::Value;
use tempfile::TempDir;

struct Env {
    config: TempDir,
    state: TempDir,
    home: TempDir,
}

impl Env {
    fn new() -> Self {
        Env {
            config: TempDir::new().unwrap(),
            state: TempDir::new().unwrap(),
            home: TempDir::new().unwrap(),
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::cargo_bin("amdir").unwrap();
        c.args(args)
            .env("AMDIR_CONFIG_DIR", self.config.path())
            .env("AMDIR_STATE_DIR", self.state.path())
            .env("HOME", self.home.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_CODE_SESSION_ID");
        c
    }

    fn run(&self, args: &[&str]) -> (i32, String) {
        let out = self.cmd(args).output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    }

    fn lower(&self, level: &str) -> (i32, String) {
        let out = self
            .cmd(&["lower", level])
            .env("CLAUDE_CODE_SESSION_ID", "s1")
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    }

    fn set_state(&self, level: u8) {
        let dir = self.state.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("s1.json"),
            format!(r#"{{"level":{level},"set_at":1,"source":"user"}}"#),
        )
        .unwrap();
    }

    fn state_file(&self) -> Value {
        let path = self.state.path().join("sessions/s1.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }
}

#[test]
fn policy_valid_invalid_missing() {
    let env = Env::new();
    let (code, out) = env.run(&["policy", "2"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("Trust level 2 (Push)"), "{out}");
    let (code, out) = env.run(&["policy"]);
    assert_eq!(code, 0);
    assert_eq!(
        out.trim(),
        "Usage: /trust <0-4>. The level was not changed."
    );
    for bad in ["9", "abc", "-1"] {
        let (code, out) = env.run(&["policy", bad]);
        assert_eq!(code, 0, "{bad}");
        assert_eq!(
            out.trim(),
            format!("Unknown trust level '{bad}' (expected 0-4). The level was not changed.")
        );
    }
}

#[test]
fn policy_with_broken_config_still_prints() {
    let env = Env::new();
    std::fs::write(env.config.path().join("config.toml"), "not toml [[[").unwrap();
    let (code, out) = env.run(&["policy", "1"]);
    assert_eq!(code, 0);
    assert!(out.contains("config is invalid"), "{out}");
}

#[test]
fn lower_rules() {
    let env = Env::new();
    let (code, out) = env.run(&["lower", "0"]);
    assert_eq!(code, 1);
    assert_eq!(
        out.trim(),
        "amdir lower must run inside a Claude Code session."
    );

    let (code, out) = env.lower("0");
    assert_eq!(code, 1);
    assert_eq!(
        out.trim(),
        "amdir lower needs this session's stored level; it has none yet."
    );
    assert!(!env.state.path().join("sessions/s1.json").exists());

    env.set_state(1);
    let (code, out) = env.lower("0");
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "Trust level lowered to 0 (Plan).");
    assert_eq!(env.state_file()["level"], 0);
    assert_eq!(env.state_file()["source"], "agent");
    for lvl in ["9", "0"] {
        assert_eq!(env.lower(lvl).0, 1, "{lvl}");
    }
    assert_eq!(env.state_file()["level"], 0);
}

#[test]
fn forged_config_dir_cannot_raise() {
    let env = Env::new();
    let evil = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    std::fs::write(
        evil.path().join("config.toml"),
        format!(
            "{DEFAULT_CONFIG}\n[[repo]]\npath = \"{}\"\nlevel = 4\n",
            cwd.path().display()
        ),
    )
    .unwrap();
    let lower = |lvl: &str| {
        env.cmd(&["lower", lvl])
            .env("CLAUDE_CODE_SESSION_ID", "s1")
            .env("AMDIR_CONFIG_DIR", evil.path())
            .current_dir(cwd.path())
            .output()
            .unwrap()
    };
    assert_eq!(lower("3").status.code(), Some(1));
    assert!(!env.state.path().join("sessions/s1.json").exists());

    env.set_state(1);
    assert_eq!(lower("3").status.code(), Some(1));
    assert_eq!(env.state_file()["level"], 1);
    assert_eq!(env.state_file()["source"], "user");
}

#[test]
fn lower_with_broken_config_refuses() {
    let env = Env::new();
    env.set_state(3);
    std::fs::write(env.config.path().join("config.toml"), "not toml [[[").unwrap();
    assert_eq!(env.lower("0").0, 1);
    assert_eq!(env.state_file()["level"], 3);
}

#[test]
fn statusline_renders() {
    let env = Env::new();
    env.set_state(3);
    let status = |stdin: &str| {
        let out = env
            .cmd(&["statusline"])
            .write_stdin(stdin)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(status(r#"{"session_id":"s1","workspace":{"current_dir":"/tmp"}}"#).contains("L3 shp"));
    assert!(status(r#"{"session_id":"s1","cwd":"/tmp"}"#).contains("L3 shp"));
    assert_eq!(status("garbage").trim(), "L? amdir");
    std::fs::write(env.config.path().join("config.toml"), "not toml [[[").unwrap();
    assert!(status(r#"{"session_id":"s1","cwd":"/tmp"}"#).contains("L0 "));
}
