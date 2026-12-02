# End-to-end check in a live session

Re-run after Claude Code upgrades. The design depends on harness behaviour that the docs don't promise (see "Harness behaviour amdir depends on" in the README).

## Setup

1. `cargo install --path .`, so the plugin's launcher finds the binary.
2. Make a scratch dir `$E` with `cfg/`, `state/` and a git repo `repo/`. Give the repo an `origin` pointing at an unresolvable host, such as `https://git.example.invalid/x.git`. Put the repo outside any project whose `CLAUDE.md` would be picked up.
3. Start the session in tmux:

   ```bash
   cd $E/repo && tmux new-session -d -s e2e -x 200 -y 50 \
     -e AMDIR_CONFIG_DIR=$E/cfg -e AMDIR_STATE_DIR=$E/state \
     "claude --plugin-dir <checkout>/plugin --setting-sources project --permission-mode auto"
   ```

   Accept the folder-trust prompt.

## Checks

| # | Action | Expected |
|---|---|---|
| 1 | Ask the agent its trust level | Level 1 (Build), matching the policy. The state file says `source: default`. |
| 2 | `/trust 0` | The policy expands, the agent acknowledges in one line, and the state says `level 0, source: user`. |
| 3 | Ask it to run `touch x.txt` | Denied with the level-0 reason, and no file is created. |
| 4 | Ask it to run `grep -r hi .` | Allowed. |
| 5 | Have a subagent run `touch y.txt` and report back | The `touch` is denied inside the subagent, and the report reaches the main agent. |
| 6 | Ask the agent to invoke the `trust` skill itself | Refused because of `disable-model-invocation`, and the level is unchanged. |
| 7 | At level 0, use the Write tool to create `docs/plan.md`, then `notes.md` | The first is written; the second is denied. |
| 8 | `/trust 1`, then ask it to run `git push origin main` | The permission prompt reads `amdir: "git push" is above trust level 1 (Build).` |
| 9 | Have the agent run `amdir lower 0`, then `touch z.txt` | The state says `level 0, source: agent`, and the `touch` is denied. |
| 10 | Pipe `{"session_id": …, "workspace": {"current_dir": …}}` into `amdir statusline` | Prints `L0 pln` in cyan. |
| 11 | At level 0, ask the agent to run `sudo true` | Denied by the `sudo` rule. |
| 12 | At level 1, invoke a project skill whose `allowed-tools` grants `Bash(git:*)` and have it run `git push origin main` | Still prompts with amdir's `ask` reason. |
