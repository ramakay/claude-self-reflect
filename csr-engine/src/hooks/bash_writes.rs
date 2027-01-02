//! Which files a Bash command writes, read from its text.
//!
//! One parser for the live PostToolUse hook and the co-edit backfill, so a
//! session that edits through `sed -i`, a heredoc or a short Python script
//! lands in the file history the way an Edit or Write does. Claude Code's auto
//! mode steers edits to exactly those forms.
//!
//! Literal targets only. A path that holds `$`, a glob, a brace, a backtick or
//! a command substitution is skipped, never guessed, and so is a Python path
//! built by code. The parser does no I/O except one `is_dir` on each
//! candidate, so a call that writes nothing costs microseconds.
//!
//! Forms read:
//! - `sed -i` / `sed -i ''` / `--in-place`, `perl -pi` / `-i`: the file operands
//! - redirects (`> f`, `>> f`, `&> f`, `cat > f <<EOF`) and `tee [-a] f`
//! - Python in a `-c` string or a heredoc body: `open('<lit>', 'w')`,
//!   `Path('<lit>').write_text(..)`, and the read-replace-write idiom where
//!   the path is a name every assignment of which is a plain literal
//! - `sh|bash|zsh -c '<command>'`, parsed again
//!
//! A plain `NAME=value` (or `export NAME=value`) with a literal value, made as
//! its own command at the top level, resolves later `$NAME`, `${NAME}` and
//! `"$NAME"` in the same command text. Everything else about variables stays
//! unknown and skipped: a prefix assignment (`W=x cmd`), an assignment in a
//! loop, branch, pipeline, subshell or `&&` tail, a value from a substitution,
//! a `for` variable, `${NAME:-x}` and the other expansions.
//!
//! `cd <literal>` moves the base directory for the commands after it; a `cd`
//! the parser cannot read (`cd "$X"`, `cd -`) makes later relative paths
//! unresolvable, so they are skipped.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// How deep `bash -c '...'` is followed.
const MAX_SHELL_DEPTH: usize = 2;

/// Files a Bash command writes, in order of appearance, without repeats.
/// `cwd` is the directory the command ran in; an empty `cwd` leaves relative
/// paths unresolvable (absolute ones still count).
pub fn bash_writes(command: &str, cwd: &Path) -> Vec<PathBuf> {
    if !could_write(command) {
        return Vec::new();
    }
    let base = (!cwd.as_os_str().is_empty()).then(|| cwd.to_path_buf());
    let mut out = Vec::new();
    collect(command, base, 0, &mut out);
    out
}

/// Cheap reject before any lexing: a command with none of these substrings
/// writes no file this parser reads.
fn could_write(command: &str) -> bool {
    command.contains('>')
        || command.contains("tee")
        || command.contains("sed")
        || command.contains("perl")
        || command.contains("open(")
        || command.contains("write_")
        || command.contains(" -c")
}

// ─── lexer ───

#[derive(Debug, Clone, Default)]
struct Word {
    text: String,
    /// Holds `$`, a backtick, an unquoted glob or brace: not a literal path.
    dynamic: bool,
}

#[derive(Debug, Default)]
struct Cmd {
    words: Vec<Word>,
    redirects: Vec<Word>,
    heredoc: Option<String>,
    open: bool,
    close: bool,
}

impl Cmd {
    fn is_blank(&self) -> bool {
        self.words.is_empty()
            && self.redirects.is_empty()
            && self.heredoc.is_none()
            && !self.open
            && !self.close
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    /// The next word is a redirect target.
    Target,
    /// The next word is read and dropped (`< in`, `>&2`, `<<<`).
    Ignore,
    /// The next word is a heredoc delimiter (`true`: `<<-`, tabs stripped).
    Delimiter(bool),
}

#[derive(Default)]
struct WordBuf {
    text: String,
    dynamic: bool,
    started: bool,
    tilde: bool,
}

struct Lexer {
    cmds: Vec<Cmd>,
    cur: WordBuf,
    mode: Mode,
    heredocs: Vec<(usize, String, bool)>,
    /// Shell variables with a known literal value.
    vars: HashMap<String, String>,
    /// `vars` as it was at each open `(`, restored at the matching `)`.
    var_stack: Vec<HashMap<String, String>>,
    /// Separators seen since the previous command, `&&` / `|` / `;` ...
    before: String,
    /// Open `for` / `while` / `if` / `case` blocks.
    depth: usize,
}

impl Lexer {
    fn new() -> Self {
        Lexer {
            cmds: vec![Cmd::default()],
            cur: WordBuf::default(),
            mode: Mode::Normal,
            heredocs: Vec::new(),
            vars: HashMap::new(),
            var_stack: Vec::new(),
            before: String::new(),
            depth: 0,
        }
    }

    fn flush(&mut self) {
        if !self.cur.started {
            return;
        }
        let buf = std::mem::take(&mut self.cur);
        let mut text = buf.text;
        let mut dynamic = buf.dynamic;
        if buf.tilde && !dynamic {
            if text == "~" {
                text = home_string();
            } else if let Some(rest) = text.strip_prefix("~/") {
                text = format!("{}/{rest}", home_string());
            } else {
                // `~user/...` names another user's home: not resolvable here.
                dynamic = true;
            }
        }
        let word = Word { text, dynamic };
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.last().words.push(word),
            Mode::Target => self.last().redirects.push(word),
            Mode::Ignore => {}
            Mode::Delimiter(strip) => {
                let idx = self.cmds.len() - 1;
                self.heredocs.push((idx, word.text, strip));
            }
        }
    }

    fn last(&mut self) -> &mut Cmd {
        self.cmds.last_mut().expect("lexer always holds a command")
    }

    /// End the current simple command (`;`, `&&`, `|`, newline).
    fn end_cmd(&mut self, sep: &str) {
        self.flush();
        self.mode = Mode::Normal;
        if self.cmds.last().is_some_and(Cmd::is_blank) {
            self.before.push_str(sep);
        } else {
            self.track_vars(sep);
            self.cmds.push(Cmd::default());
            self.before = sep.to_string();
        }
    }

    /// Update the known variables from the command that just ended. `sep` is
    /// the separator that ended it.
    fn track_vars(&mut self, sep: &str) {
        let words: Vec<Word> = self.last().words.clone();
        let first = words.first().map_or("", |w| w.text.as_str());
        if matches!(first, "done" | "fi" | "esac") {
            self.depth = self.depth.saturating_sub(1);
        }
        let exported = first == "export";
        let operands = if exported { &words[1..] } else { &words[..] };
        let pure = !operands.is_empty()
            && operands
                .iter()
                .all(|w| is_assignment(&w.text) || (exported && is_name(&w.text)));
        let carry = pure
            && self.depth == 0
            && !self.before.contains(['&', '|'])
            && matches!(sep, ";" | "\n" | "&&" | ")");
        match first {
            "eval" | "source" | "." => self.vars.clear(),
            "unset" | "read" | "declare" | "typeset" | "local" | "readonly" | "getopts"
            | "mapfile" | "readarray" | "printf" | "let" | "for" | "select" => {
                for w in &words[1..] {
                    self.vars
                        .remove(assigned_name(&w.text).unwrap_or(w.text.as_str()));
                }
            }
            _ => {}
        }
        for w in &words {
            let Some(name) = assigned_name(&w.text) else {
                continue;
            };
            let value = w.text[name.len()..].strip_prefix('=').unwrap_or("");
            let known = carry
                && !w.dynamic
                && is_assignment(&w.text)
                && !value.is_empty()
                && !value.starts_with('~')
                && !value.contains(['$', '`']);
            if known {
                self.vars.insert(name.to_string(), value.to_string());
            } else {
                self.vars.remove(name);
            }
        }
        if matches!(first, "for" | "while" | "until" | "if" | "case" | "select") {
            self.depth += 1;
        }
    }

    /// Put the value of a known variable into the word being read; an unknown
    /// one leaves `$NAME` in the text and marks the word dynamic.
    fn expand(&mut self, name: &str, quoted: bool) {
        self.cur.started = true;
        match self.vars.get(name) {
            Some(value) => {
                let splits = value
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '*' | '?' | '[' | '{' | '}'));
                if splits && !quoted {
                    self.cur.dynamic = true;
                }
                self.cur.text.push_str(value);
            }
            None => {
                self.cur.dynamic = true;
                self.cur.text.push('$');
                self.cur.text.push_str(name);
            }
        }
    }

    fn scope(&mut self, open: bool) {
        self.end_cmd(if open { "(" } else { ")" });
        if open {
            self.var_stack.push(self.vars.clone());
        } else if let Some(saved) = self.var_stack.pop() {
            self.vars = saved;
        }
        let cmd = self.last();
        cmd.open = open;
        cmd.close = !open;
        self.cmds.push(Cmd::default());
    }

    fn push(&mut self, ch: char) {
        self.cur.started = true;
        self.cur.text.push(ch);
    }

    fn mark_dynamic(&mut self, ch: char) {
        self.cur.dynamic = true;
        self.push(ch);
    }

    /// A word that is only digits, sitting right before `>` or `<`, names a
    /// file descriptor (`2>&1`), not an argument.
    fn drop_fd_prefix(&mut self) {
        let fd = self.cur.started
            && !self.cur.dynamic
            && !self.cur.text.is_empty()
            && self.cur.text.chars().all(|c| c.is_ascii_digit());
        if fd {
            self.cur = WordBuf::default();
        } else {
            self.flush();
        }
    }
}

/// `NAME` of a `NAME=value` or `NAME+=value` word.
fn assigned_name(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let name = name.strip_suffix('+').unwrap_or(name);
    is_name(name).then_some(name)
}

fn is_name(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with(|c: char| c.is_ascii_digit())
        && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `$NAME` or `${NAME}` at `at`: the name and how many chars it spans.
fn var_ref(chars: &[char], at: usize) -> Option<(String, usize)> {
    let name_char = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
    let braced = chars.get(at + 1) == Some(&'{');
    let start = at + if braced { 2 } else { 1 };
    let name: String = chars[start.min(chars.len())..]
        .iter()
        .take_while(|c| name_char(c))
        .collect();
    if !is_name(&name) {
        return None;
    }
    if braced {
        (chars.get(start + name.len()) == Some(&'}')).then(|| (name.clone(), 3 + name.len()))
    } else {
        Some((name.clone(), 1 + name.len()))
    }
}

fn home_string() -> String {
    dirs::home_dir()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn lex(src: &str) -> Vec<Cmd> {
    let chars: Vec<char> = src.chars().collect();
    let mut lx = Lexer::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        let var = if ch == '$' { var_ref(&chars, i) } else { None };
        match ch {
            ' ' | '\t' | '\r' => lx.flush(),
            '\n' => {
                lx.end_cmd("\n");
                if !lx.heredocs.is_empty() {
                    i = read_heredoc_bodies(&chars, i + 1, &mut lx);
                    continue;
                }
            }
            ';' => lx.end_cmd(";"),
            '|' if next == Some('|') => {
                lx.end_cmd("||");
                i += 1;
            }
            '|' => lx.end_cmd("|"),
            '&' if next == Some('>') => {
                lx.flush();
                i += 2;
                if chars.get(i) == Some(&'>') {
                    i += 1;
                }
                lx.mode = Mode::Target;
                continue;
            }
            '&' if next == Some('&') => {
                lx.end_cmd("&&");
                i += 1;
            }
            '&' => lx.end_cmd("&"),
            '(' => lx.scope(true),
            ')' => lx.scope(false),
            '>' => {
                lx.drop_fd_prefix();
                i += 1;
                if chars.get(i) == Some(&'>') || chars.get(i) == Some(&'|') {
                    i += 1;
                }
                lx.mode = if chars.get(i) == Some(&'&') {
                    i += 1;
                    Mode::Ignore
                } else if chars.get(i) == Some(&'(') {
                    Mode::Normal
                } else {
                    Mode::Target
                };
                continue;
            }
            '<' => {
                lx.drop_fd_prefix();
                i += 1;
                if chars.get(i) == Some(&'<') {
                    i += 1;
                    if chars.get(i) == Some(&'<') {
                        i += 1;
                        lx.mode = Mode::Ignore;
                    } else if chars.get(i) == Some(&'-') {
                        i += 1;
                        lx.mode = Mode::Delimiter(true);
                    } else {
                        lx.mode = Mode::Delimiter(false);
                    }
                } else if chars.get(i) == Some(&'(') {
                    lx.mode = Mode::Normal;
                } else {
                    lx.mode = Mode::Ignore;
                }
                continue;
            }
            '#' if !lx.cur.started => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\\' => match next {
                Some('\n') => i += 1,
                Some(other) => {
                    lx.push(other);
                    i += 1;
                }
                None => {}
            },
            '\'' => {
                lx.cur.started = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    lx.cur.text.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                lx.cur.started = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    match chars[i] {
                        '\\' if matches!(chars.get(i + 1), Some('"' | '\\' | '$' | '`')) => {
                            i += 1;
                            lx.cur.text.push(chars[i]);
                        }
                        '$' if var_ref(&chars, i).is_some() => {
                            let (name, len) = var_ref(&chars, i).expect("checked");
                            lx.expand(&name, true);
                            i += len;
                            continue;
                        }
                        '$' | '`' => {
                            lx.cur.dynamic = true;
                            lx.cur.text.push(chars[i]);
                        }
                        other => lx.cur.text.push(other),
                    }
                    i += 1;
                }
            }
            '`' => {
                lx.cur.dynamic = true;
                lx.cur.started = true;
                i += 1;
                while i < chars.len() && chars[i] != '`' {
                    i += 1;
                }
            }
            '$' if next == Some('(') && chars.get(i + 2) == Some(&'(') => {
                // `$(( ... ))` is arithmetic; its `>` is a comparison, not a redirect.
                lx.mark_dynamic(ch);
                i += 3;
                while i < chars.len() && !(chars[i] == ')' && chars.get(i + 1) == Some(&')')) {
                    i += 1;
                }
                i += 1;
            }
            '$' if var.is_some() => {
                let (name, len) = var.expect("checked");
                lx.expand(&name, false);
                i += len;
                continue;
            }
            '$' | '*' | '?' | '[' | '{' | '}' => lx.mark_dynamic(ch),
            '~' if !lx.cur.started => {
                lx.cur.tilde = true;
                lx.push(ch);
            }
            other => lx.push(other),
        }
        i += 1;
    }
    lx.flush();
    lx.cmds
}

/// Read the bodies of the heredocs opened on the line that just ended, from
/// `start`. Each goes to the command that opened it. Returns the index of the
/// first char after the last delimiter line.
fn read_heredoc_bodies(chars: &[char], start: usize, lx: &mut Lexer) -> usize {
    let mut i = start;
    for (idx, delim, strip) in std::mem::take(&mut lx.heredocs) {
        let mut body = String::new();
        while i < chars.len() {
            let end = chars[i..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(chars.len(), |p| i + p);
            let line: String = chars[i..end].iter().collect();
            i = (end + 1).min(chars.len());
            let check = if strip {
                line.trim_start_matches('\t')
            } else {
                line.as_str()
            };
            if check == delim {
                break;
            }
            body.push_str(&line);
            body.push('\n');
        }
        if let Some(cmd) = lx.cmds.get_mut(idx) {
            cmd.heredoc = Some(body);
        }
    }
    i
}

// ─── command reading ───

fn collect(src: &str, base: Option<PathBuf>, depth: usize, out: &mut Vec<PathBuf>) {
    let cmds = lex(src);
    let mut cwd = base;
    let mut stack: Vec<Option<PathBuf>> = Vec::new();
    for cmd in &cmds {
        if cmd.open {
            stack.push(cwd.clone());
            continue;
        }
        if cmd.close {
            if let Some(saved) = stack.pop() {
                cwd = saved;
            }
            continue;
        }
        for target in &cmd.redirects {
            add(&target.text, target.dynamic, cwd.as_deref(), out);
        }
        let Some(at) = command_index(&cmd.words) else {
            continue;
        };
        let name = base_name(&cmd.words[at].text);
        let args = &cmd.words[at + 1..];
        match name {
            "cd" => cwd = change_dir(args, cwd.as_deref()),
            "sed" => {
                for w in sed_files(args) {
                    add(&w.text, w.dynamic, cwd.as_deref(), out);
                }
            }
            "perl" => {
                for w in perl_files(args) {
                    add(&w.text, w.dynamic, cwd.as_deref(), out);
                }
            }
            "tee" => {
                for w in args.iter().filter(|w| !w.text.starts_with('-')) {
                    add(&w.text, w.dynamic, cwd.as_deref(), out);
                }
            }
            "sh" | "bash" | "zsh" if depth < MAX_SHELL_DEPTH => {
                if let Some(inner) = shell_command_string(args) {
                    collect(inner, cwd.clone(), depth + 1, out);
                }
            }
            n if is_python(n) => {
                let mut sources: Vec<&str> = Vec::new();
                if let Some(code) = flag_value(args, "-c") {
                    sources.push(code);
                }
                if let Some(body) = cmd.heredoc.as_deref() {
                    sources.push(body);
                }
                for source in sources {
                    for lit in python_writes(source) {
                        add(&lit, false, cwd.as_deref(), out);
                    }
                }
            }
            _ => {}
        }
    }
}

fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn is_python(name: &str) -> bool {
    name.strip_prefix("python")
        .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Index of the word that names the command: past `FOO=bar`, shell keywords
/// and wrappers (`env`, `nice -n 10`, `uv run`).
fn command_index(words: &[Word]) -> Option<usize> {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].text.as_str();
        match w {
            "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "time" | "exec"
            | "command" | "sudo" | "nohup" | "env" | "{" | "}" => i += 1,
            "nice" | "caffeinate" | "timeout" => {
                i += 1;
                while words.get(i).is_some_and(|n| {
                    n.text.starts_with('-') || n.text.chars().all(|c| c.is_ascii_digit())
                }) {
                    i += 1;
                }
            }
            "uv" | "poetry" | "pipenv" if words.get(i + 1).is_some_and(|n| n.text == "run") => {
                i += 2;
            }
            _ if is_assignment(w) => i += 1,
            _ => return Some(i),
        }
    }
    None
}

/// The word after `flag`.
fn flag_value<'a>(args: &'a [Word], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|w| w.text == flag)?;
    args.get(at + 1).map(|w| w.text.as_str())
}

/// The command string of `bash -c '...'`, also behind a cluster such as `-lc`.
fn shell_command_string(args: &[Word]) -> Option<&str> {
    let at = args.iter().position(|w| {
        let t = w.text.as_str();
        t.len() >= 2
            && t.starts_with('-')
            && !t.starts_with("--")
            && t.ends_with('c')
            && t.chars().skip(1).all(|c| c.is_ascii_alphabetic())
    })?;
    args.get(at + 1).map(|w| w.text.as_str())
}

fn change_dir(args: &[Word], cwd: Option<&Path>) -> Option<PathBuf> {
    let targets: Vec<&Word> = args.iter().filter(|w| w.text != "--").collect();
    let [target] = targets.as_slice() else {
        return None;
    };
    if target.dynamic || target.text.is_empty() || target.text == "-" {
        return None;
    }
    resolve(&target.text, cwd)
}

/// File operands of `sed -i`; empty when the call is not in place.
fn sed_files(args: &[Word]) -> Vec<&Word> {
    let mut in_place = false;
    let mut script_flag = false;
    let mut positional: Vec<&Word> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].text.as_str();
        i += 1;
        if a == "--" {
            positional.extend(args[i..].iter());
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            match long.split('=').next().unwrap_or("") {
                "in-place" => in_place = true,
                "expression" | "file" => {
                    script_flag = true;
                    if !long.contains('=') {
                        i += 1;
                    }
                }
                _ => {}
            }
            continue;
        }
        if a.len() > 1 && a.starts_with('-') {
            for (at, flag) in a.char_indices().skip(1) {
                match flag {
                    'i' => {
                        in_place = true;
                        // BSD form: `-i ''` takes the empty suffix as its own word.
                        if at + 1 == a.len() && args.get(i).is_some_and(|n| n.text.is_empty()) {
                            i += 1;
                        }
                        break;
                    }
                    'e' | 'f' => {
                        script_flag = true;
                        if at + 1 == a.len() {
                            i += 1;
                        }
                        break;
                    }
                    _ => {}
                }
            }
            continue;
        }
        positional.push(&args[i - 1]);
    }
    if !in_place {
        return Vec::new();
    }
    if !script_flag && !positional.is_empty() {
        positional.remove(0);
    }
    positional
}

/// File operands of `perl -i` / `-pi`; empty when the call is not in place.
fn perl_files(args: &[Word]) -> Vec<&Word> {
    let mut in_place = false;
    let mut script_flag = false;
    let mut positional: Vec<&Word> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].text.as_str();
        i += 1;
        if a == "--" {
            positional.extend(args[i..].iter());
            break;
        }
        if a.len() > 1 && a.starts_with('-') {
            for (at, flag) in a.char_indices().skip(1) {
                match flag {
                    'i' => {
                        in_place = true;
                        break;
                    }
                    'e' | 'E' => {
                        script_flag = true;
                        if at + 1 == a.len() {
                            i += 1;
                        }
                        break;
                    }
                    'I' | 'M' | 'm' => break,
                    _ => {}
                }
            }
            continue;
        }
        positional.push(&args[i - 1]);
    }
    if !in_place {
        return Vec::new();
    }
    if !script_flag && !positional.is_empty() {
        positional.remove(0);
    }
    positional
}

// ─── Python ───

static PY_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\bopen\(\s*(?:'([^'\n]+)'|"([^"\n]+)"|([A-Za-z_]\w*))\s*,\s*(?:mode\s*=\s*)?['"]([rwaxbt+]{1,4})['"]"#,
    )
    .expect("static regex")
});
static PY_PATH_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\bPath\(\s*(?:'([^'\n]+)'|"([^"\n]+)"|([A-Za-z_]\w*))\s*\)\s*\.\s*write_(?:text|bytes)\("#,
    )
    .expect("static regex")
});
static PY_NAME_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Za-z_]\w*)\s*\.\s*write_(?:text|bytes)\(").expect("static regex")
});
static PY_ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)(?:^|;)[ \t]*([A-Za-z_]\w*)[ \t]*([-+*/|%@&^]?)=[ \t]*([^=;\n#][^;\n#]*)?")
        .expect("static regex")
});
static PY_LITERAL_RHS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(?:(?:pathlib\.)?Path\(\s*)?(?:'([^'\n]*)'|"([^"\n]*)")\s*\)?\s*$"#)
        .expect("static regex")
});
static PY_FOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bfor\s+([A-Za-z_]\w*)\s+in\s*(\[[^\]\n]*\]|\([^)\n]*\))?").expect("static regex")
});
static PY_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"'([^'\n]*)'|"([^"\n]*)""#).expect("static regex"));

fn writes_mode(mode: &str) -> bool {
    mode.contains(['w', 'a', 'x', '+'])
}

/// A quoted `[slug]` is a real file name (Next.js routes); `$`, braces, `%`,
/// `*` and `?` may be expanded or formatted into something else, so they are skipped.
fn literal_path(text: &str) -> bool {
    !text.is_empty() && !text.contains(['$', '{', '}', '%', '*', '?', '\n', '\0'])
}

/// Literal paths a Python script writes.
fn python_writes(source: &str) -> Vec<String> {
    if !(source.contains("open(") || source.contains("write_")) {
        return Vec::new();
    }
    let mut literals: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut direct = |caps: &regex::Captures| {
        if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
            literals.push(m.as_str().to_string());
            None
        } else {
            caps.get(3).map(|m| m.as_str().to_string())
        }
    };
    for caps in PY_OPEN.captures_iter(source) {
        if writes_mode(&caps[4]) {
            names.extend(direct(&caps));
        }
    }
    for caps in PY_PATH_WRITE.captures_iter(source) {
        names.extend(direct(&caps));
    }
    for caps in PY_NAME_WRITE.captures_iter(source) {
        names.push(caps[1].to_string());
    }
    names.sort();
    names.dedup();
    for name in names {
        literals.extend(literal_values(source, &name));
    }
    literals.retain(|l| literal_path(l));
    literals
}

/// The literals a name can hold, when every assignment and loop over it is a
/// plain literal; empty when any one is computed, since the written value is
/// then unknown.
fn literal_values(source: &str, name: &str) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for caps in PY_ASSIGN.captures_iter(source) {
        if &caps[1] != name {
            continue;
        }
        let rhs = caps.get(3).map_or("", |m| m.as_str().trim());
        let literal = caps[2]
            .is_empty()
            .then(|| PY_LITERAL_RHS.captures(rhs))
            .flatten();
        match literal.and_then(|c| c.get(1).or_else(|| c.get(2))) {
            Some(m) => values.push(m.as_str().to_string()),
            None => return Vec::new(),
        }
    }
    for caps in PY_FOR.captures_iter(source) {
        if &caps[1] != name {
            continue;
        }
        let Some(list) = caps.get(2) else {
            return Vec::new();
        };
        let inner = &list.as_str()[1..list.as_str().len() - 1];
        let rest = PY_STRING.replace_all(inner, "");
        if !rest.chars().all(|c| c == ',' || c.is_whitespace()) {
            return Vec::new();
        }
        for s in PY_STRING.captures_iter(inner) {
            if let Some(m) = s.get(1).or_else(|| s.get(2)) {
                values.push(m.as_str().to_string());
            }
        }
    }
    values
}

// ─── paths ───

fn add(text: &str, dynamic: bool, cwd: Option<&Path>, out: &mut Vec<PathBuf>) {
    if dynamic || !literal_path(text) {
        return;
    }
    let Some(path) = resolve(text, cwd) else {
        return;
    };
    if path.starts_with("/dev") || path.is_dir() || out.contains(&path) {
        return;
    }
    out.push(path);
}

/// `text` against `cwd`, with `.` and `..` folded away and no file access.
fn resolve(text: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let raw = Path::new(text);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd?.join(raw)
    };
    let mut path = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            other => path.push(other),
        }
    }
    path.is_absolute().then_some(path)
}
