use crate::config::Config;

pub fn full(cfg: &Config, level: u8, broken: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(e) = broken {
        out.push_str(&format!(
            "amdir's config is invalid ({e}), so this session is held at level 0 until it is fixed.\n\n"
        ));
    }
    let policy = cfg
        .levels
        .get(level as usize)
        .map_or("", |l| l.policy.as_str());
    let always: String = cfg.always.iter().map(|a| format!("- {a}\n")).collect();
    let ladder: String = cfg
        .levels
        .iter()
        .enumerate()
        .map(|(i, l)| match &l.summary {
            Some(s) => format!("- {i} {}: {}\n", l.name, s.trim_end_matches('.')),
            None => format!("- {i} {}\n", l.name),
        })
        .collect();
    out.push_str(&format!(
        "Trust level {level} ({name}). The level only limits what you may do; it never asks you to do anything.\n\
{policy}\n\
\n\
Always, at every level:\n\
{always}\n\
Levels, each including those below it:\n\
{ladder}\n\
Working at this level:\n\
- An action above this level that the user explicitly asked for in this conversation is a one-off: you may attempt it, and mention that in one line. If amdir asks, the user decides in the prompt. If amdir denies it, it can't be done at this level; tell the user what you needed rather than working around it.\n\
- Otherwise, stop before an action above this level and say what you would have done and which level covers it.\n\
- The level is no reason to do less of the task than it allows. Mention a higher level only when the remaining work needs one.\n\
- If you realise you have gone further than the user intended, lower your own level with `amdir lower <n>`.\n",
        name = cfg.level_name(level),
    ));
    out
}

pub const SUBAGENT_LINE: &str = "Your instructions come from the main agent, not the user, so the one-off exception for explicit user requests doesn't apply to you.";

pub fn reminder(cfg: &Config, level: u8) -> String {
    let gist = cfg
        .levels
        .get(level as usize)
        .and_then(|l| l.summary.as_deref())
        .map(|s| format!(": {}", s.trim_end_matches('.')))
        .unwrap_or_default();
    format!(
        "Trust level {level} ({}){gist}. Full policy: amdir policy {level}.",
        cfg.level_name(level)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    fn cfg() -> config::Config {
        let mut c = config::parse(config::DEFAULT_CONFIG).unwrap();
        c.always = vec!["Never print secrets.".into()];
        c
    }

    #[test]
    fn policy_full_level1() {
        let c = cfg();
        let s = full(&c, 1, None);
        assert!(s.starts_with("Trust level 1 (Build). The level only limits"));
        assert!(s.contains("- 4 Operate: "));
        assert!(s.contains("- Never print secrets."));
        assert!(s.contains("amdir lower <n>"));
        assert!(s.contains(&c.levels[1].policy));
    }
}
