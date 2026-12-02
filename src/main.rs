use amdir::state::{self, SessionState, Source};
use amdir::{config, hook, paths, policy, statusline};
use clap::{Parser, Subcommand};
use std::io::{Read, Write};
use std::process::ExitCode;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Handle one Claude Code hook event: JSON on stdin, reply JSON on stdout.
    Hook,
    /// Print the policy for a trust level; used by the /trust skill.
    Policy {
        /// The trust level.
        #[arg(num_args = 0.., allow_hyphen_values = true)]
        level: Vec<String>,
    },
    /// Lower this session's trust level (never raises it).
    Lower { level: u8 },
    /// Print the status-line segment; reads status-line JSON on stdin.
    Statusline,
}

fn run_policy(args: &[String]) -> ExitCode {
    let loaded = config::load();
    let max = loaded.config.max_level();
    let arg = args.join(" ");
    let arg = arg.trim();
    if arg.is_empty() {
        println!("Usage: /trust <0-{max}>. The level was not changed.");
        return ExitCode::SUCCESS;
    }
    match arg.parse::<u8>() {
        Ok(level) if level <= max => {
            print!(
                "{}",
                policy::full(&loaded.config, level, loaded.error.as_deref())
            );
        }
        _ => println!("Unknown trust level '{arg}' (expected 0-{max}). The level was not changed."),
    }
    ExitCode::SUCCESS
}

fn run_lower(target: u8) -> ExitCode {
    let id = std::env::var("CLAUDE_CODE_SESSION_ID").unwrap_or_default();
    if !state::valid_session_id(&id) {
        println!("amdir lower must run inside a Claude Code session.");
        return ExitCode::FAILURE;
    }
    let loaded = config::load();
    let sessions = paths::state_dir().join("sessions");
    // Never fall back to the repo default: env and cwd are the agent's to forge.
    let Some(stored) = state::read(&sessions, &id) else {
        println!("amdir lower needs this session's stored level; it has none yet.");
        return ExitCode::FAILURE;
    };
    let current = match loaded.error {
        Some(_) => 0,
        None => stored.level.min(loaded.config.max_level()),
    };
    // The only guard against the agent raising its own level.
    if target >= current {
        println!("Trust level is {current}; amdir lower only lowers it.");
        return ExitCode::FAILURE;
    }
    let new = SessionState {
        level: target,
        set_at: hook::now_secs(),
        source: Source::Agent,
    };
    if let Err(e) = state::write(&sessions, &id, &new) {
        eprintln!("amdir: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "Trust level lowered to {target} ({}).",
        loaded.config.level_name(target)
    );
    ExitCode::SUCCESS
}

fn run_statusline() -> ExitCode {
    let mut raw = String::new();
    let input = std::io::stdin()
        .read_to_string(&mut raw)
        .ok()
        .and_then(|_| serde_json::from_str(&raw).ok());
    let text = match input {
        Some(v) => statusline::render(&config::load(), &paths::state_dir().join("sessions"), &v),
        None => statusline::FALLBACK.to_string(),
    };
    println!("{text}");
    ExitCode::SUCCESS
}

fn run_hook() -> ExitCode {
    let mut raw = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut raw) {
        eprintln!("amdir: {e}");
        return ExitCode::from(2);
    }
    let input: hook::HookInput = match serde_json::from_str(&raw) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("amdir: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = hook::validate(&input) {
        eprintln!("amdir: {e}");
        return ExitCode::from(2);
    }
    // On exit 2 stderr is shown as the block reason, so replace the default panic dump.
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload();
        let msg = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown");
        eprintln!("amdir: internal error: {msg}");
    }));
    let result = std::panic::catch_unwind(|| {
        let loaded = config::load();
        hook::handle(&input, &loaded, &paths::state_dir().join("sessions"))
    });
    match result {
        Ok(out) => {
            if let Some(v) = out {
                // A failed write must exit 2: any other failing code is non-blocking.
                let mut stdout = std::io::stdout().lock();
                if let Err(e) = writeln!(stdout, "{v}").and_then(|()| stdout.flush()) {
                    eprintln!("amdir: {e}");
                    return ExitCode::from(2);
                }
            }
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::from(2),
    }
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Hook => run_hook(),
        Command::Policy { level } => run_policy(&level),
        Command::Lower { level } => run_lower(level),
        Command::Statusline => run_statusline(),
    }
}
