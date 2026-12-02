use crate::paths;
use globset::Glob;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const DEFAULT_CONFIG: &str = include_str!("default-config.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub default_level: u8,
    #[serde(default, rename = "repo")]
    pub repos: Vec<RepoDefault>,
    #[serde(default, rename = "level")]
    pub levels: Vec<Level>,
    #[serde(default)]
    pub always: Vec<String>,
    #[serde(default)]
    pub level0: Level0,
    #[serde(default, rename = "rule")]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoDefault {
    pub path: String,
    pub level: u8,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Level {
    pub name: String,
    pub policy: String,
    /// Status-line label; defaults to the first three letters of `name`.
    #[serde(default)]
    pub short: Option<String>,
    /// One-line gist for the per-turn reminder.
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Level0 {
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub bash: Vec<String>,
    #[serde(default)]
    pub forbidden_flags: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub writable: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Ask,
    Deny,
}

/// Applies at levels `< below`, or at every level when `below` is absent.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    #[serde(default)]
    pub tools: Vec<String>,
    /// A tool matching one of these doesn't match the rule.
    #[serde(default)]
    pub except_tools: Vec<String>,
    #[serde(default)]
    pub bash: Vec<String>,
    /// A command whose leading words match one of these doesn't match the rule.
    #[serde(default)]
    pub except_bash: Vec<String>,
    pub action: Action,
    pub below: Option<u8>,
    /// Replaces the generated reason text after `amdir: `.
    #[serde(default)]
    pub reason: Option<String>,
}

pub struct Loaded {
    pub config: Config,
    pub error: Option<String>,
}

pub fn parse(s: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(s).map_err(|e| e.to_string())?;
    config.validate()?;
    Ok(config)
}

pub fn load() -> Loaded {
    let path = paths::config_dir().join("config.toml");
    if !path.exists() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = write_atomic(&path, DEFAULT_CONFIG);
    }
    let result = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e}", path.display()))
        .and_then(|s| parse(&s));
    match result {
        Ok(config) => Loaded {
            config,
            error: None,
        },
        Err(e) => Loaded {
            config: parse(DEFAULT_CONFIG).expect("embedded default config is valid"),
            error: Some(e),
        },
    }
}

/// Concurrent first runs never see a partial file.
fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let tmp = path.with_file_name(format!(".config.toml.{}.tmp", std::process::id()));
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

impl Config {
    fn validate(&self) -> Result<(), String> {
        if self.levels.is_empty() {
            return Err("no [[level]] entries".into());
        }
        if self.levels.len() > 10 {
            return Err("at most 10 levels are supported".into());
        }
        let max = self.max_level();
        if self.default_level > max {
            return Err(format!(
                "default_level {} is above max level {max}",
                self.default_level
            ));
        }
        for r in &self.repos {
            if let Err(e) = Glob::new(&r.path) {
                return Err(format!("repo {:?}: invalid glob: {e}", r.path));
            }
            if r.level > max {
                return Err(format!(
                    "repo {:?}: level {} is above max level {max}",
                    r.path, r.level
                ));
            }
        }
        for r in &self.rules {
            if r.tools.is_empty() && r.bash.is_empty() {
                return Err(format!("rule {:?} has neither tools nor bash", r.name));
            }
            for t in r.tools.iter().chain(&r.except_tools) {
                if let Err(e) = Glob::new(t) {
                    return Err(format!("rule {:?}: invalid tool glob {t:?}: {e}", r.name));
                }
            }
            if let Some(b) = r.below {
                if b == 0 {
                    return Err(format!("rule {:?}: below = 0 applies nowhere", r.name));
                }
                if b > max {
                    return Err(format!(
                        "rule {:?}: below = {b} applies at every level; omit `below` instead",
                        r.name
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn max_level(&self) -> u8 {
        self.levels.len().saturating_sub(1) as u8
    }

    pub fn level_name(&self, level: u8) -> &str {
        self.levels
            .get(level as usize)
            .map_or("unknown", |l| l.name.as_str())
    }

    pub fn level_short(&self, level: u8) -> String {
        match self.levels.get(level as usize) {
            Some(Level { short: Some(s), .. }) => s.clone(),
            Some(l) => l.name.chars().take(3).collect::<String>().to_lowercase(),
            None => "?".to_string(),
        }
    }

    pub fn repo_default(&self, cwd: &Path) -> u8 {
        self.repo_default_with_home(cwd, std::env::var("HOME").ok().as_deref())
    }

    /// The longest matching pattern string wins; a pattern matches `cwd` or any ancestor.
    pub fn repo_default_with_home(&self, cwd: &Path, home: Option<&str>) -> u8 {
        self.repos
            .iter()
            .filter(|r| {
                let expanded = paths::expand_tilde_with(&r.path, home);
                let Ok(glob) = Glob::new(&expanded.to_string_lossy()) else {
                    return false;
                };
                let matcher = glob.compile_matcher();
                cwd.ancestors().any(|a| matcher.is_match(a))
            })
            .max_by_key(|r| r.path.len())
            .map_or(self.default_level, |r| r.level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
default_level = 1
[[level]]
name = "a"
policy = "p"
[[level]]
name = "b"
policy = "p"
"#;

    fn with(extra: &str) -> String {
        format!("{BASE}\n{extra}")
    }

    #[test]
    fn default_config_parses() {
        let c = parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.levels.len(), 5);
        assert_eq!(c.max_level(), 4);
        assert_eq!(c.level_name(0), "Plan");
        assert_eq!(c.level_short(4), "opr");
        assert_eq!(c.default_level, 1);
    }

    #[test]
    fn level_short_falls_back_to_name() {
        let c = parse(
            "default_level = 0\n[[level]]\nname = \"Planning\"\npolicy = \"p\"\n[level0]\ntools = []\nbash = []\n",
        )
        .unwrap();
        assert_eq!(c.level_short(0), "pla");
        assert_eq!(c.level_short(7), "?");
    }

    #[test]
    fn rejects_bad_rules() {
        let five_levels = DEFAULT_CONFIG.replace("default_level = 1", "default_level = 9");
        let bad: Vec<String> = vec![
            with("[[rule]]\nname = \"x\"\naction = \"ask\""),
            with("[[rule]]\nname = \"x\"\nbash = [\"a\"]"),
            with("[[rule]]\nname = \"x\"\nbash = [\"a\"]\naction = \"ask\"\nbelow = 0"),
            with("[[rule]]\nname = \"x\"\nbash = [\"a\"]\naction = \"ask\"\nbelow = 2"),
            BASE.replace("default_level = 1", "default_level = 9"),
            with("[[repo]]\npath = \"/w\"\nlevel = 2"),
            "default_level = 0".to_string(),
            five_levels,
            with("[[rules]]\nname = \"x\"\nbash = [\"a\"]\naction = \"ask\""),
            with("[[rule]]\nname = \"x\"\nbash = [\"a\"]\naction = \"ask\"\nbellow = 1"),
            with("[[rule]]\nname = \"x\"\ntools = [\"[bad\"]\naction = \"ask\""),
            with(
                "[[rule]]\nname = \"x\"\ntools = [\"a\"]\nexcept_tools = [\"[bad\"]\naction = \"ask\"",
            ),
            with("[level0]\nwriteable = [\"x\"]"),
            with("[[level]]\nname = \"c\"\npolicy = \"p\"\npolcy = \"p\""),
            with("[[repo]]\npath = \"/w\"\nlvl = 1\nlevel = 1"),
            format!("defualt_level = 1\n{BASE}"),
            with("[[repo]]\npath = \"/w/[bad\"\nlevel = 0"),
        ];
        for s in bad {
            assert!(parse(&s).is_err(), "should reject:\n{s}");
        }
        assert!(
            parse(&with(
                "[[rule]]\nname = \"x\"\nbash = [\"a\"]\naction = \"ask\"\nbelow = 1"
            ))
            .is_ok()
        );
    }

    #[test]
    fn repo_default_longest_match() {
        let mut c = parse(DEFAULT_CONFIG).unwrap();
        c.repos = vec![
            RepoDefault {
                path: "/w".into(),
                level: 2,
            },
            RepoDefault {
                path: "/w/secret".into(),
                level: 0,
            },
        ];
        assert_eq!(c.repo_default(Path::new("/w/secret/sub")), 0);
        assert_eq!(c.repo_default(Path::new("/w/other")), 2);
        assert_eq!(c.repo_default(Path::new("/x")), 1);
    }

    #[test]
    fn repo_glob_and_tilde() {
        let mut c = parse(DEFAULT_CONFIG).unwrap();
        c.repos = vec![RepoDefault {
            path: "~/repos/*-oss".into(),
            level: 2,
        }];
        assert_eq!(
            c.repo_default_with_home(Path::new("/h/repos/foo-oss/src"), Some("/h")),
            2
        );
        assert_eq!(
            c.repo_default_with_home(Path::new("/h/repos/foo/src"), Some("/h")),
            1
        );
    }
}
