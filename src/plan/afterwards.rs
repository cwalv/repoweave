//! What happens once a plan is written: the hooks that git runs after what the
//! plan does, a person's tools, then branches at remotes, or else the command's
//! own next step. Each act stands by itself, and none is ever taken back.

use super::clones::OfClone;
use super::{side, Change, Commit, LeadsTo};
use crate::address;
use crate::path_spelling::command_word;
use crate::vcs::{CommitId, RemoteHandle, Start};
use crate::whose::change::{CheckoutAt, RemoteBranchAt, StoreAt, Thing};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// An act with all it depends on, which is asked right before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Afterwards<C = CommitId> {
    pub act: Act<C>,
    pub only_if: Vec<Ground<C>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Act<C = CommitId> {
    pub does: Does<C>,
    /// What a person types to have it done where this run didn't.
    pub by_hand: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Does<C = CommitId> {
    Hook(Hook<C>),
    Tool(Tool),
    Remote(AtRemote<C>),
    Start(Start),
    /// The command plans once more, for what the tools make belongs into it. The
    /// writer never does this one.
    GoesOn,
}

/// A hook that runs in the checkout at `at` if the person has set it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook<C = CommitId> {
    pub(crate) at: CheckoutAt,
    pub(crate) call: HookCall<C>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub enum HookCall<C = CommitId> {
    PostCheckout {
        /// `None` where the checkout was made.
        from: Option<C>,
        to: C,
        by_rebase: bool,
    },
    PostCommit,
    PostMerge,
    PostRewrite {
        became: Vec<Rewritten<C>>,
        /// The file the hook reads them from, once a run has a place for it.
        lie_in: Option<PathBuf>,
    },
}

/// A commit that was written anew, and what it is now: `None` where it went away.
pub type Rewritten<C = CommitId> = (C, Option<C>);

/// What git would do to move a checkout as a plan does, from which follows what it
/// runs once it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By<C = CommitId> {
    Checkout,
    Commit,
    /// Also one that only goes forward.
    Merge,
    /// Of every commit that was written anew, from the first to the last.
    Rebase(Vec<Rewritten<C>>),
}

/// A program of the person's, looked up on `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub program: String,
    pub args: Vec<String>,
    pub dir: PathBuf,
}

/// A branch at a remote, `from` where the copy of it here stood as it was
/// planned. That copy may be older than the branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtRemote<C = CommitId> {
    pub(crate) at: RemoteBranchAt,
    pub(crate) from: Option<C>,
    pub(crate) to: Sent<C>,
    /// The checkout the VCS runs in, and with it what a hook before a push looks at.
    /// `None` for wherever a person would move the refs of the store from.
    pub(crate) run_in: Option<CheckoutAt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent<C = CommitId> {
    /// A commit that has all the branch has, or the remote says no.
    OnTop(C),
    /// A commit in the place of what the branch has.
    Over(C),
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ground<C = CommitId> {
    /// The plan's change of this was made and not left.
    Written(Thing),
    /// A branch of `remote` has `commit`, by what that remote last answered.
    Has {
        store: StoreAt,
        remote: RemoteHandle,
        commit: C,
    },
}

impl<C> Sent<C> {
    pub(crate) fn commit(&self) -> Option<&C> {
        match self {
            Self::OnTop(commit) | Self::Over(commit) => Some(commit),
            Self::Gone => None,
        }
    }

    fn map<D>(self, commit: &impl Fn(C) -> D) -> Sent<D> {
        match self {
            Self::OnTop(to) => Sent::OnTop(commit(to)),
            Self::Over(to) => Sent::Over(commit(to)),
            Self::Gone => Sent::Gone,
        }
    }
}

impl<C> AtRemote<C> {
    /// The commit the remote must still have there for this to happen: the one
    /// that is lost there by it.
    pub(crate) fn only_from(&self) -> Option<&C> {
        match self.to {
            Sent::OnTop(_) => None,
            Sent::Over(_) | Sent::Gone => self.from.as_ref(),
        }
    }
}

impl<C> HookCall<C> {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::PostCheckout { .. } => "post-checkout",
            Self::PostCommit => "post-commit",
            Self::PostMerge => "post-merge",
            Self::PostRewrite { .. } => "post-rewrite",
        }
    }

    fn is_of_a_rebase(&self) -> Option<bool> {
        match self {
            Self::PostCheckout { by_rebase, .. } => Some(*by_rebase),
            _ => None,
        }
    }

    pub(crate) fn reads(&self) -> Option<&Path> {
        match self {
            Self::PostRewrite { lie_in, .. } => lie_in.as_deref(),
            _ => None,
        }
    }

    /// Whether git's own exit status is another where this one fails.
    pub(crate) fn counts(&self) -> bool {
        self.is_of_a_rebase() == Some(false)
    }

    /// Whether git, as it does what this comes after, has `ORIG_HEAD` name the tip
    /// that was.
    pub(crate) fn keeps_the_tip(&self) -> bool {
        matches!(self, Self::PostMerge) || self.is_of_a_rebase() == Some(true)
    }

    fn map<D>(self, commit: &impl Fn(C) -> D) -> HookCall<D> {
        match self {
            Self::PostCheckout {
                from,
                to,
                by_rebase,
            } => HookCall::PostCheckout {
                from: from.map(commit),
                to: commit(to),
                by_rebase,
            },
            Self::PostCommit => HookCall::PostCommit,
            Self::PostMerge => HookCall::PostMerge,
            Self::PostRewrite { became, lie_in } => {
                let became = became.into_iter();
                let became = became.map(|(was, is)| (commit(was), is.map(commit)));
                HookCall::PostRewrite {
                    became: became.collect(),
                    lie_in,
                }
            }
        }
    }
}

impl<C: Clone + PartialEq> HookCall<C> {
    /// Without what git doesn't tell of: a commit that went away, or stayed as it
    /// was. `None` where that leaves nothing to tell.
    pub(crate) fn told(self) -> Option<Self> {
        let Self::PostRewrite { mut became, lie_in } = self else {
            return Some(self);
        };
        became.retain(|(was, is)| is.as_ref().is_some_and(|is| is != was));
        (!became.is_empty()).then_some(Self::PostRewrite { became, lie_in })
    }

    /// This and the same hook of what was planned on top, as one.
    fn and(&mut self, next: Self) {
        match (self, next) {
            (
                Self::PostCheckout { by_rebase, .. },
                Self::PostCheckout {
                    by_rebase: also, ..
                },
            ) => *by_rebase &= also,
            (Self::PostRewrite { became, .. }, Self::PostRewrite { became: then, .. }) => {
                let made: Vec<C> = became.iter().filter_map(|(_, is)| is.clone()).collect();
                for (_, is) in became.iter_mut() {
                    let next = then.iter().find(|(was, _)| Some(was) == is.as_ref());
                    if let Some((_, next)) = next {
                        is.clone_from(next);
                    }
                }
                became.extend(then.into_iter().filter(|(was, _)| !made.contains(was)));
            }
            _ => {}
        }
    }
}

impl<C: fmt::Display> HookCall<C> {
    pub(crate) fn args(&self) -> Vec<String> {
        match self {
            Self::PostCheckout { from, to, .. } => {
                let to = to.to_string();
                let from = from.as_ref();
                let from = from.map_or_else(|| "0".repeat(to.len()), ToString::to_string);
                vec![from, to, "1".to_owned()]
            }
            Self::PostCommit => Vec::new(),
            Self::PostMerge => vec!["0".to_owned()],
            Self::PostRewrite { .. } => vec!["rebase".to_owned()],
        }
    }
}

impl<C: LeadsTo> Hook<C> {
    /// How git calls it once `change` is written, `None` where it doesn't.
    fn after(&self, change: &Change<C>) -> Option<HookCall<C>> {
        match (&self.call, change) {
            (HookCall::PostCheckout { .. }, Change::Linked(it)) if it.sides.at == self.at => {
                let on = it.sides.to.as_ref()?;
                Some(HookCall::PostCheckout {
                    from: None,
                    to: C::of(Commit::There(on.commit.clone()))?,
                    by_rebase: false,
                })
            }
            (call, Change::Clone(it)) if it.comes() && it.sides.to.as_ref() == Some(&self.at) => {
                Some(call.clone())
            }
            (call, Change::Checkout(it)) if it.at == self.at && it.head.from != it.head.to => {
                Some(match call {
                    HookCall::PostCheckout { by_rebase, .. } => HookCall::PostCheckout {
                        from: Some(it.head.from.commit.clone()),
                        to: it.head.to.commit.clone(),
                        by_rebase: *by_rebase,
                    },
                    call => call.clone(),
                })
            }
            _ => None,
        }
    }
}

impl<C: fmt::Display> Act<C> {
    pub(crate) fn hook(hook: Hook<C>) -> Self {
        let mut by_hand = format!("git -C {} hook run ", command_word(&hook.at.0));
        if let Some(file) = hook.call.reads() {
            by_hand.push_str(&format!("--to-stdin={} ", command_word(file)));
        }
        by_hand.push_str(hook.call.name());
        for (n, arg) in hook.call.args().iter().enumerate() {
            by_hand.push_str(if n == 0 { " -- " } else { " " });
            by_hand.push_str(arg);
        }
        Self {
            does: Does::Hook(hook),
            by_hand,
        }
    }
}

impl<C: LeadsTo> Afterwards<C> {
    fn hook(at: &CheckoutAt, call: HookCall<C>, after: Thing) -> Self {
        let at = at.clone();
        Self {
            act: Act::hook(Hook { at, call }),
            only_if: vec![Ground::Written(after)],
        }
    }

    /// The one that git runs at the end of a clone, for one that was brought without it
    /// and stands `on` a commit.
    pub(super) fn once_it_came(it: &OfClone, on: CommitId) -> Option<Self> {
        let call = HookCall::PostCheckout {
            from: None,
            to: C::of(Commit::There(on))?,
            by_rebase: false,
        };
        let at = it.sides.to.as_ref()?;
        Some(Self::hook(at, call, it.thing()))
    }

    /// Those that git runs after `changes`, where a planner `said` by what each checkout
    /// moves. One of which nothing is said goes elsewhere as a whole.
    pub(super) fn hooks_after(
        changes: &[Change<C>],
        mut said: BTreeMap<CheckoutAt, Vec<By<C>>>,
    ) -> Vec<Self> {
        let of = |to: &C, by_rebase| HookCall::PostCheckout {
            from: None,
            to: to.clone(),
            by_rebase,
        };
        let mut hooks = Vec::new();
        for change in changes {
            match change {
                Change::Linked(it) => {
                    let made = it.sides.to.as_ref();
                    let made = made.and_then(|on| C::of(Commit::There(on.commit.clone())));
                    let hook = |to| Self::hook(&it.sides.at, of(&to, false), change.thing());
                    hooks.extend(made.map(hook));
                }
                Change::Checkout(it) => {
                    let to = &it.head.to.commit;
                    let by = said.remove(&it.at).unwrap_or(vec![By::Checkout]);
                    let calls = by.into_iter().flat_map(|by| match by {
                        By::Checkout => vec![of(to, false)],
                        By::Commit => vec![HookCall::PostCommit],
                        By::Merge => vec![HookCall::PostMerge],
                        By::Rebase(became) => {
                            let lie_in = None;
                            vec![of(to, true), HookCall::PostRewrite { became, lie_in }]
                        }
                    });
                    let hook = |call| Self::hook(&it.at, call, Thing::Ref(it.moves()));
                    hooks.extend(calls.map(hook));
                }
                _ => {}
            }
        }
        only_owed(&mut hooks, changes);
        hooks
    }

    pub(super) fn map<D: LeadsTo>(self, commit: &impl Fn(C) -> D) -> Afterwards<D> {
        let ground = |ground| match ground {
            Ground::Written(thing) => Ground::Written(thing),
            Ground::Has {
                store,
                remote,
                commit: has,
            } => Ground::Has {
                store,
                remote,
                commit: commit(has),
            },
        };
        let only_if = self.only_if.into_iter().map(ground).collect();
        let does = match self.act.does {
            Does::Hook(Hook { at, call }) => {
                let call = call.map(commit);
                let act = Act::hook(Hook { at, call });
                return Afterwards { act, only_if };
            }
            Does::Tool(tool) => Does::Tool(tool),
            Does::Remote(it) => Does::Remote(AtRemote {
                at: it.at,
                from: it.from.map(commit),
                to: it.to.map(commit),
                run_in: it.run_in,
            }),
            Does::Start(it) => Does::Start(it),
            Does::GoesOn => Does::GoesOn,
        };
        Afterwards {
            act: Act {
                does,
                by_hand: self.act.by_hand,
            },
            only_if,
        }
    }
}

/// Each hook as git runs it for `changes` as they are in the end, once in a checkout,
/// and none for what they don't change after all.
pub(super) fn only_owed<C: LeadsTo>(afterwards: &mut Vec<Afterwards<C>>, changes: &[Change<C>]) {
    let mut hooks: Vec<(Hook<C>, Vec<Ground<C>>)> = Vec::new();
    let mut others = Vec::new();
    for it in std::mem::take(afterwards) {
        let Does::Hook(hook) = it.act.does else {
            others.push(it);
            continue;
        };
        let Some(call) = changes.iter().find_map(|change| hook.after(change)) else {
            continue;
        };
        let is_it = |one: &Hook<C>| one.at == hook.at && one.call.name() == call.name();
        match hooks.iter_mut().find(|(one, _)| is_it(one)) {
            Some((one, _)) => one.call.and(call),
            None => hooks.push((Hook { at: hook.at, call }, it.only_if)),
        }
    }
    let goes_by_checkout = |(one, _): &&(Hook<C>, _)| one.call.name() == "post-checkout";
    let gone_by: Vec<_> = hooks.iter().filter(goes_by_checkout).collect();
    let gone_by: Vec<CheckoutAt> = gone_by.iter().map(|(one, _)| one.at.clone()).collect();
    let owed = hooks.into_iter().filter(|(one, _)| {
        let is_told = one.call.clone().told().is_some();
        is_told && (one.call != HookCall::PostMerge || !gone_by.contains(&one.at))
    });
    let owed = owed.map(|(hook, only_if)| Afterwards {
        act: Act::hook(hook),
        only_if,
    });
    afterwards.extend(owed.chain(others));
}

/// Hooks first, as git runs them with what they come after, then tools: what one
/// makes may be what a remote is told of. An error where a command that goes on
/// would have more to do before that than run those.
pub(super) fn in_order<C: LeadsTo>(afterwards: &mut [Afterwards<C>]) -> Result<(), String> {
    afterwards.sort_by_key(|it| match it.act.does {
        Does::Hook(_) => 0,
        Does::Tool(_) => 1,
        Does::Remote(_) => 2,
        Does::Start(_) => 3,
        Does::GoesOn => 4,
    });
    match afterwards {
        [.., before, last]
            if last.act.does == Does::GoesOn
                && !matches!(before.act.does, Does::Hook(_) | Does::Tool(_)) =>
        {
            Err(format!(
                "the command goes on after this, and so this belongs to what it does then: {before}"
            ))
        }
        _ => Ok(()),
    }
}

fn tip<C: LeadsTo>(of: &C) -> Commit {
    of.clone().into()
}

impl fmt::Display for Tool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "run `{}", self.program)?;
        for arg in &self.args {
            write!(f, " {}", address::hidden(arg))?;
        }
        write!(f, "` in {}", self.dir.display())
    }
}

impl<C: LeadsTo> fmt::Display for AtRemote<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (from, to) = (self.from.as_ref().map(tip), self.to.commit().map(tip));
        let (from, to) = (side(from.as_ref()), side(to.as_ref()));
        write!(f, "{}, at the remote: from {from} to {to}", self.at)?;
        match self.to {
            Sent::Over(_) => f.write_str(", rewritten"),
            Sent::OnTop(_) | Sent::Gone => Ok(()),
        }
    }
}

impl<C: LeadsTo> fmt::Display for Act<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.does {
            Does::Hook(Hook { at, call }) => {
                write!(f, "run the {} hook in {}", call.name(), at.0.display())
            }
            Does::Tool(tool) => tool.fmt(f),
            Does::Remote(it) => it.fmt(f),
            Does::Start(it) => it.fmt(f),
            Does::GoesOn => f.write_str("go on with the rest of the command"),
        }
    }
}

impl<C: LeadsTo> fmt::Display for Ground<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Written(thing) => write!(f, "{thing} is written"),
            Self::Has { remote, commit, .. } => {
                write!(f, "{} has {}", address::hidden(remote.name()), tip(commit))
            }
        }
    }
}

impl<C: LeadsTo> fmt::Display for Afterwards<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.act.fmt(f)?;
        for (n, ground) in self.only_if.iter().enumerate() {
            let joined = if n == 0 { ", only if" } else { " and" };
            write!(f, "{joined} {ground}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{planned, Draft, NewCommit, Plan, Planned, PlannedTree};
    use crate::vcs::{TreeId, WriteBit};
    use crate::writer::on_disk::sample::{plan_of, text, ActKind, Weave};

    fn weave() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]).with_remotes();
        (dir, weave)
    }

    fn is_a_tool<C>(it: &Afterwards<C>) -> bool {
        matches!(it.act.does, Does::Tool(_))
    }

    #[test]
    fn the_line_that_runs_a_hook_has_no_separator_twice() {
        let (_dir, weave) = weave();
        let at = CheckoutAt(weave.dir.join("b"));
        let call = HookCall::PostCommit;
        let by_hand = Act::<CommitId>::hook(Hook { at, call }).by_hand;
        assert!(by_hand.starts_with("git -C "), "{by_hand}");
        assert!(!by_hand.contains(r"\\"), "{by_hand}");
    }

    #[test]
    fn every_act_says_from_where_to_where_and_tools_come_first() {
        let (_dir, weave) = weave();
        let plan = weave.plan(|draft| weave.sample_acts(ActKind::ALL, draft));
        let tools = plan.afterwards().iter().take_while(|it| is_a_tool(it));
        assert_eq!(tools.count(), 2);
        assert!(!is_a_tool(&plan.afterwards()[2]));
        let next = crate::plan::Following {
            plan: plan.clone(),
            by_the_one_before: Vec::new(),
        };
        let twice = plan.clone().and(&weave.writer().snapshot(), next).unwrap();
        let Planned::Plan(twice) = twice else {
            panic!("{twice:?}");
        };
        let tools = twice.afterwards().iter().take_while(|it| is_a_tool(it));
        assert_eq!(tools.count(), 4);
        let said = plan.to_string();
        let short = |text: &str| weave.commit("a", text).short().to_owned();
        for line in [
            format!("from {} to {}\n", short("one"), short("two")),
            format!("from {} to {}, rewritten\n", short("three"), short("apart")),
            format!("from nothing to {}\n", short("three")),
            format!("from {} to nothing\n", short("two")),
            format!(", only if origin has {}\n", short("apart")),
        ] {
            assert!(said.contains(&line), "{line}\n{said}");
        }
    }

    #[test]
    fn a_command_goes_on_last_after_nothing_but_tools() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let asks = |kinds: &'static [ActKind], times: usize| {
            let asked = planned(&writer.snapshot(), &|_, mut draft: Draft<CommitId>| {
                for _ in 0..times {
                    draft.goes_on("type it");
                }
                weave.sample_acts(kinds, &mut draft);
                Ok(Planned::Plan(draft))
            });
            asked.unwrap()
        };
        let plan = |asked| match asked {
            Planned::Plan(plan) => plan,
            other => panic!("{other:?}"),
        };
        let why = |asked| match asked {
            Planned::Refused(why) => why,
            other => panic!("{other:?}"),
        };
        let goes_on = plan(asks(&[ActKind::Tool], 1));
        let does = goes_on.afterwards().iter().map(|it| &it.act.does);
        assert!(matches!(
            does.collect::<Vec<_>>()[..],
            [Does::Tool(_), Does::Tool(_), Does::GoesOn]
        ));
        let sends = why(asks(&[ActKind::Remote], 1));
        assert!(sends.contains("at the remote"), "{sends}");
        let twice = why(asks(&[], 2));
        assert!(twice.contains("goes on after this"), "{twice}");

        let next = crate::plan::Following {
            plan: plan(asks(&[ActKind::Remote], 0)),
            by_the_one_before: Vec::new(),
        };
        let both = goes_on.and(&writer.snapshot(), next).unwrap();
        assert!(why(both).contains("at the remote"));
    }

    #[test]
    fn hooks_come_first_also_where_a_command_goes_on_and_go_with_what_two_plans_undo() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let names = |plan: &Plan| {
            let does = plan.afterwards().iter().map(|it| match &it.act.does {
                Does::Hook(hook) => hook.call.name(),
                Does::Tool(_) => "tool",
                Does::Remote(_) => "remote",
                Does::Start(_) => "start",
                Does::GoesOn => "goes on",
            });
            does.collect::<Vec<_>>()
        };
        let member = weave.member();
        let brings = |draft: &mut Draft<CommitId>, to: &str| {
            let (head, to) = (weave.head_of(&member, "a"), weave.commit("a", to));
            draft.brings(member.clone(), head, to, WriteBit::Writable, &[By::Commit]);
        };
        let goes_on = weave.plan(|draft| {
            draft.goes_on("type it");
            draft.runs(weave.tool("it"), "type it", Vec::new());
            brings(draft, "after");
        });
        assert_eq!(names(&goes_on), ["post-commit", "tool", "goes on"]);

        let there = weave.plan(|draft| brings(draft, "after"));
        let after = now.after(&there);
        let back = crate::plan::planned_after(&after, &|_, mut draft: Draft<CommitId>| {
            brings(&mut draft, "before");
            Ok(Planned::Plan(draft))
        });
        let Ok(Planned::Plan(back)) = back else {
            panic!("{back:?}");
        };
        assert_eq!(names(back.plan()), ["post-commit"]);
        let Ok(Planned::Plan(both)) = there.and(&now, back) else {
            panic!("it's no plan");
        };
        assert!(both.does_nothing(), "{both}");
    }

    #[test]
    fn two_rebases_in_one_plan_tell_of_what_was_and_what_is_in_the_end() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let member = weave.member();
        let of = [
            "one",
            "two",
            "three",
            "apart",
            "before",
            "after",
            "next-after",
        ];
        let [one, two, three, apart, before, after, next] = of.map(|it| weave.commit("a", it));
        let brings = |draft: &mut Draft<CommitId>, to: &CommitId, became: Vec<Rewritten>| {
            let head = weave.head_of(&member, "a");
            let by = [By::Rebase(became)];
            draft.brings(member.clone(), head, to.clone(), WriteBit::Writable, &by);
        };
        let first = vec![
            (one.clone(), Some(two.clone())),
            (apart.clone(), Some(before.clone())),
        ];
        let there = weave.plan(|draft| brings(draft, &after, first.clone()));
        let then = vec![
            (two.clone(), Some(three.clone())),
            (before.clone(), None),
            (after.clone(), Some(next.clone())),
        ];
        let further = crate::plan::planned_after(&now.after(&there), &|_, mut draft| {
            brings(&mut draft, &next, then.clone());
            Ok(Planned::Plan(draft))
        });
        let Ok(Planned::Plan(further)) = further else {
            panic!("{further:?}");
        };
        let Ok(Planned::Plan(both)) = there.and(&now, further) else {
            panic!("it's no plan");
        };
        let calls = both.afterwards().iter().map(|it| match &it.act.does {
            Does::Hook(hook) => hook.call.clone().told().unwrap(),
            other => panic!("{other:?}"),
        });
        let expected = [
            HookCall::PostCheckout {
                from: Some(before),
                to: next.clone(),
                by_rebase: true,
            },
            HookCall::PostRewrite {
                became: vec![(one, Some(three)), (after, Some(next))],
                lie_in: None,
            },
        ];
        assert_eq!(calls.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn what_depends_on_a_change_the_plan_does_not_make_is_no_plan() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let asks = |file: &'static str| {
            let asked = planned(&writer.snapshot(), &|_, mut draft: Draft<CommitId>| {
                draft.writes(weave.file("made"), text("made"));
                let ground = Ground::Written(weave.file(file).thing());
                draft.runs(weave.tool("it"), "type it", vec![ground]);
                Ok(Planned::Plan(draft))
            });
            asked.unwrap()
        };
        assert!(matches!(asks("made"), Planned::Plan(_)));
        assert!(matches!(asks("changes"), Planned::Refused(_)));
    }

    #[test]
    fn a_commit_not_made_yet_is_sent_once_it_is() {
        let (_dir, weave) = weave();
        let plan = plan_of::<Commit>(&weave, |draft| {
            let new = draft.commit(NewCommit {
                store: weave.store("a"),
                parents: Vec::new(),
                message: "new".to_owned(),
                tree: PlannedTree {
                    planned: TreeId::from_object_name("of new"),
                    pins: Vec::new(),
                },
            });
            let has = Ground::Has {
                store: weave.store("a"),
                remote: RemoteHandle::new("origin"),
                commit: new.clone(),
            };
            let at = weave.at_origin("a", "over");
            draft.sends(at, Sent::Over(new), None, "type it", vec![has]);
        });
        assert!(plan.to_string().contains("to new commit 1, rewritten"));
        let two = weave.commit("a", "two");
        let writer = weave.writer();
        let settled = plan.settled(&writer.snapshot(), std::slice::from_ref(&two));
        let Ok(Planned::Plan(settled)) = settled else {
            panic!("{settled:?}");
        };
        let it = &settled.afterwards()[0];
        let Does::Remote(remote) = &it.act.does else {
            panic!("{it:?}");
        };
        assert_eq!(remote.to, Sent::Over(two.clone()));
        assert_eq!(remote.only_from(), Some(&weave.commit("a", "three")));
        assert!(matches!(&it.only_if[0], Ground::Has { commit, .. } if *commit == two));
    }
}
