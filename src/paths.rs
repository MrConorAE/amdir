use std::path::PathBuf;

fn dir_with(
    get: impl Fn(&str) -> Option<String>,
    override_var: &str,
    xdg_var: &str,
    home_fallback: &str,
) -> PathBuf {
    let non_empty = |k: &str| get(k).filter(|v| !v.is_empty());
    if let Some(d) = non_empty(override_var) {
        return PathBuf::from(d);
    }
    if let Some(x) = non_empty(xdg_var) {
        return PathBuf::from(x).join("amdir");
    }
    let home = non_empty("HOME").unwrap_or_default();
    PathBuf::from(home).join(home_fallback).join("amdir")
}

pub fn config_dir_with(get: impl Fn(&str) -> Option<String>) -> PathBuf {
    dir_with(get, "AMDIR_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")
}

pub fn state_dir_with(get: impl Fn(&str) -> Option<String>) -> PathBuf {
    dir_with(get, "AMDIR_STATE_DIR", "XDG_STATE_HOME", ".local/state")
}

pub fn config_dir() -> PathBuf {
    config_dir_with(|k| std::env::var(k).ok())
}

pub fn state_dir() -> PathBuf {
    state_dir_with(|k| std::env::var(k).ok())
}

/// Expands a leading `~` or `~/` using `home`; anything else is returned as is.
pub fn expand_tilde_with(s: &str, home: Option<&str>) -> PathBuf {
    match (s, home) {
        ("~", Some(h)) => PathBuf::from(h),
        (_, Some(h)) if s.starts_with("~/") => PathBuf::from(h).join(&s[2..]),
        _ => PathBuf::from(s),
    }
}

pub fn expand_tilde(s: &str) -> PathBuf {
    expand_tilde_with(s, std::env::var("HOME").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn env_overrides_win() {
        let get = env(&[
            ("AMDIR_CONFIG_DIR", "/c"),
            ("AMDIR_STATE_DIR", "/s"),
            ("XDG_CONFIG_HOME", "/xc"),
            ("XDG_STATE_HOME", "/xs"),
            ("HOME", "/h"),
        ]);
        assert_eq!(config_dir_with(&get), PathBuf::from("/c"));
        assert_eq!(state_dir_with(&get), PathBuf::from("/s"));
    }

    #[test]
    fn xdg_then_home_fallbacks() {
        let xdg = env(&[("XDG_CONFIG_HOME", "/xc"), ("XDG_STATE_HOME", "/xs")]);
        assert_eq!(config_dir_with(&xdg), PathBuf::from("/xc/amdir"));
        assert_eq!(state_dir_with(&xdg), PathBuf::from("/xs/amdir"));
        let home = env(&[("HOME", "/h")]);
        assert_eq!(config_dir_with(&home), PathBuf::from("/h/.config/amdir"));
        assert_eq!(
            state_dir_with(&home),
            PathBuf::from("/h/.local/state/amdir")
        );
    }
}
