//! Dispatches one Claude Code hook event to a reply.

use crate::config::Loaded;
use crate::paths;
use crate::policy;
use crate::rules::{self, Decision, ToolCall};
use crate::state::{self, SessionState, Source};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Deserialize)]
pub struct HookInput {
    pub session_id: String,
    pub cwd: PathBuf,
    pub hook_event_name: String,
    pub source: Option<String>,
    pub prompt: Option<String>,
    pub tool_name: Option<String>,
    pub tool_input: Option<Value>,
}

static TRUST_PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/(amdir:)?trust\s+([0-9])\s*$").expect("trust prompt regex is valid")
});

/// Only a prompt that is exactly the command counts; embedded or quoted text never matches.
pub fn parse_trust_prompt(prompt: &str) -> Option<u8> {
    let caps = TRUST_PROMPT.captures(prompt)?;
    caps[2].parse().ok()
}

pub fn effective_level(loaded: &Loaded, sessions: &Path, session_id: &str, cwd: &Path) -> u8 {
    if loaded.error.is_some() {
        return 0;
    }
    let stored = state::read(sessions, session_id)
        .map_or_else(|| loaded.config.repo_default(cwd), |s| s.level);
    stored.min(loaded.config.max_level())
}

/// A PreToolUse without a tool name cannot be evaluated, so it must block rather than pass.
pub fn validate(input: &HookInput) -> Result<(), String> {
    if input.hook_event_name == "PreToolUse" && input.tool_name.is_none() {
        return Err("PreToolUse event is missing tool_name".into());
    }
    Ok(())
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn reply(event: &str, mut fields: Value) -> Value {
    fields["hookEventName"] = json!(event);
    json!({ "hookSpecificOutput": fields })
}

fn context(event: &str, text: String) -> Value {
    reply(event, json!({ "additionalContext": text }))
}

pub fn handle(input: &HookInput, loaded: &Loaded, sessions: &Path) -> Option<Value> {
    let event = input.hook_event_name.as_str();
    let id = input.session_id.as_str();
    let cfg = &loaded.config;
    let level = || effective_level(loaded, sessions, id, &input.cwd);
    match event {
        "SessionStart" => {
            let _ = state::gc(sessions, Duration::from_secs(30 * 24 * 3600));
            let keep = matches!(input.source.as_deref(), Some("resume" | "compact"));
            if !(keep && state::read(sessions, id).is_some()) {
                let start = match loaded.error {
                    Some(_) => 0,
                    None => cfg.repo_default(&input.cwd),
                };
                let fresh = SessionState {
                    level: start,
                    set_at: now_secs(),
                    source: Source::Default,
                };
                let _ = state::write(sessions, id, &fresh);
            }
            let text = policy::full(cfg, level(), loaded.error.as_deref());
            Some(context(event, text))
        }
        "UserPromptSubmit" => {
            let trust = input
                .prompt
                .as_deref()
                .and_then(parse_trust_prompt)
                .filter(|&n| n <= cfg.max_level());
            if let Some(n) = trust {
                let set = SessionState {
                    level: n,
                    set_at: now_secs(),
                    source: Source::User,
                };
                return state::write(sessions, id, &set).err().map(|e| {
                    json!({
                        "decision": "block",
                        "reason": format!("amdir couldn't save trust level {n}: {e}"),
                    })
                });
            }
            let _ = state::touch(sessions, id);
            Some(context(event, policy::reminder(cfg, level())))
        }
        "SubagentStart" => {
            let mut text = policy::full(cfg, level(), loaded.error.as_deref());
            text.push_str(policy::SUBAGENT_LINE);
            text.push('\n');
            Some(context(event, text))
        }
        "PreToolUse" => {
            let tool_input = input.tool_input.clone().unwrap_or(Value::Null);
            let call = ToolCall {
                tool_name: input.tool_name.as_deref().unwrap_or(""),
                tool_input: &tool_input,
                cwd: &input.cwd,
            };
            let protected = [paths::config_dir(), paths::state_dir()];
            let (decision, reason) =
                match rules::evaluate(cfg, level(), loaded.error.as_deref(), &call, &protected) {
                    Decision::None => return None,
                    Decision::Ask(r) => ("ask", r),
                    Decision::Deny(r) => ("deny", r),
                };
            Some(reply(
                event,
                json!({ "permissionDecision": decision, "permissionDecisionReason": reason }),
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DEFAULT_CONFIG, parse};

    #[test]
    fn stored_level_is_clamped_to_max() {
        let mut config = parse(DEFAULT_CONFIG).unwrap();
        config.levels.truncate(3);
        let loaded = Loaded {
            config,
            error: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let s = SessionState {
            level: 4,
            set_at: 0,
            source: Source::User,
        };
        state::write(dir.path(), "s1", &s).unwrap();
        assert_eq!(
            effective_level(&loaded, dir.path(), "s1", Path::new("/x")),
            2
        );
    }
}
