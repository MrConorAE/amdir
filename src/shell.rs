//! Splits a shell command string into the simple commands it would run.

use brush_parser::ast::{
    AndOr, AndOrList, Command, CommandPrefixOrSuffixItem, CompoundCommand, CompoundList,
    ExtendedTestExpr, IoFileRedirectKind, IoFileRedirectTarget, IoRedirect, RedirectList,
};
use brush_parser::word::{self, WordPiece, WordPieceWithSource};
use brush_parser::{Parser, ParserOptions};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommand {
    pub words: Vec<String>,
    pub writes_output: bool,
    /// Names of the wrapper programs (`sudo`, `env`, ...) stripped from the front.
    pub wrappers: Vec<String>,
}

impl SimpleCommand {
    /// Basename of the program word.
    pub fn program(&self) -> Option<&str> {
        self.words.first().map(|w| basename(w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError;

pub type Parsed = Result<Vec<SimpleCommand>, ParseError>;
type Res<T> = Result<T, ParseError>;

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn split(cmd: &str) -> Parsed {
    let program = Parser::new(cmd.as_bytes(), &ParserOptions::default())
        .parse_program()
        .map_err(|_| ParseError)?;
    let mut out = Vec::new();
    for list in &program.complete_commands {
        walk_list(list, &mut out)?;
    }
    Ok(out)
}

fn walk_list(list: &CompoundList, out: &mut Vec<SimpleCommand>) -> Res<()> {
    list.0.iter().try_for_each(|item| walk_and_or(&item.0, out))
}

fn walk_and_or(list: &AndOrList, out: &mut Vec<SimpleCommand>) -> Res<()> {
    let rest = list.additional.iter().map(|ao| match ao {
        AndOr::And(p) | AndOr::Or(p) => p,
    });
    for pipeline in std::iter::once(&list.first).chain(rest) {
        pipeline.seq.iter().try_for_each(|c| walk_command(c, out))?;
    }
    Ok(())
}

fn walk_command(cmd: &Command, out: &mut Vec<SimpleCommand>) -> Res<()> {
    let start = out.len();
    let redirects = match cmd {
        Command::Simple(s) => return walk_simple(s, out),
        Command::Compound(c, r) => {
            walk_compound(c, out)?;
            r.as_ref()
        }
        // Walking the body at definition over-matches: it may never be called.
        Command::Function(f) => {
            walk_compound(&f.body.0, out)?;
            f.body.1.as_ref()
        }
        Command::ExtendedTest(t, r) => {
            walk_test(&t.expr, out)?;
            r.as_ref()
        }
    };
    // A redirect on `{ a; b; } > f` applies to every inner command.
    if let Some(r) = redirects
        && redirects_write(r, out)?
    {
        out[start..].iter_mut().for_each(|c| c.writes_output = true);
    }
    Ok(())
}

fn walk_test(e: &ExtendedTestExpr, out: &mut Vec<SimpleCommand>) -> Res<()> {
    match e {
        ExtendedTestExpr::And(a, b) | ExtendedTestExpr::Or(a, b) => {
            walk_test(a, out)?;
            walk_test(b, out)
        }
        ExtendedTestExpr::Not(a) | ExtendedTestExpr::Parenthesized(a) => walk_test(a, out),
        ExtendedTestExpr::UnaryTest(_, w) => expand(&w.value, out).map(drop),
        ExtendedTestExpr::BinaryTest(_, a, b) => {
            expand(&a.value, out)?;
            expand(&b.value, out).map(drop)
        }
    }
}

fn walk_compound(c: &CompoundCommand, out: &mut Vec<SimpleCommand>) -> Res<()> {
    match c {
        CompoundCommand::Subshell(s) => walk_list(&s.list, out),
        CompoundCommand::BraceGroup(b) => walk_list(&b.list, out),
        CompoundCommand::IfClause(i) => {
            walk_list(&i.condition, out)?;
            walk_list(&i.then, out)?;
            for e in i.elses.iter().flatten() {
                if let Some(cond) = &e.condition {
                    walk_list(cond, out)?;
                }
                walk_list(&e.body, out)?;
            }
            Ok(())
        }
        CompoundCommand::WhileClause(w) | CompoundCommand::UntilClause(w) => {
            walk_list(&w.0, out)?;
            walk_list(&w.1.list, out)
        }
        CompoundCommand::ForClause(f) => {
            for w in f.values.iter().flatten() {
                expand(&w.value, out)?;
            }
            walk_list(&f.body.list, out)
        }
        CompoundCommand::CaseClause(c) => {
            expand(&c.value.value, out)?;
            for item in &c.cases {
                if let Some(cmd) = &item.cmd {
                    walk_list(cmd, out)?;
                }
            }
            Ok(())
        }
        CompoundCommand::Arithmetic(_) => Ok(()),
        CompoundCommand::ArithmeticForClause(f) => walk_list(&f.body.list, out),
        CompoundCommand::Coprocess(_) => Err(ParseError),
    }
}

fn walk_simple(s: &brush_parser::ast::SimpleCommand, out: &mut Vec<SimpleCommand>) -> Res<()> {
    let mut words = Vec::new();
    let mut writes_output = false;
    let items = (s.prefix.iter().flat_map(|p| p.0.iter()))
        .map(Some)
        .chain(std::iter::once(None))
        .chain(s.suffix.iter().flat_map(|p| p.0.iter()).map(Some));
    for item in items {
        match item {
            // The command-name slot.
            None => {
                if let Some(w) = &s.word_or_name {
                    words.push(expand(&w.value, out)?);
                }
            }
            Some(CommandPrefixOrSuffixItem::Word(w))
            | Some(CommandPrefixOrSuffixItem::AssignmentWord(_, w)) => {
                words.push(expand(&w.value, out)?);
            }
            Some(CommandPrefixOrSuffixItem::IoRedirect(r)) => {
                writes_output |= redirect_writes(r, out)?;
            }
            Some(CommandPrefixOrSuffixItem::ProcessSubstitution(_, sub)) => {
                walk_list(&sub.list, out)?
            }
        }
    }

    let (words, wrappers) = unwrap_words(words);
    // A bare redirect (`> f`) still writes; keep it visible.
    if words.is_empty() && !writes_output {
        return Ok(());
    }
    let nested = nested_commands(&words)?;
    out.push(SimpleCommand {
        words,
        writes_output,
        wrappers,
    });
    out.extend(nested);
    Ok(())
}

fn redirects_write(list: &RedirectList, out: &mut Vec<SimpleCommand>) -> Res<bool> {
    let mut any = false;
    for r in &list.0 {
        any |= redirect_writes(r, out)?;
    }
    Ok(any)
}

/// Whether the redirect writes to a file; walks any substitutions it contains.
fn redirect_writes(r: &IoRedirect, out: &mut Vec<SimpleCommand>) -> Res<bool> {
    match r {
        IoRedirect::File(_, kind, target) => {
            let writes = !matches!(
                kind,
                IoFileRedirectKind::Read | IoFileRedirectKind::DuplicateInput
            );
            match target {
                IoFileRedirectTarget::Filename(w) => {
                    Ok(writes && expand(&w.value, out)? != "/dev/null")
                }
                // `>&word` dups an fd only when word is a number or `-`; otherwise it names a file.
                IoFileRedirectTarget::Duplicate(w) => {
                    let t = expand(&w.value, out)?;
                    let is_fd =
                        t == "-" || (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()));
                    Ok(writes && !is_fd)
                }
                IoFileRedirectTarget::Fd(_) => Ok(false),
                IoFileRedirectTarget::ProcessSubstitution(_, sub) => {
                    walk_list(&sub.list, out)?;
                    Ok(writes)
                }
            }
        }
        IoRedirect::OutputAndError(w, _) => Ok(expand(&w.value, out)? != "/dev/null"),
        IoRedirect::HereString(_, w) => expand(&w.value, out).map(|_| false),
        IoRedirect::HereDocument(_, h) => {
            // The body is data, unless unquoted: then `$( )` inside it still runs.
            if h.requires_expansion {
                let pieces = word::parse_heredoc(&h.doc.value, &ParserOptions::default())
                    .map_err(|_| ParseError)?;
                pieces_text(&h.doc.value, &pieces, out)?;
            }
            Ok(false)
        }
    }
}

/// Resolves quoting in a raw word, splitting any command substitutions into `out`.
fn expand(raw: &str, out: &mut Vec<SimpleCommand>) -> Res<String> {
    let pieces = word::parse(raw, &ParserOptions::default()).map_err(|_| ParseError)?;
    pieces_text(raw, &pieces, out)
}

fn pieces_text(
    raw: &str,
    pieces: &[WordPieceWithSource],
    out: &mut Vec<SimpleCommand>,
) -> Res<String> {
    let mut text = String::new();
    for p in pieces {
        match &p.piece {
            WordPiece::Text(t) | WordPiece::SingleQuotedText(t) | WordPiece::AnsiCQuotedText(t) => {
                text.push_str(t)
            }
            WordPiece::EscapeSequence(e) => text.push_str(e.strip_prefix('\\').unwrap_or(e)),
            WordPiece::DoubleQuotedSequence(inner)
            | WordPiece::GettextDoubleQuotedSequence(inner) => {
                text.push_str(&pieces_text(raw, inner, out)?)
            }
            WordPiece::CommandSubstitution(c) | WordPiece::BackquotedCommandSubstitution(c) => {
                out.extend(split(c)?);
                text.push_str(raw.get(p.start_index..p.end_index).unwrap_or_default());
            }
            _ => text.push_str(raw.get(p.start_index..p.end_index).unwrap_or_default()),
        }
    }
    Ok(text)
}

fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(n, _)| {
        !n.is_empty()
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !n.starts_with(|c: char| c.is_ascii_digit())
    })
}

const WRAPPERS: &[&str] = &[
    "sudo", "env", "command", "nohup", "time", "exec", "nice", "xargs", "timeout", "stdbuf",
    "doas", "watch", "setsid", "flock", "ionice", "chrt", "taskset",
];

/// Drops leading assignments and wrapper programs (and their flags) to reach the real program.
fn unwrap_words(words: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut i = 0;
    let mut wrappers = Vec::new();
    loop {
        while words.get(i).is_some_and(|w| is_assignment(w)) {
            i += 1;
        }
        let Some(w) = words.get(i) else { break };
        let wrapper = basename(w);
        if !WRAPPERS.contains(&wrapper) {
            break;
        }
        wrappers.push(wrapper.to_string());
        i += 1;
        while words
            .get(i)
            .is_some_and(|o| o.starts_with('-') && o.len() > 1)
        {
            i += 1;
        }
        if wrapper == "timeout" {
            i += 1; // the duration
        }
    }
    (words.into_iter().skip(i).collect(), wrappers)
}

/// ssh options followed by a separate value word, as in `-i key` or `-o Opt=x`.
const SSH_VALUE_FLAGS: &[u8] = b"BbcDEeFIiJLlmOoPpQRSWw";

/// The commands inside `sh -c`, `eval` and ssh arguments, which run as command strings.
fn nested_commands(words: &[String]) -> Parsed {
    let script = match words.first().map(|w| basename(w)) {
        Some("sh" | "bash" | "zsh" | "dash") => words[1..]
            .iter()
            // `-c` may be bundled with other flags, as in `-lc`.
            .position(|w| w.starts_with('-') && !w.starts_with("--") && w.contains('c'))
            .and_then(|i| words.get(i + 2))
            .cloned(),
        Some("eval") => Some(words[1..].join(" ")),
        // After the options, the first word is the host and the rest is the remote command.
        Some("ssh") => {
            let mut i = 1;
            while let Some(w) = words.get(i).filter(|w| w.starts_with('-') && w.len() > 1) {
                let takes_value = w.len() == 2 && SSH_VALUE_FLAGS.contains(&w.as_bytes()[1]);
                i += if takes_value { 2 } else { 1 };
            }
            words.get(i + 1..).map(|rest| rest.join(" "))
        }
        _ => None,
    };
    script.map_or(Ok(Vec::new()), |s| split(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(cmd: &str) -> Vec<Vec<String>> {
        split(cmd).unwrap().into_iter().map(|c| c.words).collect()
    }

    fn has(cmd: &str, want: &[&str]) -> bool {
        w(cmd).iter().any(|c| c == want)
    }

    fn writes(cmd: &str) -> bool {
        split(cmd).unwrap()[0].writes_output
    }

    #[test]
    fn simple_and_separators() {
        assert_eq!(
            w("cd a && git -C b push; echo 'x;y'"),
            [
                vec!["cd", "a"],
                vec!["git", "-C", "b", "push"],
                vec!["echo", "x;y"]
            ]
        );
        assert_eq!(w("a | b || c & d\ne"), [["a"], ["b"], ["c"], ["d"], ["e"]]);
    }

    #[test]
    fn unwraps_wrappers() {
        let c = &split("FOO=1 sudo -E env BAR=2 git push").unwrap()[0];
        assert_eq!(c.words, ["git", "push"]);
        assert_eq!(c.wrappers, ["sudo", "env"]);
        assert_eq!(
            w("timeout 5 kubectl get pods"),
            [["kubectl", "get", "pods"]]
        );
        assert_eq!(
            split("/usr/bin/git push").unwrap()[0].program(),
            Some("git")
        );
        assert!(split("FOO=1").unwrap().is_empty());
    }

    #[test]
    fn substitutions() {
        let c = "echo \"$(git push)\" `ls`";
        assert!(has(c, &["git", "push"]) && has(c, &["ls"]));
        let c = "diff <(ls a) >(cat)";
        assert!(has(c, &["ls", "a"]) && has(c, &["cat"]));
        assert!(has("[[ $(git push) ]]", &["git", "push"]));
        assert_eq!(w("echo $((1+2))"), [["echo", "$((1+2))"]]);
    }

    #[test]
    fn nested_command_strings() {
        assert!(has(
            "sh -lc 'git push --force'",
            &["git", "push", "--force"]
        ));
        assert!(has("eval git push", &["git", "push"]));
        let cmd = "ssh -i k -o BatchMode=yes root@h 'df -h /tmp'";
        assert_eq!(w(cmd)[1], ["df", "-h", "/tmp"]);
        assert_eq!(w(cmd).len(), 2);
    }

    #[test]
    fn heredocs() {
        assert_eq!(
            w("cat <<'EOF'\nrm -rf /\nEOF\necho done"),
            [vec!["cat"], vec!["echo", "done"]]
        );
        assert!(writes("cat <<EOF > out\nx\nEOF"));
        assert!(has("cat <<EOF\n$(git push)\nEOF", &["git", "push"]));
    }

    #[test]
    fn output_redirects() {
        for c in ["echo a > f", "cmd 2>err.log", "cmd &> f", "cmd >&f", "> f"] {
            assert!(writes(c), "{c}");
        }
        for c in ["cmd 2>&1", "cmd > /dev/null", "cmd < in"] {
            assert!(!writes(c), "{c}");
        }
        assert_eq!(split("> f").unwrap()[0].program(), None);
    }

    #[test]
    fn compound_commands() {
        let c = "if git fetch; then (git push); else { ls; } fi; for x in $(pwd); do echo $x; done";
        assert!(has(c, &["git", "fetch"]) && has(c, &["git", "push"]) && has(c, &["ls"]));
        assert!(has(c, &["pwd"]) && has(c, &["echo", "$x"]));
        assert!(has("case $x in a) git push;; esac", &["git", "push"]));
        assert!(has("f() { git push; }", &["git", "push"]));
        assert!(split("{ ls; } > f").unwrap()[0].writes_output);
    }

    #[test]
    fn fails_closed() {
        assert!(split("echo 'unterminated").is_err());
        assert!(split("echo $(ls").is_err());
        assert!(split("coproc ls").is_err());
    }
}
