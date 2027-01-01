//! What a person reads of a sync: a line for each repo, and at the end what is
//! open and how to go on.

use super::dropped::Dropped;
use super::{Became, Goes, Seen};
use crate::manifest::{RepoPath, Role};
use crate::plan::snapshot::checkout_named;
use crate::vcs::{BackupName, CommitId, CommitInfo};
use crate::whose::change::{CheckoutAt, Thing};
use crate::works_out::{Asking, Asks, How, WorksOut};
use std::collections::BTreeMap;
use std::path::Path;

/// Whether it is done, or only shown.
#[derive(Clone, Copy)]
pub(super) struct Told {
    pub(super) is_done: bool,
}

/// How a branch comes to stand on another, `branch`.
pub(super) struct Way<'a> {
    pub(super) branch: &'a str,
    pub(super) onto: &'a CommitId,
    /// How many commits of its own it has there, and how many the other had
    /// already.
    pub(super) own: usize,
    pub(super) had: usize,
    pub(super) kept: Option<&'a BackupName>,
}

/// A branch's own commits, parents first, and what they ask.
#[derive(Default)]
pub(super) struct Own {
    pub(super) commits: Vec<CommitInfo>,
    pub(super) asks: Option<Box<dyn Asks>>,
    /// One of the project's lock comes on top.
    pub(super) and_the_lock: bool,
}

/// `words` as a sentence lists them.
pub(in crate::feature_sync) fn listed(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

pub(in crate::feature_sync) fn count(n: usize) -> String {
    let words = ["no", "one", "two", "three", "four", "five"];
    words
        .get(n)
        .map_or(n.to_string(), |word| (*word).to_owned())
}

impl Told {
    pub(super) fn moved(self, way: &Way<'_>) -> String {
        let commits = match way.own {
            1 => "its commit".to_owned(),
            n => format!("its {n} commits"),
        };
        let (at, moved) = match self.is_done {
            true => ("now at", "moved"),
            false => ("would be at", "would move"),
        };
        let onto = format!("{} ({})", way.branch, &way.onto.as_str()[..8]);
        let mut said = match way.own {
            0 => format!("{at} {onto}"),
            _ => format!("{commits} {moved} onto {onto}"),
        };
        said += &match (way.own, way.had) {
            (0, 0) if way.kept.is_some() => ", which was rewritten".to_owned(),
            (_, 0) => String::new(),
            (0, 1) => ", which has its commit already".to_owned(),
            (0, n) => format!(", which has its {n} commits already"),
            (_, n) => format!(", which has {} more already", count(n)),
        };
        if let Some(kept) = way.kept {
            said += &format!("; restore point {kept} keeps where it was");
        }
        said
    }

    /// A member whose folder was gone, on the `branch` that kept its commits.
    pub(super) fn brought_back_as_it_was(self, branch: &str) -> String {
        let be = if self.is_done { "" } else { "would be " };
        format!("{be}brought back {}", self.as_it_was(branch))
    }

    pub(super) fn as_it_was(self, branch: &str) -> String {
        let brings = if self.is_done {
            "brings"
        } else {
            "would bring"
        };
        format!("on branch {branch} as you left it; the next sync {brings} it up to date")
    }

    /// A member that no plan moves, now of the role `is`.
    pub(super) fn aligned(self, was: Option<Role>, is: Role, was_missing: bool) -> String {
        let (be, now) = match self.is_done {
            true => ("", "now"),
            false => ("would be ", "would be"),
        };
        let reads = |role: Role| !matches!(role, Role::Owned | Role::Fork);
        match was {
            None => format!("{be}new here"),
            Some(_) if was_missing => format!("{be}brought back: its folder was missing"),
            Some(was) if reads(was) == reads(is) => format!("{now} at the commit rwv.lock pins"),
            Some(_) if reads(is) => {
                format!("{now} a {is}: read-only, at the commit rwv.lock pins")
            }
            Some(_) => format!("{now} {is}: yours to change"),
        }
    }
}

impl Own {
    /// The place among them of the first that waits for an answer.
    pub(super) fn first(&self) -> Option<usize> {
        self.asks.as_ref()?.first(&self.commits)
    }

    /// The files whose answers went in just now.
    pub(super) fn answered(&self) -> Vec<&str> {
        let asks = self.asks.iter();
        asks.flat_map(|asks| asks.answered()).collect()
    }

    fn lines(&self, told: Told, kept: Option<&BackupName>) -> Vec<String> {
        let how = How {
            is_done: told.is_done,
            kept,
            and_the_lock: self.and_the_lock,
        };
        let asks = self.asks.iter();
        asks.flat_map(|asks| asks.lines(&self.commits, &how))
            .collect()
    }
}

impl Goes {
    pub(super) fn told(&self, told: Told) -> String {
        let way = Way {
            branch: &self.lands_on,
            onto: &self.onto,
            own: self.own.commits.len(),
            had: self.had,
            kept: match self.kept_for_answer {
                Some(_) => None,
                None => self.kept.as_ref().and_then(super::name_of),
            },
        };
        let mut lines = Vec::new();
        if way.own == 0 || self.is_newer {
            lines.push(told.moved(&way));
        } else if self.own.answered().is_empty() {
            lines.push(format!("nothing new on {}", self.lands_on));
        }
        let kept = self.kept_for_answer.as_ref().and_then(super::name_of);
        lines.extend(self.own.lines(told, kept));
        lines.extend(self.becomes.map(|role| match self.own.first() {
            Some(_) => format!("it becomes a {role} once that is answered"),
            None => format!("the next sync makes it a {role}"),
        }));
        lines.join("\n    ")
    }
}

impl Seen {
    /// A line for each repo, `rest` for those that no plan moved.
    pub(super) fn lines(&self, told: Told, rest: BTreeMap<RepoPath, String>) -> Vec<String> {
        let mut members = rest;
        for (member, became) in &self.members {
            let line = match became {
                Became::Stays(_) | Became::Pinned(_) if members.contains_key(member) => continue,
                Became::Stays(_) => "nothing new".to_owned(),
                Became::Pinned(pinned) => pinned.told(told),
                Became::Goes(goes) => goes.told(told),
                Became::Comes(comes) => comes.told(told, self.roles(member)),
                Became::Left { why, .. } => format!("left as it is: {why}"),
                Became::Waits(_) => crate::manifest_conflict::WAITS.to_owned(),
                Became::Dropped(dropped) => dropped.told(told),
            };
            members.insert(member.clone(), line);
        }
        let members = members.into_iter();
        let mut lines: Vec<_> = members
            .map(|(path, line)| {
                let stay = self.stay_in(&self.root.join(path.as_path()));
                let lines: Vec<_> = [format!("{path}: {line}")]
                    .into_iter()
                    .chain(stay)
                    .collect();
                lines.join("\n    ")
            })
            .collect();
        let project = [self.project.told(told)].into_iter();
        let project = project.chain(self.stay_in(&self.project.at.0));
        let project: Vec<_> = project.chain(self.asks.iter().cloned()).collect();
        lines.push(project.join("\n    "));
        lines
    }

    /// What the plan leaves in the repo at `dir`, or in a submodule of it.
    fn stay_in(&self, dir: &Path) -> Vec<String> {
        let dir = checkout_named(&CheckoutAt(dir.to_path_buf()));
        let stay = self.stays.iter().filter_map(|left| {
            let at = match &left.thing {
                Thing::Path(at) => at.as_told(),
                Thing::Checkout(at) => at.0.clone(),
                _ => return None,
            };
            let inside = at.strip_prefix(&dir.0).ok()?.components();
            let inside: Vec<_> = inside
                .map(|part| part.as_os_str().to_string_lossy())
                .collect();
            // Only what is shown and not done still lacks anything.
            let mut lack = self.of_submodules.iter();
            let why = match lack.find(|it| it.follows && it.at.0 == at) {
                Some(it) => format!("its commit {} would be fetched first", it.commit.short()),
                None => left.why.replace('\n', "\n    "),
            };
            Some(match inside.is_empty() {
                true => why,
                false => format!("`{}`: {why}", inside.join("/")),
            })
        });
        stay.collect()
    }

    /// What is open or left, and what to type.
    pub(super) fn last_lines(&self, root: &Path, by: &dyn WorksOut) -> String {
        let (mut asking, mut left) = (Vec::new(), Vec::new());
        // The folders of members the project no longer lists, and what removes each.
        let (mut stay, mut removes) = (Vec::new(), Vec::new());
        for (repo, became) in self.all() {
            let its = match became {
                Became::Stays(_) | Became::Pinned(_) | Became::Comes(_) | Became::Waits(_) => {
                    continue
                }
                Became::Dropped(dropped) => {
                    if let Dropped::Stays { removes: line, .. } = dropped {
                        stay.push(repo);
                        removes.extend(line.clone());
                    }
                    continue;
                }
                Became::Goes(goes) => &goes.own,
                Became::Left { own, .. } => {
                    left.push(repo.clone());
                    own
                }
            };
            asking.extend(its.asks.as_ref().map(|asks| (repo, its, asks)));
        }
        let asking = asking.iter().map(|(repo, own, asks)| Asking {
            repo,
            is_project: *repo == self.project.label,
            own: &own.commits,
            asks: &***asks,
        });
        let words = by.last_words(root, &asking.collect::<Vec<_>>(), &self.entries);
        let gap = if words.is_empty() { " " } else { "\n" };
        let mut said = format!("Synced.{words}");
        match left.len() {
            0 => {}
            1 => said += &format!("{gap}One repo is left as it was: {}.", left[0]),
            n => said += &format!("{gap}{n} repos are left as they were: {}.", listed(&left)),
        }
        if !stay.is_empty() {
            let (are, it) = match stay.len() {
                1 => ("One folder is".to_owned(), "it"),
                n => (format!("{n} folders are"), "them"),
            };
            said += &format!(
                "{gap}{are} left that the project no longer lists: {}. Once you need nothing from \
                 {it}:\n    {}",
                listed(&stay),
                removes.join("\n    ")
            );
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> CommitId {
        CommitId::parse(&format!("{n:040}")).unwrap()
    }

    #[test]
    fn how_a_branch_moved_says_what_the_other_had_already_and_what_is_kept() {
        let (onto, name) = (id(7), BackupName::new("w/kept"));
        let moved = |own, had, kept: bool| {
            let told = Told { is_done: true };
            let kept = kept.then_some(&name);
            told.moved(&Way {
                branch: "main",
                onto: &onto,
                own,
                had,
                kept,
            })
        };
        let keeps = "; restore point w/kept keeps where it was";
        for (way, said) in [
            (moved(0, 0, false), "now at main (00000000)".to_owned()),
            (
                moved(0, 0, true),
                format!("now at main (00000000), which was rewritten{keeps}"),
            ),
            (
                moved(0, 1, false),
                "now at main (00000000), which has its commit already".to_owned(),
            ),
            (
                moved(1, 0, true),
                format!("its commit moved onto main (00000000){keeps}"),
            ),
            (
                moved(2, 1, false),
                "its 2 commits moved onto main (00000000), which has one more already".to_owned(),
            ),
        ] {
            assert_eq!(way, said);
        }
    }
}
