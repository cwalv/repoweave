//! What happens once a plan is written: the hooks that git runs after what the
//! plan does, a person's tools, then branches at remotes, or else the command's
//! own next step. Each act stands by itself, and none is ever taken back.

use super::{side, Change, Commit, LeadsTo};
use crate::path_spelling::shell_word;
use crate::vcs::{CommitId, RemoteHandle};
use crate::whose::change::{CheckoutAt, RemoteBranchAt, StoreAt, Thing};
use std::fmt;
use std::path::PathBuf;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookCall<C = CommitId> {
    /// Of a checkout that was made.
    PostCheckout {
        to: C,
    },
    PostCommit,
}

/// What git would do to move a branch as a plan does, from which follows what it
/// runs once it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Commit,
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
        }
    }

    /// Whether git's own exit status is another where this one fails.
    pub(crate) fn counts(&self) -> bool {
        matches!(self, Self::PostCheckout { .. })
    }
}

impl<C: fmt::Display> HookCall<C> {
    pub(crate) fn args(&self) -> Vec<String> {
        match self {
            Self::PostCheckout { to } => {
                let to = to.to_string();
                vec!["0".repeat(to.len()), to, "1".to_owned()]
            }
            Self::PostCommit => Vec::new(),
        }
    }
}

impl<C> Hook<C> {
    /// Whether it's owed once `change` is written.
    fn follows<D: PartialEq>(&self, change: &Change<D>) -> bool {
        match (&self.call, change) {
            (HookCall::PostCheckout { .. }, Change::Linked(it)) => {
                it.sides.at == self.at && !it.is_taken_away()
            }
            (HookCall::PostCommit, Change::Checkout(it)) => {
                it.at == self.at && it.head.from != it.head.to
            }
            _ => false,
        }
    }
}

impl<C: fmt::Display> Act<C> {
    pub(crate) fn hook(hook: Hook<C>) -> Self {
        let at = hook.at.0.to_string_lossy();
        let mut by_hand = format!("git -C {} hook run {}", shell_word(&at), hook.call.name());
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

    /// Those that git runs after `change`, which a planner says is `by`.
    pub(super) fn hooks_after(change: &Change<C>, by: &[By]) -> Vec<Self> {
        match change {
            Change::Linked(it) => {
                let made = it.sides.to.as_ref();
                let made = made.and_then(|on| C::of(Commit::There(on.commit.clone())));
                let hook = |to| {
                    let call = HookCall::PostCheckout { to };
                    Self::hook(&it.sides.at, call, change.thing())
                };
                made.map(hook).into_iter().collect()
            }
            Change::Checkout(it) => {
                let hook = |by: &By| match by {
                    By::Commit => Self::hook(&it.at, HookCall::PostCommit, Thing::Ref(it.moves())),
                };
                by.iter().map(hook).collect()
            }
            _ => Vec::new(),
        }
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
                let call = match call {
                    HookCall::PostCheckout { to } => HookCall::PostCheckout { to: commit(to) },
                    HookCall::PostCommit => HookCall::PostCommit,
                };
                let act = Act::hook(Hook { at, call });
                return Afterwards { act, only_if };
            }
            Does::Tool(tool) => Does::Tool(tool),
            Does::Remote(it) => Does::Remote(AtRemote {
                at: it.at,
                from: it.from.map(commit),
                to: it.to.map(commit),
            }),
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

/// Without the hooks of what `changes` don't change after all.
pub(super) fn only_owed<C: LeadsTo>(afterwards: &mut Vec<Afterwards<C>>, changes: &[Change<C>]) {
    afterwards.retain(|it| match &it.act.does {
        Does::Hook(hook) => changes.iter().any(|change| hook.follows(change)),
        Does::Tool(_) | Does::Remote(_) | Does::GoesOn => true,
    });
}

/// Hooks first, as git runs them with what they come after, then tools: what one
/// makes may be what a remote is told of. An error where a command that goes on
/// would have more to do before that than run those.
pub(super) fn in_order<C: LeadsTo>(afterwards: &mut [Afterwards<C>]) -> Result<(), String> {
    afterwards.sort_by_key(|it| match it.act.does {
        Does::Hook(_) => 0,
        Does::Tool(_) => 1,
        Does::Remote(_) => 2,
        Does::GoesOn => 3,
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
            write!(f, " {arg}")?;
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
            Does::GoesOn => f.write_str("go on with the rest of the command"),
        }
    }
}

impl<C: LeadsTo> fmt::Display for Ground<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Written(thing) => write!(f, "{thing} is written"),
            Self::Has { remote, commit, .. } => write!(f, "{remote} has {}", tip(commit)),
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
            draft.sends(at, Sent::Over(new), "type it", vec![has]);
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
