# amdir

Per-session trust levels for Claude Code, enforced by hooks.

Claude Code's permission modes say how often to ask, not how far the agent may reach. amdir gives every session a trust level: a point on a short scale from "read-only" to "production work". The level tells the agent what is in and out of bounds, shows in your status line, and backs a few crisp rules with hook decisions that hold in every permission mode.

amdir is guidance for a cooperative agent, not a sandbox. It catches honest drift; it does not stop an agent that deliberately sets out to escape its level. Credentials and roles remain the real control for production.

## Levels

The scale is config, not code. The default:

| Level | Name | Within bounds |
|---|---|---|
| 0 | Plan | Reading local files, read-only shell commands and writing planning docs. No other edits, side effects or network. Also the emergency stop. |
| 1 | Build | Editing the working tree, builds, tests, local services and commits. Nothing leaves the machine. |
| 2 | Push | Pushing branches, PRs/MRs, CI, and read-only access to clusters, logs and production read replicas. No merges or changes to shared systems. |
| 3 | Ship | Merging a change you asked to land, and the non-production deploys it triggers. No direct production changes. |
| 4 | Operate | Production work you direct, such as a data-fix script or an incident. Infrastructure changes, restarts and other live actions still need your approval. |

A level only limits. A level that allows merging does not make merging the default.

## Install

1. Install the binary and put it on `PATH`:

   ```sh
   cargo install --git https://github.com/MrConorAE/amdir
   ```

2. Install the plugin, which adds the hooks and the `/trust` command:

   ```
   /plugin marketplace add MrConorAE/amdir
   /plugin install amdir@amdir
   ```

3. Optionally, add `amdir statusline` to your status-line script. It reads the same JSON on stdin and prints a segment such as `L1 bld`. A plugin cannot set the status line for you.

If the plugin can't find the binary, its hooks block every prompt and tool call with install instructions, rather than letting them through unenforced. Disable the plugin to get out of that state.

## Use

- `/trust N` sets this session's level. Only you can run it; the agent's attempts are refused.
- `amdir lower N` lets the agent lower its own level when it realises it has gone further than you intended. Nothing raises the level except `/trust`.
- `amdir policy N` prints what the agent is told at level N.

A new session starts at `default_level`, or at the level of the longest `[[repo]]` glob matching its directory. Resuming or compacting a session keeps its level.

## How it works

`amdir hook` handles four Claude Code hook events:

- `SessionStart` and `SubagentStart` inject the full policy for the level.
- `UserPromptSubmit` records `/trust N`, and adds a one-line reminder of the level to every prompt.
- `PreToolUse` applies the rules below. amdir only returns `deny`, `ask` or nothing, never `allow`, so your permission rules, auto mode and sandbox still apply on top.

Level 0 is an allowlist. Only listed tools and programs pass, file edits are limited to `docs/**`, and anything amdir can't read is denied.

At level 1 and above, amdir relies on the agent's judgement and the auto-mode classifier, plus a short list of rules for operations that are easy to match. The defaults:

- `git push` and opening a PR/MR ask below level 2
- merging asks below level 3
- `kubectl` asks below level 2, and anything but its read-only subcommands always asks
- `kubectl get secret` asks below level 4
- `terraform apply` and `tofu apply` always ask
- `sudo`, `doas`, sending messages and comments, and creating issues are always denied (drafting is fine)

A blocked call names the lowest level whose rules would allow it. amdir also denies edits to its own config and state.

Bash commands are parsed with [brush-parser](https://crates.io/crates/brush-parser) into simple commands, including those inside `$( )`, `bash -c`, `eval` and ssh remote commands. Wrappers such as `env`, `timeout` and `xargs` are skipped. Matching over-matches on purpose: `git log --grep push` hits the `git push` rule, which costs one prompt.

## Config

The config lives at `~/.config/amdir/config.toml`, written from [the default](src/default-config.toml) on first run. It holds the levels and their policy text, the `[[repo]]` starting levels, the level-0 allowlist and the rules. A rule looks like this:

```toml
[[rule]]
name = "cluster changes"
bash = ["kubectl"]
except_bash = ["kubectl get", "kubectl describe", "kubectl logs"]
action = "ask"   # or "deny"
below = 4        # omit to apply at every level
```

Unknown keys are errors, so a typo cannot silently drop a rule. A broken config fails closed: the session runs at level 0 and the policy says the config is broken.

`AMDIR_CONFIG_DIR` and `AMDIR_STATE_DIR` override the config and state directories.

## Harness behaviour amdir depends on

Some of the design rests on Claude Code behaviour the docs don't promise. It was observed with Claude Code 2.1.312 in auto mode; [the end-to-end checklist](scripts/e2e.md) re-checks it after upgrades.

| Behaviour | Observed |
|---|---|
| `!`-expansion in a skill body | Runs before the model sees the text, and doesn't go through PreToolUse. |
| `disable-model-invocation: true` | Refuses the agent's Skill call before PreToolUse fires. This is the only thing stopping the agent from running `/trust`. |
| Agent's Bash environment | `CLAUDE_CODE_SESSION_ID` holds the hook `session_id`, which `amdir lower` uses. |
| PreToolUse `ask` in auto mode | Forces a permission prompt. |
| Hooks inside subagents | Fire with the parent's `session_id`. |
| A missing or failing hook binary | Is a non-blocking error, so the call goes ahead. Only exit 2 blocks, which is why the plugin's launcher exits 2. |
| Plugin skills | Answer to `/trust` as well as `/amdir:trust` when nothing else claims the name. |
| A skill's `allowed-tools` grant | Doesn't skip a PreToolUse `ask`. |
| The auto-mode classifier | Doesn't reliably read the level, so anything that must hold is a hook rule. |

## Development

```sh
cargo test
```

Unit tests cover the shell splitter, rule matching and config validation. Integration tests pipe hook JSON into `amdir hook`. [scripts/e2e.md](scripts/e2e.md) is the manual check in a live session.

## Licence

[MIT](LICENSE).
