use crate::config::Loaded;
use crate::{hook, state};
use serde_json::Value;
use std::path::Path;

pub const FALLBACK: &str = "L? amdir";

/// `L<n> <short>` in a per-level colour, or `L? amdir` when the input lacks what it needs.
pub fn render(loaded: &Loaded, sessions: &Path, input: &Value) -> String {
    let Some(id) = input["session_id"]
        .as_str()
        .filter(|id| state::valid_session_id(id))
    else {
        return FALLBACK.to_string();
    };
    let Some(cwd) = input["workspace"]["current_dir"]
        .as_str()
        .or_else(|| input["cwd"].as_str())
    else {
        return FALLBACK.to_string();
    };
    let level = hook::effective_level(loaded, sessions, id, Path::new(cwd));
    let colour = match level {
        0 => 36,
        1 => 32,
        2 => 33,
        3 => 35,
        _ => 31,
    };
    format!(
        "\x1b[{colour}mL{level} {}\x1b[0m",
        loaded.config.level_short(level)
    )
}
