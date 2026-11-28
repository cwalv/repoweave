//! A scenario's Today section as a test.
//!
//! `docs/scenarios/<name>.md` holds a scenario's intent, what an operator does
//! today with what rwv prints, the same intent in the surface it is wished to
//! have, and the gaps between them. Its Today section is one or more
//! `transcript` fenced blocks. A test of the same name drives the real binary
//! through those steps in a hermetic fixture, records each command with its
//! output and any non-zero exit, and holds the recording equal to the blocks:
//! a transcript that no longer says what rwv does fails here, so a Today
//! section cannot rot into fiction.
//!
//! The recording is normalized so it holds on any host: the fixture's root
//! reads `<sandbox>`, commit ids read `<sha>`, and a path a verb prints under
//! the host's temp directory reads `<tmp>`. A change a verb makes to its own
//! words is the drift this exists to catch; running the test with
//! `RWV_BLESS_SCENARIOS=1` rewrites the blocks from the recording, to be
//! reviewed as a diff.

use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Transcript {
    roots: Vec<(PathBuf, &'static str)>,
    text: String,
    path: Option<std::ffi::OsString>,
    env: Vec<(&'static str, &'static str)>,
}

impl Transcript {
    /// A recording in which `root` reads `<sandbox>`.
    pub fn new(root: &Path) -> Self {
        let mut roots = Vec::new();
        for form in [
            repoweave::path_spelling::resolve(root).ok(),
            Some(root.to_path_buf()),
        ]
        .into_iter()
        .flatten()
        {
            roots.push((form, "<sandbox>"));
        }
        Self {
            roots,
            text: String::new(),
            path: None,
            env: Vec::new(),
        }
    }

    /// Also read `root` as `name` (a second fixture directory).
    pub fn also(mut self, root: &Path, name: &'static str) -> Self {
        for form in [
            repoweave::path_spelling::resolve(root).ok(),
            Some(root.to_path_buf()),
        ]
        .into_iter()
        .flatten()
        {
            self.roots.push((form, name));
        }
        self
    }

    /// Run every later command with `path` as its `PATH`: the host's tools.
    pub fn with_path(&mut self, path: std::ffi::OsString) {
        self.path = Some(path);
    }

    /// Run every later `rwv` with `key` set to `value`.
    pub fn with_env(&mut self, key: &'static str, value: &'static str) {
        self.env.push((key, value));
    }

    /// Record a line the operator does by hand: a comment in the transcript.
    pub fn note(&mut self, line: &str) {
        self.text.push_str(&format!("# {line}\n"));
    }

    /// Run `rwv <args>` in `dir`, as the operator typed it in `dir`.
    pub fn rwv(&mut self, dir: &Path, args: &[&str]) -> std::process::Output {
        let mut cmd: Command = crate::common::rwv_std();
        cmd.args(args).current_dir(dir).env("NO_COLOR", "1");
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        cmd.envs(self.env.iter().copied());
        self.record(format!("rwv {}", shell_words(args)), dir, cmd)
    }

    /// Run `git <args>` in `dir`.
    pub fn git(&mut self, dir: &Path, args: &[&str]) -> std::process::Output {
        let mut cmd = crate::common::git();
        cmd.args(args).current_dir(dir);
        self.record(format!("git {}", shell_words(args)), dir, cmd)
    }

    /// Every command a transcript records runs with line endings pinned
    /// verbatim, so the config of the host running it cannot change what it
    /// prints.
    fn record(&mut self, shown: String, _dir: &Path, mut cmd: Command) -> std::process::Output {
        cmd.envs(crate::common::git_config_env(
            crate::common::LineEndings::Verbatim.settings(),
        ));
        let out = cmd.output().expect("the command runs");
        let shown = self.normalized(&shown);
        self.text.push_str(&format!("$ {shown}\n"));
        let mut body = String::new();
        body.push_str(&String::from_utf8_lossy(&out.stdout));
        body.push_str(&String::from_utf8_lossy(&out.stderr));
        let body = self.normalized(&body);
        for line in body.lines() {
            self.text.push_str(line.trim_end());
            self.text.push('\n');
        }
        if let Some(code) = out.status.code().filter(|code| *code != 0) {
            self.text.push_str(&format!("[exit {code}]\n"));
        }
        out
    }

    fn normalized(&self, text: &str) -> String {
        let tmp = std::env::temp_dir();
        let tmp_forms = [repoweave::path_spelling::resolve(&tmp).ok(), Some(tmp)];
        let mut spellings: Vec<(String, &'static str)> = self
            .roots
            .iter()
            .map(|(root, name)| (root.as_path(), *name))
            .chain(
                tmp_forms
                    .iter()
                    .flatten()
                    .map(|form| (form.as_path(), "<tmp>")),
            )
            .flat_map(|(path, name)| {
                let wire = repoweave::path_spelling::wire_path(path);
                let in_a_url = (!wire.starts_with('/')).then(|| (format!("/{wire}"), name));
                [
                    Some((path.display().to_string(), name)),
                    in_a_url,
                    Some((wire, name)),
                ]
            })
            .flatten()
            .collect();
        spellings.sort_by_key(|(spelling, _)| std::cmp::Reverse(spelling.len()));
        let mut text = text.to_owned();
        for (spelling, name) in &spellings {
            text = text.replace(spelling.as_str(), name);
        }
        if cfg!(windows) {
            let mut names: Vec<&str> = spellings.iter().map(|(_, name)| *name).collect();
            names.dedup();
            text = separators_after(&text, &names);
        }
        vcs_words_hidden(&placement_counts_hidden(&ages_hidden(&shas_hidden(
            &scratch_names_hidden(&text),
        ))))
    }

    /// Hold the recording equal to the `transcript` blocks of `file`'s Today
    /// section, or rewrite them where `RWV_BLESS_SCENARIOS=1`.
    pub fn matches_today_of(&self, file: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
        let doc = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let (start, end) = today_block(&doc)
            .unwrap_or_else(|| panic!("{file} has no `transcript` block under `## Today`"));
        let recorded = self.text.clone();
        if std::env::var_os("RWV_BLESS_SCENARIOS").is_some() {
            let mut blessed = String::new();
            blessed.push_str(&doc[..start]);
            blessed.push_str(&recorded);
            blessed.push_str(&doc[end..]);
            std::fs::write(&path, blessed).unwrap();
            return;
        }
        let held = &doc[start..end];
        assert_eq!(
            held, recorded,
            "{file}: its Today transcript no longer says what rwv does.\n\
             Review the difference, then run with RWV_BLESS_SCENARIOS=1 to rewrite it."
        );
    }
}

/// The byte range of the text inside the first ```transcript fence under
/// `## Today`.
fn today_block(doc: &str) -> Option<(usize, usize)> {
    let today = doc.find("\n## Today\n")? + 1;
    let fence = "```transcript\n";
    let open = today + doc[today..].find(fence)? + fence.len();
    let close = open + doc[open..].find("```\n")?;
    Some((open, close))
}

/// Seven to forty hex digits standing alone: a commit id.
fn shas_hidden(text: &str) -> String {
    let bytes: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                j += 1;
            }
            let standalone = j == bytes.len() || !bytes[j].is_ascii_alphanumeric();
            let run = j - i;
            let has_digit = bytes[i..j].iter().any(char::is_ascii_digit);
            if standalone && (7..=40).contains(&run) && has_digit {
                out.push_str("<sha>");
                i = j;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// `args` as an operator would type them: a word with a space is quoted.
fn shell_words(args: &[&str]) -> String {
    args.iter()
        .map(|word| {
            if word.contains(' ') {
                format!("'{word}'")
            } else {
                (*word).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A scratch directory's random name: `.tmp` and six letters or digits.
fn scratch_names_hidden(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(".tmp") {
        out.push_str(&rest[..at + 4]);
        let tail = &rest[at + 4..];
        let name: String = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if name.len() == 6 {
            out.push_str("<id>");
            rest = &tail[6..];
        } else {
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// `1 reflinked, 0 hardlinked, 0 written`: how a checkout's files were placed
/// depends on what the filesystem under the sandbox supports, so a transcript
/// holds the mode-independent `<placed>` instead.
pub fn placement_counts_hidden(text: &str) -> String {
    const PARTS: [&str; 3] = [" reflinked, ", " hardlinked, ", " written"];
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        let mut j = i;
        let mut matched = true;
        for part in PARTS {
            let digits = bytes[j..].iter().take_while(|b| b.is_ascii_digit()).count();
            let after = j + digits;
            if digits == 0 || !text[after..].starts_with(part) {
                matched = false;
                break;
            }
            j = after + part.len();
        }
        if matched {
            out.push_str("<placed>");
            i = j;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// `started 2s ago`: a duration since a moment, which differs on every run.
fn ages_hidden(text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || !chars[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let unit = chars.get(j).copied();
            let tail: String = chars
                .get(j + 1..chars.len().min(j + 6))
                .unwrap_or_default()
                .iter()
                .collect();
            if matches!(unit, Some('s' | 'm' | 'h')) && tail.starts_with(" ago") {
                out.push_str("<age>");
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `text` with each `\` in a path that begins at one of `names` read as `/`,
/// the separator the transcripts are recorded with.
fn separators_after(text: &str, names: &[&str]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, name)) = names
        .iter()
        .filter_map(|name| rest.find(name).map(|at| (at, *name)))
        .min_by_key(|(at, _)| *at)
    {
        out.push_str(&rest[..at + name.len()]);
        rest = &rest[at + name.len()..];
        let end = rest
            .find(|c: char| c.is_whitespace() || "'\"`)".contains(c))
            .unwrap_or(rest.len());
        out.push_str(&rest[..end].replace('\\', "/"));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// `text` with what the VCS said of a failed action read as `<vcs said>`: its
/// words differ between its releases and platforms, and rwv quotes them.
fn vcs_words_hidden(text: &str) -> String {
    const FAILED: &str = "`) failed: ";
    text.lines()
        .map(|line| match line.find(FAILED) {
            Some(at) => format!("{}<vcs said>", &line[..at + FAILED.len()]),
            None => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if text.ends_with('\n') { "\n" } else { "" }
}
