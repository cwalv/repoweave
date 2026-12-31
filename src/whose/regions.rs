//! What is asked before the integrations write their parts of the files a
//! person edits too.

use super::change::{Change, PathAt, Region, RegionAt, RegionDeed, RootAt, Words};
use super::facts::{Digest, Facts, Folder, PathTexts, Text, TextKind, Texts, Written};
use super::facts::{Parts, Staged, Versions};
use super::parts::ProjectFiles;
use super::pins::doubts;
use super::readers::texts;
use super::{judge, weave, Hold, Verdict};
use crate::manifest::RepoPath;
use crate::owned_state::{own_texts, own_texts_asked, OwnTexts};
use crate::plan::snapshot::{Asked, Seen};
use crate::plan::FileAt;
use crate::tree_path::TreePath;
use crate::vcs::{Vcs, VcsErrorKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A part of rwv's that stays as it stands, for a person changed it or nobody
/// can say that none did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PartLeft {
    pub(crate) at: RegionAt,
    why: Why,
    /// The members it would name and doesn't.
    not_in_it: Vec<RepoPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Why {
    Changed(LinesApart),
    NoNotes(LinesApart),
    NobodyCanSay(String),
}

impl PartLeft {
    pub(crate) fn integration(&self) -> &str {
        match &self.at.region {
            Region::Managed(integration) => integration,
            Region::Pin(member) => member.as_str(),
        }
    }

    pub(crate) fn path(&self) -> &TreePath {
        &self.at.file.path
    }

    /// Left for nothing is noted of what rwv last wrote there.
    pub(crate) fn is_for_no_notes(&self) -> bool {
        matches!(self.why, Why::NoNotes(_))
    }

    /// What follows from it, and what to do.
    pub(crate) fn says(&self, workspace: &Path) -> String {
        let part = format!("rwv's part of {}", self.path());
        let members: Vec<String> = self.not_in_it.iter().map(|m| format!("`{m}`")).collect();
        let stands = match members.as_slice() {
            [] => format!("{part} is left as it stands"),
            [one] => format!("{one} isn't in {part}"),
            more => format!("{} aren't in {part}", more.join(", ")),
        };
        let write = crate::workspace::rwv_line(workspace, "doctor --fix");
        match &self.why {
            Why::Changed(lines) => format!(
                "{stands}, because of a change of yours there{lines}; take it out of that part, \
                 then run `{write}`"
            ),
            Why::NoNotes(lines) => format!(
                "{stands}, for rwv has no notes of what it last wrote there, and nobody can say \
                 whether you changed something{lines}; take out what isn't rwv's, or commit {} \
                 as it is, then run `{write}`",
                self.path()
            ),
            Why::NobodyCanSay(why) => {
                format!("{stands}, for nobody can say whether you changed something there: {why}")
            }
        }
    }
}

/// How a file differs from every text rwv has or would give it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LinesApart {
    /// By number, with what of the line no such text has.
    theirs: Vec<(usize, String)>,
    /// In every such text, and not in the file.
    gone: Vec<String>,
}

impl LinesApart {
    pub(crate) fn of(stands: &str, rwvs: &[&str]) -> Self {
        let bare = |line: &str| line.trim().trim_end_matches(',').to_owned();
        let lines = |text: &str| text.lines().map(bare).collect::<BTreeSet<_>>();
        let known: Vec<BTreeSet<String>> = rwvs.iter().map(|text| lines(text)).collect();
        let is_known = |line: &String| line.is_empty() || known.iter().any(|k| k.contains(line));
        let words: BTreeSet<&str> = rwvs.iter().flat_map(|text| quoted_in(text)).collect();
        let theirs = stands.lines().enumerate().filter_map(|(at, line)| {
            let line = Some(bare(line)).filter(|line| !is_known(line))?;
            let own = quoted_in(&line).filter(|word| !words.contains(word));
            let own: Vec<String> = own.map(|word| format!("`{word}`")).collect();
            let what = match own.is_empty() {
                true => format!("`{line}`"),
                false => own.join(", "),
            };
            Some((at + 1, what))
        });
        let has = lines(stands);
        let of_all = known.first().into_iter().flatten();
        let of_all = of_all.filter(|line| known.iter().all(|k| k.contains(*line)));
        Self {
            theirs: theirs.collect(),
            gone: of_all
                .filter(|line| !has.contains(*line))
                .cloned()
                .collect(),
        }
    }
}

impl std::fmt::Display for LinesApart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut said: Vec<String> = self
            .theirs
            .iter()
            .map(|(at, what)| format!("line {at} ({what})"))
            .collect();
        if said.is_empty() {
            said = self
                .gone
                .iter()
                .map(|line| format!("`{line}` is gone"))
                .collect();
        }
        match said.is_empty() {
            true => Ok(()),
            false => write!(f, ": {}", said.join(", ")),
        }
    }
}

/// What stands between two double quotes on one line.
fn quoted_in(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .flat_map(|line| line.split('"').skip(1).step_by(2))
}

fn names(text: &str, member: &RepoPath) -> bool {
    let is_part_of_a_word = |c: char| c.is_alphanumeric() || "-_.".contains(c);
    text.match_indices(member.as_str()).any(|(at, found)| {
        let after = text[at + found.len()..].chars().next();
        !after.is_some_and(is_part_of_a_word)
    })
}

/// The parts of the files the integrations would write that aren't as rwv last
/// wrote them, nor as they would be written or are committed.
#[derive(Debug, Default)]
pub(crate) struct Changed {
    pub(crate) left: Vec<PartLeft>,
    /// Nobody but the person who marked them as rwv's ever wrote them: kept,
    /// and then written.
    pub(crate) handed_over: Vec<RegionAt>,
}

/// Those of the files that have a text of their own: rwv writes to no other.
pub(crate) fn changed(
    asked: &Asked,
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
) -> anyhow::Result<Changed> {
    let noted = own_texts_asked(asked, &files.at().0)?;
    let mut with_text = BTreeSet::new();
    // Each file, though its part be as noted: who takes the text only after this is
    // then given the one that was judged.
    for path in files.with_parts() {
        let file = PathAt::new(files.at(), TreePath::of_text(path));
        if matches!(asked.text(&FileAt::InCheckout(file.clone())), Seen::Is(_)) {
            with_text.insert(file);
        }
    }
    if asked.lacks_any() {
        return Ok(Changed::default());
    }
    changed_among(vcs, files, root, noted, &|file| with_text.contains(file))
}

/// The parts of the files in `texts`, which are to get those, that somebody changed
/// since rwv last wrote them.
pub(crate) fn changed_in(
    asked: &Asked,
    files: &ProjectFiles<'_>,
    texts: &BTreeMap<String, Option<Vec<u8>>>,
) -> anyhow::Result<Vec<PartLeft>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let noted = own_texts_asked(asked, &files.at().0)?.regions;
    let mut changed = Vec::new();
    for (of, stands) in files.standing()? {
        let Written::Region(at) = of else { continue };
        let (Region::Managed(integration), Some(path)) = (&at.region, at.file.path.as_text())
        else {
            continue;
        };
        let last = noted
            .get(path)
            .and_then(|of_file| of_file.get(integration)?.as_ref());
        let (Some(text), Some(last)) = (texts.get(path), last) else {
            continue;
        };
        if Digest::recorded(last) != stands {
            let will_be = String::from_utf8_lossy(text.as_deref().unwrap_or_default());
            let [text, ..] = files.texts_of(path)?;
            let lines = LinesApart::of(&text.unwrap_or_default(), &[&will_be]);
            changed.push(PartLeft {
                why: Why::Changed(lines),
                not_in_it: Vec::new(),
                at,
            });
        }
    }
    Ok(changed)
}

/// [`changed`] for a verb that writes as it goes, and so has no plan that could
/// be made anew where somebody changes a file meanwhile.
pub(crate) fn changed_unplanned(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
) -> anyhow::Result<Changed> {
    changed_among(vcs, files, root, own_texts(&files.at().0)?, &|_| true)
}

fn changed_among(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
    noted: OwnTexts,
    is_judged: &dyn Fn(&PathAt) -> bool,
) -> anyhow::Result<Changed> {
    let mut parts = BTreeSet::new();
    let noted = noted.regions;
    let has_notes = crate::owned_state::ledger_path(&files.at().0).exists();
    for (of, stands) in files.standing()? {
        let Written::Region(at) = of else { continue };
        let Region::Managed(integration) = &at.region else {
            continue;
        };
        if !is_judged(&at.file) {
            continue;
        }
        let of_file = at.file.path.as_text().and_then(|path| noted.get(path));
        let last = of_file.and_then(|of_file| of_file.get(integration)?.as_ref());
        if last.map(Digest::recorded).as_ref() != Some(&stands) {
            parts.insert(at);
        }
    }
    if parts.is_empty() {
        return Ok(Changed::default());
    }
    let (at, folder) = (files.at(), Folder(files.at().0.clone()));
    let mut facts = Facts::default();
    let leads = weave::leads(&folder, &RootAt(root.to_path_buf()));
    facts.leads.take(folder, leads);
    let opened = vcs.open(&at.0).map_err(|e| e.kind());
    let is_repository = !matches!(opened, Err(VcsErrorKind::NotACheckout));
    let read = match is_repository {
        true => texts(vcs, at, None, &BTreeSet::new(), Some(files)),
        false => Ok(of_no_repository(files.standing()?)),
    };
    facts.texts.take(at.clone(), read);
    let mut changes = Vec::new();
    let mut words = Words::default();
    for region in parts {
        let Some(path) = region.file.path.as_text() else {
            continue;
        };
        if is_repository
            && has_notes
            && !noted.contains_key(path)
            && !files.has_committed_part(path)?
        {
            words.regions.insert(region.clone());
        }
        let of = Written::Region(region.clone());
        facts.would_write.take(of.clone(), files.would_write(&of));
        facts.last_wrote.take(of.clone(), files.last_wrote(&of));
        changes.push(Change::Region(region, RegionDeed::WritesOver));
    }
    let verdicts = judge(&facts, &changes, &words);
    let is_noted = |at: &RegionAt| {
        let of_file = at.file.path.as_text().and_then(|path| noted.get(path));
        let mut of_file = of_file.into_iter().flatten();
        !of_file.any(|(of, last)| last.is_none() && at.region == Region::Managed(of.clone()))
    };
    let mut changed = Changed::default();
    for (change, verdict) in changes.into_iter().zip(verdicts) {
        let Change::Region(at, _) = change else {
            continue;
        };
        let Some(path) = at.file.path.as_text() else {
            continue;
        };
        let texts = files.texts_of(path)?;
        let [stands, would, committed] = texts.map(|text| text.unwrap_or_default());
        let lines = || LinesApart::of(&stands, &[&would, &committed]);
        let why = match verdict {
            Verdict::Held { by, .. } if by.iter().any(|by| matches!(by, Hold::PlaceOf(_))) => {
                let why = "the project's folder leads to one of another workspace";
                Why::NobodyCanSay(why.to_owned())
            }
            Verdict::Held { .. } if has_notes => Why::Changed(lines()),
            Verdict::Unknown(unknown) if is_noted(&at) => Why::NobodyCanSay(doubts(&unknown)),
            Verdict::Held { .. } | Verdict::Unknown(_) => Why::NoNotes(lines()),
            Verdict::Keep { .. } if words.regions.contains(&at) => {
                changed.handed_over.push(at);
                continue;
            }
            _ => continue,
        };
        let members = files.members().filter(|member| {
            let is_named = |text: &str| names(text, member);
            is_named(&would) && !is_named(&stands)
        });
        changed.left.push(PartLeft {
            not_in_it: members.cloned().collect(),
            why,
            at,
        });
    }
    Ok(changed)
}

/// Nothing of a project that is no repository is committed.
pub(super) fn of_no_repository(standing: BTreeMap<Written, Digest>) -> Texts {
    let mut texts = BTreeMap::new();
    for (of, digest) in standing {
        let nothing = Versions {
            committed: None,
            staged: Staged::Nothing,
            file: None,
        };
        let text = Text {
            kind: TextKind::File,
            digest,
        };
        let stands = Versions {
            file: Some(text),
            ..nothing.clone()
        };
        let (path, versions) = match of {
            Written::File(at) => (at.path, Parts::Whole(stands)),
            Written::Region(at) => {
                let rwvs = BTreeMap::from([(at.region, stands)]);
                let split = Parts::Split {
                    rwvs,
                    rest: nothing,
                };
                (at.file.path, split)
            }
        };
        let compared = PathTexts::Compared {
            hidden: false,
            versions,
        };
        texts.insert(path, compared);
    }
    Texts::of_the_whole_checkout(texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RWVS: &str = "[workspace]\nmembers = [\n    \"a/one\",\n    \"a/two\",\n]\n";

    #[track_caller]
    fn said(stands: &str, rwvs: &[&str], expected: &str) {
        assert_eq!(LinesApart::of(stands, rwvs).to_string(), expected);
    }

    #[test]
    fn a_line_is_named_by_what_of_it_rwv_never_wrote() {
        let added = RWVS.replace("    \"a/two\",\n", "    \"a/two\",\n    \"mine\"\n");
        said(&added, &[RWVS], ": line 5 (`mine`)");
        said(&added.replace('\n', "\r\n"), &[RWVS], ": line 5 (`mine`)");
        let comment = RWVS.replace("[workspace]\n", "[workspace]\n# mine\n");
        said(&comment, &[RWVS], ": line 2 (`# mine`)");
        let one = "members = [\"a/one\", \"a/two\"]\n";
        let with_mine = "members = [\"a/one\", \"mine\", \"yours\"]\n";
        said(with_mine, &[one], ": line 1 (`mine`, `yours`)");
    }

    #[test]
    fn a_line_any_text_of_rwvs_has_is_nobody_elses() {
        let fewer = RWVS.replace("    \"a/two\",\n", "");
        said(RWVS, &[&fewer, RWVS], "");
        said(&RWVS.replace("\"a/two\",", "\"a/two\""), &[RWVS], "");
    }

    #[test]
    fn a_line_taken_out_is_named_where_nothing_was_put_in() {
        let out = RWVS.replace("    \"a/two\",\n", "");
        said(&out, &[RWVS], ": `\"a/two\"` is gone");
        said(&out, &[RWVS, &out], "");
    }

    #[test]
    fn a_member_is_named_by_its_whole_path_alone() {
        let member = RepoPath::new("a/two").unwrap();
        for text in ["\"a/two\"", "./a/two", "path = \"../a/two/sub\""] {
            assert!(names(text, &member), "{text}");
        }
        for text in ["\"a/two-more\"", "a/twofold", ""] {
            assert!(!names(text, &member), "{text}");
        }
    }
}
