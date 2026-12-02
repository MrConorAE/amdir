//! Decides deny, ask or nothing for one PreToolUse call at a given trust level.

use crate::config::{Action, Config, Rule};
use crate::shell::{self, SimpleCommand};
use globset::{Glob, GlobSetBuilder};
use std::path::{Component, Path, PathBuf};

pub struct ToolCall<'a> {
    pub tool_name: &'a str,
    pub tool_input: &'a serde_json::Value,
    pub cwd: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    None,
    Ask(String),
    Deny(String),
}

const COMMAND_TOOLS: [&str; 2] = ["Bash", "Monitor"];
const FILE_TOOLS: [&str; 4] = ["Edit", "MultiEdit", "Write", "NotebookEdit"];

/// The nearest ancestor of `cwd` (inclusive) with a `.git` file or directory.
pub fn repo_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|a| a.join(".git").symlink_metadata().is_ok())
        .map(Path::to_path_buf)
}

/// The pattern's program equals the command's, and its other words occur in order among the command's non-flag arguments.
/// A one-word pattern also matches a stripped wrapper, so `sudo` matches `sudo git status`.
pub fn pattern_matches(pattern: &str, cmd: &SimpleCommand) -> bool {
    let mut want = pattern.split_whitespace().peekable();
    let Some(program) = want.next() else {
        return false;
    };
    if want.peek().is_none() && cmd.wrappers.iter().any(|w| w == program) {
        return true;
    }
    if cmd.program() != Some(program) {
        return false;
    }
    let mut args = cmd.words[1..].iter().filter(|w| !w.starts_with('-'));
    want.all(|w| args.any(|a| a == w))
}

/// Stricter than `pattern_matches`: the pattern's words must be the command's leading
/// positional words, so `kubectl exec pod -- cat logs` doesn't pass as `kubectl logs`.
/// A word after a flag without `=` counts as its value, as in `kubectl -n x get`.
fn pattern_leads(pattern: &str, cmd: &SimpleCommand) -> bool {
    let mut want = pattern.split_whitespace();
    if want.next().is_none_or(|p| cmd.program() != Some(p)) {
        return false;
    }
    let mut positional = Vec::new();
    let mut after_flag = false;
    for w in &cmd.words[1..] {
        if w.starts_with('-') {
            after_flag = !w.contains('=');
        } else if std::mem::take(&mut after_flag) {
            continue;
        } else {
            positional.push(w);
        }
    }
    let mut args = positional.into_iter();
    want.all(|w| args.next().is_some_and(|a| a == w))
}

/// Like `decide`, with a hint naming the lowest level whose rules would let the call through.
pub fn evaluate(
    cfg: &Config,
    level: u8,
    broken: Option<&str>,
    call: &ToolCall,
    protected: &[PathBuf],
) -> Decision {
    let decision = decide(cfg, level, broken, call, protected);
    if broken.is_some() {
        return decision;
    }
    let opens = (level + 1..=cfg.max_level())
        .find(|&l| decide(cfg, l, None, call, protected) == Decision::None);
    let hint = match opens {
        Some(l) => format!(
            " amdir's rules allow this from trust level {l} ({}).",
            cfg.level_name(l)
        ),
        // A deny that only softens to an ask higher up; other reasons already say "every level".
        None if matches!(decision, Decision::Deny(_))
            && matches!(
                decide(cfg, cfg.max_level(), None, call, protected),
                Decision::Ask(_)
            ) =>
        {
            " At higher trust levels it needs the user's approval.".to_string()
        }
        None => String::new(),
    };
    match decision {
        Decision::Ask(r) => Decision::Ask(r + &hint),
        Decision::Deny(r) => Decision::Deny(r + &hint),
        Decision::None => Decision::None,
    }
}

fn decide(
    cfg: &Config,
    level: u8,
    broken: Option<&str>,
    call: &ToolCall,
    protected: &[PathBuf],
) -> Decision {
    let suffix = broken
        .map(|e| format!(" (amdir's config is invalid: {e})"))
        .unwrap_or_default();
    let is_command = COMMAND_TOOLS.contains(&call.tool_name);
    let command = is_command.then(|| {
        call.tool_input
            .get("command")
            .and_then(|c| c.as_str())
            .unwrap_or("")
    });
    let parsed = command.map(shell::split);

    if self_protection(call, command, parsed.as_ref(), protected) {
        return Decision::Deny(format!(
            "amdir: this touches amdir's own config or state, which is the user's to manage.{suffix}"
        ));
    }

    let mut ask = None;
    let mut deny = None;
    for rule in &cfg.rules {
        if rule.below.is_some_and(|b| level >= b) || !rule_matches(rule, call, parsed.as_ref()) {
            continue;
        }
        let slot = match rule.action {
            Action::Ask => &mut ask,
            Action::Deny => &mut deny,
        };
        slot.get_or_insert_with(|| rule_reason(cfg, rule, level, &suffix));
    }
    if level == 0 && deny.is_none() && !level0_allows(cfg, call, parsed.as_ref()) {
        deny = Some(format!(
            "amdir: trust level 0 ({}) is read-only apart from its planning paths, and this isn't on its allowlist. Don't work around this; tell the user what you were about to do.{suffix}",
            cfg.level_name(0)
        ));
    }
    match (deny, ask) {
        (Some(d), _) => Decision::Deny(d),
        (None, Some(a)) => Decision::Ask(a),
        (None, None) => Decision::None,
    }
}

fn rule_reason(cfg: &Config, rule: &Rule, level: u8, suffix: &str) -> String {
    let (name, rule_name) = (cfg.level_name(level), &rule.name);
    if let Some(reason) = &rule.reason {
        return format!("amdir: {reason}{suffix}");
    }
    let base = match (rule.action, rule.below) {
        (Action::Deny, Some(_)) => format!(
            "amdir: \"{rule_name}\" isn't allowed at trust level {level} ({name}). Don't work around this; tell the user what you were about to do."
        ),
        (Action::Ask, Some(_)) => {
            format!("amdir: \"{rule_name}\" is above trust level {level} ({name}).")
        }
        (Action::Deny, None) => format!(
            "amdir: \"{rule_name}\" is never done on the user's behalf. Don't work around this; drafting it for the user is within bounds."
        ),
        (Action::Ask, None) => {
            format!("amdir: \"{rule_name}\" always needs the user's approval.")
        }
    };
    format!("{base}{suffix}")
}

fn file_path<'a>(call: &ToolCall<'a>) -> Option<&'a str> {
    ["file_path", "notebook_path"]
        .iter()
        .find_map(|k| call.tool_input.get(k).and_then(|v| v.as_str()))
}

fn rule_matches(rule: &Rule, call: &ToolCall, parsed: Option<&shell::Parsed>) -> bool {
    let glob_hit = |globs: &[String]| {
        globs
            .iter()
            .any(|t| Glob::new(t).is_ok_and(|g| g.compile_matcher().is_match(call.tool_name)))
    };
    if glob_hit(&rule.except_tools) {
        return false;
    }
    if glob_hit(&rule.tools) {
        return true;
    }
    if rule.bash.is_empty() {
        return false;
    }
    match parsed {
        None => false,
        Some(Err(_)) => false,
        Some(Ok(cmds)) => cmds.iter().any(|c| {
            rule.bash.iter().any(|p| pattern_matches(p, c))
                && !rule.except_bash.iter().any(|p| pattern_leads(p, c))
        }),
    }
}

/// Lexical normalisation: `.` dropped, `..` pops. The target may not exist yet.
fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn self_protection(
    call: &ToolCall,
    command: Option<&str>,
    parsed: Option<&shell::Parsed>,
    protected: &[PathBuf],
) -> bool {
    if let Some(p) = file_path(call) {
        let target = normalise(&call.cwd.join(p));
        let real = nearest_existing_canonical(&target);
        return protected.iter().any(|dir| {
            let dir = normalise(dir);
            target.starts_with(&dir)
                || dir
                    .canonicalize()
                    .is_ok_and(|d| real.as_ref().is_some_and(|r| r.starts_with(d)))
        });
    }
    let Some(command) = command else {
        return false;
    };
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
    let mentions = protected.iter().any(|dir| {
        command.contains(&*dir.to_string_lossy())
            || home
                .as_ref()
                .and_then(|h| dir.strip_prefix(h).ok())
                .is_some_and(|rel| command.contains(&format!("~/{}", rel.display())))
    });
    mentions
        || matches!(parsed, Some(Ok(cmds)) if cmds.iter().any(|c| {
            c.program() == Some("amdir")
                && !matches!(c.words.get(1).map(String::as_str), Some("policy" | "lower"))
        }))
}

fn nearest_existing_canonical(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|a| a.symlink_metadata().is_ok())
        .and_then(|a| a.canonicalize().ok())
}

fn level0_allows(cfg: &Config, call: &ToolCall, parsed: Option<&shell::Parsed>) -> bool {
    if let Some(parsed) = parsed {
        return match parsed {
            Err(_) => false,
            Ok(cmds) => cmds.iter().all(|c| level0_command_ok(cfg, c)),
        };
    }
    if FILE_TOOLS.contains(&call.tool_name) {
        return level0_path_writable(cfg, call);
    }
    cfg.level0.tools.iter().any(|t| t == call.tool_name)
}

fn level0_command_ok(cfg: &Config, cmd: &SimpleCommand) -> bool {
    let Some(program) = cmd.program() else {
        return false;
    };
    if cmd.writes_output
        || !cfg
            .level0
            .bash
            .iter()
            .any(|e| entry_matches(e, cmd, program))
    {
        return false;
    }
    let Some(flags) = cfg.level0.forbidden_flags.get(program) else {
        return true;
    };
    // The word is the flag, or the flag with `=value`.
    !cmd.words.iter().any(|w| {
        flags.iter().any(|f| {
            w == f
                || w.strip_prefix(f.as_str())
                    .is_some_and(|r| r.starts_with('='))
        })
    })
}

/// The entry's program, then its subcommand (if any) as the first non-flag word.
fn entry_matches(entry: &str, cmd: &SimpleCommand, program: &str) -> bool {
    let mut parts = entry.split_whitespace();
    if parts.next() != Some(program) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(sub) => cmd.words[1..]
            .iter()
            .find(|w| !w.starts_with('-'))
            .is_some_and(|w| w == sub),
    }
}

fn level0_path_writable(cfg: &Config, call: &ToolCall) -> bool {
    let (Some(p), Some(root)) = (file_path(call), repo_root(call.cwd)) else {
        return false;
    };
    let target = normalise(&call.cwd.join(p));
    let Ok(rel) = target.strip_prefix(normalise(&root)) else {
        return false;
    };
    let mut globs = GlobSetBuilder::new();
    for w in &cfg.level0.writable {
        if let Ok(g) = Glob::new(w) {
            globs.add(g);
        }
    }
    globs.build().is_ok_and(|g| g.is_match(rel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DEFAULT_CONFIG, parse};
    use serde_json::json;

    fn cfg() -> Config {
        parse(DEFAULT_CONFIG).unwrap()
    }

    fn protected() -> Vec<PathBuf> {
        vec![PathBuf::from("/cfg"), PathBuf::from("/state")]
    }

    fn eval_in(tool: &str, input: serde_json::Value, level: u8, cwd: &Path) -> Decision {
        let call = ToolCall {
            tool_name: tool,
            tool_input: &input,
            cwd,
        };
        evaluate(&cfg(), level, None, &call, &protected())
    }

    fn eval(tool: &str, input: serde_json::Value, level: u8) -> Decision {
        eval_in(tool, input, level, Path::new("/nonexistent/cwd"))
    }

    fn bash(cmd: &str, level: u8) -> Decision {
        eval("Bash", json!({ "command": cmd }), level)
    }

    fn is_ask(d: &Decision) -> bool {
        matches!(d, Decision::Ask(_))
    }

    fn is_deny(d: &Decision) -> bool {
        matches!(d, Decision::Deny(_))
    }

    #[test]
    fn over_matches_by_design() {
        assert!(is_ask(&bash("git log --grep push", 1)));
    }

    #[test]
    fn infra_always_asks() {
        for cmd in [
            "kubectl apply -f x",
            "terraform apply",
            "kubectl exec p -- cat logs",
        ] {
            assert!(is_ask(&bash(cmd, 4)), "{cmd}");
        }
    }

    #[test]
    fn kubectl_reads_from_level_2() {
        for cmd in [
            "kubectl get pods",
            "kubectl logs p -f",
            "kubectl get -n x pods",
        ] {
            assert!(is_ask(&bash(cmd, 1)), "{cmd}");
            assert_eq!(bash(cmd, 2), Decision::None, "{cmd}");
        }
        assert_eq!(bash("kubectl --context c -n x get pods", 2), Decision::None);
        // A boolean flag ahead of the subcommand swallows it; over-matching is fine.
        assert!(is_ask(&bash(
            "kubectl --insecure-skip-tls-verify get pods",
            3
        )));
        for cmd in ["kubectl get secret x -o yaml", "kubectl get secrets"] {
            assert!(is_ask(&bash(cmd, 3)), "{cmd}");
            assert_eq!(bash(cmd, 4), Decision::None, "{cmd}");
        }
    }

    #[test]
    fn comms_rule_spares_drafts() {
        for t in [
            "mcp__x__gmail_send_email",
            "mcp__x__notion-create-comment",
            "mcp__x__save_comment",
            "mcp__x__create_issue",
            "mcp__x__save-issue",
            "mcp__x__slack_schedule_message",
            "mcp__x__slack_send_message",
        ] {
            assert!(is_deny(&eval(t, json!({}), 4)), "{t}");
        }
        for t in [
            "mcp__x__slack_send_message_draft",
            "mcp__x__gmail_create_draft",
        ] {
            assert_eq!(eval(t, json!({}), 4), Decision::None, "{t}");
        }
    }

    #[test]
    fn reasons_are_exact() {
        assert_eq!(
            bash("git push", 1),
            Decision::Ask(r#"amdir: "git push" is above trust level 1 (Build). amdir's rules allow this from trust level 2 (Push)."#.into())
        );
        assert_eq!(
            bash("kubectl get pods", 1),
            Decision::Ask(r#"amdir: "cluster access" is above trust level 1 (Build). amdir's rules allow this from trust level 2 (Push)."#.into())
        );
        let l0 = "amdir: trust level 0 (Plan) is read-only apart from its planning paths, and this isn't on its allowlist. Don't work around this; tell the user what you were about to do.";
        assert_eq!(
            bash("curl https://example.com", 0),
            Decision::Deny(format!(
                "{l0} amdir's rules allow this from trust level 1 (Build)."
            ))
        );
        assert_eq!(
            bash("kubectl apply -f x", 0),
            Decision::Deny(format!(
                "{l0} At higher trust levels it needs the user's approval."
            ))
        );
        assert_eq!(
            bash("sudo true", 4),
            Decision::Deny(
                "amdir: sudo and doas run commands as another user, which is never done for the user. Tell them what you were about to run so they can run it themselves.".into()
            )
        );
        assert_eq!(
            bash("kubectl delete pod x", 4),
            Decision::Ask(r#"amdir: "cluster changes" always needs the user's approval."#.into())
        );
        assert_eq!(
            bash("gh pr comment 3 -b hi", 4),
            Decision::Deny(
                r#"amdir: "messages and tickets" is never done on the user's behalf. Don't work around this; drafting it for the user is within bounds."#.into()
            )
        );
    }

    #[test]
    fn level0_read_only() {
        for ok in [
            "grep -rn foo src | head",
            "git log --oneline -5",
            "amdir policy 1",
            "sed -n '1,20p' f",
            "find . -name '*.rs'",
            "cat <<EOF\nhello\nEOF",
            "[ -f x ] && echo y",
            "git --no-pager log",
            "find . -name x | xargs grep foo",
        ] {
            assert_eq!(bash(ok, 0), Decision::None, "{ok}");
        }
        for bad in [
            "sed -i s/a/b/ f",
            "sed --in-place=.bak s/a/b/ f",
            "find . -delete",
            "find . -exec rm {} +",
            "sort -o out f",
            "echo x > f",
            "git branch new",
            "git -C x log",
            "python3 -c 1",
            "echo 'unterminated",
            "> f",
        ] {
            assert!(is_deny(&bash(bad, 0)), "{bad}");
        }
    }

    #[test]
    fn level0_tools() {
        assert_eq!(eval("Read", json!({}), 0), Decision::None);
        assert!(is_deny(&eval("Write", json!({ "file_path": "/x" }), 0)));
        assert!(is_deny(&eval("WebFetch", json!({}), 0)));
    }

    #[test]
    fn level0_writable() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path().join("R");
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("sub")).unwrap();
        std::fs::create_dir_all(r.join("docs")).unwrap();
        let cwd = r.join("sub");
        let write = |p: &Path| {
            eval_in(
                "Write",
                json!({ "file_path": p.to_str().unwrap() }),
                0,
                &cwd,
            )
        };

        assert_eq!(write(&r.join("docs/plans/x.md")), Decision::None);
        assert_eq!(
            eval_in("Edit", json!({ "file_path": "../docs/a.md" }), 0, &cwd),
            Decision::None
        );
        assert!(is_deny(&write(&r.join("src/x.rs"))));
        assert!(is_deny(&write(&r.join("docs/../src/x.rs"))));

        let bare = tempfile::tempdir().unwrap();
        let p = bare.path().join("docs/a.md");
        assert!(is_deny(&eval_in(
            "Write",
            json!({ "file_path": p.to_str().unwrap() }),
            0,
            bare.path()
        )));
    }

    #[test]
    fn repo_root_accepts_git_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".git"), "gitdir: x").unwrap();
        std::fs::create_dir_all(tmp.path().join("a/b")).unwrap();
        assert_eq!(
            repo_root(&tmp.path().join("a/b")),
            Some(tmp.path().to_path_buf())
        );
    }

    #[test]
    fn monitor_is_a_command_tool() {
        assert!(is_ask(&eval(
            "Monitor",
            json!({ "command": "git push" }),
            1
        )));
    }

    #[test]
    fn opaque_commands_are_left_to_the_classifier() {
        for level in [1, 4] {
            for cmd in [
                "git push 'oops",
                "echo x | bash",
                "$CMD push",
                "\"$(ls x)\" --flag",
            ] {
                assert_eq!(bash(cmd, level), Decision::None, "{cmd}");
            }
        }
        assert!(is_deny(&bash("gh pr comment 1 -b x; $CMD", 4)));
        assert!(is_deny(&bash("git push 'oops", 0)));
        assert!(is_deny(&bash("$CMD --version", 0)));
    }

    #[test]
    fn self_protection() {
        assert!(is_deny(&eval(
            "Write",
            json!({ "file_path": "/cfg/config.toml" }),
            4
        )));
        assert!(is_deny(&bash("echo 4 > /state/sessions/x.json", 4)));
        assert!(is_deny(&bash("./target/debug/amdir hook < fake.json", 4)));
        assert_eq!(bash("amdir lower 0", 4), Decision::None);
        assert!(is_deny(&eval(
            "SomethingNew",
            json!({ "notebook_path": "/state/x" }),
            4
        )));
    }

    #[test]
    fn sudo_always_denied() {
        assert!(is_deny(&bash("sudo cat f", 4)));
        assert!(is_deny(&bash("sudo -u x git status", 2)));
        assert!(is_deny(&bash("doas ls", 4)));
        assert_eq!(bash("echo sudo", 4), Decision::None);
    }
}
