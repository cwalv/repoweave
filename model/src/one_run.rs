//! A seat S whose record lands into T takes another branch X in for one run
//! (`rwv sync --target X`), beside X's work, T's moves, X's landing into T
//! (a fast-forward, or a rebase that resolves conflicts, so what lands is no
//! copy of what S holds), a landing killed once it landed and aborted, a
//! landing rwv never saw (a squash or a rebase-merge on a host, or another
//! machine's), which records nothing, X's own sync, X put back on T with all
//! it held given up, X retired or abandoned, S's own work, S's plain sync, and
//! S's sync told what became of X: that what it shares with X is its own now,
//! or that X landed, said whether or not it is true. S lands into X for one
//! run too (`rwv land --target X`), or is killed once it did and aborted. One
//! repo, linear history.
//!
//! A commit carries a piece of work and a variant: a replay that resolved
//! conflicts writes a new variant, and a rebase drops a commit only where the
//! branch it replays onto holds the same work in the same variant, as git's
//! patch-equivalence does. The one-run take records X's tip; the landing
//! stamps it with the tip it left; S's sync, plain or of X again, takes the
//! recorded tip as base where the branch it takes in still holds the stamped
//! tip, and refuses while it does not. Told the commits are S's own, it lets
//! the take go and replays them; told X landed, it carries S's own work from
//! the taken tip, letting the take go, and keeps the tip it leaves.
//!
//! What S landed into X is recorded beside that, with every commit a replay on
//! either branch made of it since. It is a base where the branch S moves onto
//! holds one of those; else it is S's own work, which S's sync replays without
//! refusing. S's landing into X pins it there, and X's landing brings that pin
//! into T's history, where a pin bounds S's work unless it names work this
//! record shows S's own, or S was told is its own. What S was told is followed
//! the same way, and is shared again once S takes X in again.
//! Where X landed unseen the replay writes S's work
//! twice, which rwv says it may.
//!
//! Checked on every state: S never loses its own work, nor what it took of X
//! or was told is its own, while T lacks it, unless a tip it kept holds it or
//! it is work of X's that X gave up (`LOSS`); S never holds one piece of work
//! twice, as a replay of an old copy onto the copy that landed makes it, but
//! for what it was told is its own, and what it landed into X and X landed
//! unseen (`WRONG-WRITE`); S's took-in record names only a commit T held
//! (`RECORD-UNTRUTHFUL`).

use std::collections::BTreeSet;

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// A one-run take records nothing.
    pub no_take: bool,
    /// A one-run take is written as the took-in record.
    pub take_as_took_in: bool,
    /// A stamp counts whether or not T still holds the tip it names.
    pub stamp_unchecked: bool,
    /// The plain sync carries beyond the taken tip whether or not X landed.
    pub carry_unlanded: bool,
    /// A sync told X landed keeps nothing of the tip it leaves.
    pub landed_keeps_nothing: bool,
    /// A sync told X's commits are S's own carries past them instead.
    pub own_carries_past: bool,
    /// S's landing into X records nothing.
    pub no_give: bool,
    /// What S's replay made of what S landed into X is not recorded.
    pub own_replay_not_followed: bool,
    /// What X's replay made of it is not recorded.
    pub x_replay_not_followed: bool,
    /// S's aborted landing into X leaves its record.
    pub give_survives_abort: bool,
    /// A pin in T's history bounds S's work whatever it names.
    pub every_pin_bounds: bool,
    /// What S was told is its own is forgotten once the sync told so ends.
    pub own_forgotten: bool,
    /// A taken tip is a base though it holds S's own work, landed into X and
    /// given up by it.
    pub tip_over_give: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub steps: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Owner {
    T,
    X,
    S,
}

type Work = (Owner, u8);

/// A set of commits, or of works by the number that is theirs alone.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Set(u128);

impl Set {
    fn insert(&mut self, at: u8) {
        self.0 |= 1u128
            .checked_shl(at.into())
            .expect("fewer than 128 members");
    }

    fn contains(self, at: u8) -> bool {
        self.0 >> at & 1 == 1
    }

    fn iter(self) -> impl Iterator<Item = u8> {
        (0..128).filter(move |at| self.contains(*at))
    }
}

impl FromIterator<u8> for Set {
    fn from_iter<I: IntoIterator<Item = u8>>(of: I) -> Self {
        let mut set = Self::default();
        set.extend(of);
        set
    }
}

impl Extend<u8> for Set {
    fn extend<I: IntoIterator<Item = u8>>(&mut self, of: I) {
        of.into_iter().for_each(|at| self.insert(at));
    }
}

impl std::fmt::Debug for Set {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Commit {
    parent: u8,
    work: Work,
    variant: u8,
}

#[derive(Clone, Default, PartialEq, Eq, Hash, Debug)]
struct Take {
    /// The commit of X's S took in.
    tip: Option<u8>,
    /// Each commit S landed into X, with what each replay made of it.
    given: BTreeSet<Set>,
    /// What S was told is its own of what it shared, the same way.
    own: BTreeSet<Set>,
    stamp: Option<u8>,
}

impl Take {
    fn is_empty(&self) -> bool {
        self.shared().next().is_none() && self.own.is_empty()
    }

    fn shared(&self) -> impl Iterator<Item = u8> + '_ {
        self.tip
            .into_iter()
            .chain(self.given.iter().flat_map(|work| work.iter()))
    }

    /// Record what `replayed` made of each commit it holds, but for one it
    /// dropped onto `onto` itself.
    fn follow(&mut self, replayed: &[(u8, u8)], onto: u8) {
        for works in [&mut self.given, &mut self.own] {
            *works = std::mem::take(works)
                .into_iter()
                .map(|mut copies| {
                    for (was, now) in replayed {
                        if copies.contains(*was) && *now != onto {
                            copies.insert(*now);
                        }
                    }
                    copies
                })
                .collect();
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct St {
    commits: Vec<Commit>,
    t: u8,
    x: Option<u8>,
    s: u8,
    took_in: u8,
    take: Option<Take>,
    /// Every work S has held of its own.
    own: Set,
    /// Every work of X's S has taken in, or was composed onto as it landed.
    taken: Set,
    /// Every work S was told is its own.
    claimed: Set,
    /// Every work a tip S kept holds.
    kept: Set,
    /// Every work S held as it landed into X.
    gave: Set,
    /// Every work X landed unseen.
    unseen: Set,
    /// Every work X gave up.
    given_up: Set,
    /// Every commit S's landings pinned in X's history, as X's replays left
    /// the pins, and every such pin T's history holds.
    x_pins: Set,
    t_pins: Set,
    /// Every commit T's tip has been.
    t_was: Set,
    next_work: u8,
    steps: u8,
    refused: bool,
}

fn ancestor(s: &St, a: u8, mut b: u8) -> bool {
    loop {
        if a == b {
            return true;
        }
        if b == 0 {
            return false;
        }
        b = s.commits[b as usize].parent;
    }
}

fn chain(s: &St, mut c: u8) -> Vec<u8> {
    let mut out = vec![c];
    while c != 0 {
        c = s.commits[c as usize].parent;
        out.push(c);
    }
    out
}

fn add(s: &mut St, parent: u8, work: Work, variant: u8) -> u8 {
    s.commits.push(Commit {
        parent,
        work,
        variant,
    });
    (s.commits.len() - 1) as u8
}

fn fresh(s: &mut St, owner: Owner, parent: u8) -> u8 {
    let w = s.next_work;
    s.next_work += 1;
    add(s, parent, (owner, w), 0)
}

/// The commits of `from`'s chain `onto`'s does not reach, oldest first.
fn beyond(s: &St, from: u8, base: u8) -> Vec<u8> {
    let mut out: Vec<u8> = chain(s, from)
        .into_iter()
        .take_while(|c| !ancestor(s, *c, base))
        .collect();
    out.reverse();
    out
}

/// Replay `commits` onto `onto`, each as the same work in `variant`'s, or
/// its own where `variant` is `None`, dropping those `onto` holds alike. A
/// commit that would keep its parent and its variant is not written anew.
fn replay(s: &mut St, commits: &[u8], onto: u8, variant: Option<u8>) -> u8 {
    replay_images(s, commits, onto, variant).0
}

/// [`replay`], with the commit each of `commits` became: for one dropped, the
/// one before it.
fn replay_images(s: &mut St, commits: &[u8], onto: u8, variant: Option<u8>) -> (u8, Vec<(u8, u8)>) {
    let held: BTreeSet<(Work, u8)> = chain(s, onto)
        .into_iter()
        .map(|c| (s.commits[c as usize].work, s.commits[c as usize].variant))
        .collect();
    let mut tip = onto;
    let mut images = Vec::new();
    for &c in commits {
        let Commit {
            work, variant: v, ..
        } = s.commits[c as usize];
        let stands = variant.is_none() && s.commits[c as usize].parent == tip;
        if stands {
            tip = c;
        } else if !held.contains(&(work, v)) {
            tip = add(s, tip, work, variant.unwrap_or(v));
        }
        images.push((c, tip));
    }
    (tip, images)
}

fn merge_base(s: &St, a: u8, b: u8) -> u8 {
    chain(s, a)
        .into_iter()
        .find(|c| ancestor(s, *c, b))
        .expect("commit 0 is every commit's ancestor")
}

fn works(s: &St, tip: u8) -> Vec<Work> {
    chain(s, tip)
        .into_iter()
        .filter(|c| *c != 0)
        .map(|c| s.commits[c as usize].work)
        .collect()
}

fn numbers(s: &St, tip: u8) -> Set {
    works(s, tip).into_iter().map(|work| work.1).collect()
}

fn x_works(s: &St, tip: u8) -> Vec<u8> {
    works(s, tip)
        .into_iter()
        .filter(|w| w.0 == Owner::X)
        .map(|w| w.1)
        .collect()
}

/// Whether S holds `at` and `onto` lacks it.
fn bounds(s: &St, at: u8, onto: u8) -> bool {
    ancestor(s, at, s.s) && !ancestor(s, at, onto)
}

/// The newest of `commits`, each on S's chain.
fn newest(s: &St, commits: impl Iterator<Item = u8>) -> Option<u8> {
    commits.reduce(|a, b| if ancestor(s, a, b) { b } else { a })
}

/// The newest commit `take` names that S holds and `onto` lacks.
fn newest_bound(s: &St, take: &Take, onto: u8) -> Option<u8> {
    newest(s, take.shared().filter(|at| bounds(s, *at, onto)))
}

/// Whether `at` holds one of `copies`.
fn holds(s: &St, copies: Set, at: u8) -> bool {
    copies.iter().any(|copy| ancestor(s, copy, at))
}

pub struct OneRunModel {
    pub cfg: Cfg,
}

impl OneRunModel {
    /// Whether `onto` holds the landing `take`'s stamp names.
    fn landed(&self, s: &St, take: &Take, onto: u8) -> bool {
        match take.stamp {
            Some(tip) => self.cfg.mutants.stamp_unchecked || ancestor(s, tip, onto),
            None => false,
        }
    }

    /// What S's take says of its work against `onto`: the base its own work
    /// begins above, or `Err` where the sync refuses.
    fn judged(&self, s: &St, onto: u8) -> Result<Option<u8>, ()> {
        let Some(take) = &s.take else {
            return Ok(None);
        };
        if self.cfg.mutants.carry_unlanded {
            return Ok(newest_bound(s, take, onto));
        }
        let bounding = |copies: &Set| {
            let copies = copies.iter();
            copies.filter(|at| bounds(s, *at, onto)).collect::<Vec<_>>()
        };
        let (landed, own): (Vec<_>, Vec<_>) =
            take.given.iter().partition(|work| holds(s, **work, onto));
        let mut bases: Vec<u8> = landed.into_iter().flat_map(bounding).collect();
        if let Some(tip) = take.tip.filter(|tip| bounds(s, *tip, onto)) {
            if !self.landed(s, take, onto) {
                return Err(());
            }
            let mut own = own.into_iter().flat_map(bounding);
            if !own.any(|at| ancestor(s, at, tip)) || self.cfg.mutants.tip_over_give {
                bases.push(tip);
            }
        }
        Ok(newest(s, bases.into_iter()))
    }

    /// The newest pin of T's history S's work holds and T lacks, but for one
    /// naming work the take, or what S was told is its own, shows S's.
    fn pinned_base(&self, s: &St) -> Option<u8> {
        let own = |pin: u8| {
            s.take.iter().any(|take| {
                let given = take.given.iter().filter(|work| !holds(s, **work, s.t));
                let mut shown = given.chain(&take.own).flat_map(|work| work.iter());
                shown.any(|at| ancestor(s, at, s.s) && ancestor(s, pin, at))
            })
        };
        let bounding = s.t_pins.iter().filter(|pin| {
            bounds(s, *pin, s.t) && (self.cfg.mutants.every_pin_bounds || !own(*pin))
        });
        newest(s, bounding)
    }

    /// S's replay of `commits` onto `onto`, recording what it made of what S
    /// landed into X.
    fn s_replays(&self, s: &mut St, commits: &[u8], onto: u8) {
        let (tip, images) = replay_images(s, commits, onto, None);
        s.s = tip;
        if let (Some(take), false) = (&mut s.take, self.cfg.mutants.own_replay_not_followed) {
            take.follow(&images, onto);
        }
    }

    /// X's replay onto T, resolving conflicts, with what it made of the pins
    /// S's landings left and of what S landed there recorded.
    fn x_replays(&self, s: &mut St, x: u8) -> u8 {
        let commits = beyond(s, x, merge_base(s, x, s.t));
        let variant = s.commits.len() as u8;
        let (tip, images) = replay_images(s, &commits, s.t, Some(variant));
        let image = |pin: u8| {
            images
                .iter()
                .find(|(was, _)| *was == pin)
                .map(|(_, now)| *now)
        };
        s.x_pins = s
            .x_pins
            .iter()
            .map(|pin| image(pin).unwrap_or(pin))
            .collect();
        let onto = s.t;
        if let (Some(take), false) = (&mut s.take, self.cfg.mutants.x_replay_not_followed) {
            take.follow(&images, onto);
        }
        tip
    }

    /// S's sync told that what it took of X is its own: the take is let go,
    /// and the sync is a plain one.
    fn sync_told_own(&self, s: &St, take: &Take) -> St {
        let mut told = s.clone();
        told.take = None;
        for shared in take.shared().filter(|at| ancestor(s, *at, s.s)) {
            told.claimed.extend(numbers(s, shared).iter());
        }
        if self.cfg.mutants.own_carries_past {
            return self.carry_past(&told, take);
        }
        let mut own = take.own.clone();
        own.extend(take.given.clone());
        own.extend(take.tip.map(|tip| Set::from_iter([tip])));
        told.take = Some(Take {
            own,
            ..Take::default()
        });
        let mut t = self.plain_sync(&told);
        if self.cfg.mutants.own_forgotten {
            t.take = None;
        }
        t
    }

    /// S's sync told that X landed: S's own work is carried from the taken
    /// tip, the take let go, and the tip S leaves kept.
    fn sync_told_landed(&self, s: &St, take: &Take) -> St {
        if newest_bound(s, take, s.t).is_none() {
            let mut told = s.clone();
            told.take = None;
            return self.plain_sync(&told);
        }
        let mut t = self.carry_past(s, take);
        if !self.cfg.mutants.landed_keeps_nothing {
            t.kept.extend(numbers(s, s.s).iter());
        }
        t
    }

    fn carry_past(&self, s: &St, take: &Take) -> St {
        let mut t = s.clone();
        let base = newest_bound(s, take, s.t).unwrap_or_else(|| merge_base(s, s.s, s.t));
        let commits = beyond(s, s.s, base);
        t.s = replay(&mut t, &commits, s.t, None);
        t.took_in = s.t;
        t.take = None;
        t
    }

    fn plain_sync(&self, s: &St) -> St {
        let mut t = s.clone();
        let Ok(carry_base) = self.judged(s, s.t) else {
            t.refused = true;
            return t;
        };
        let carry_base = match (carry_base, ancestor(s, s.took_in, s.t)) {
            (base, true) => base,
            (Some(base), false) => Some(if ancestor(s, s.took_in, base) {
                base
            } else {
                s.took_in
            }),
            (None, false) => Some(s.took_in),
        };
        let base = carry_base
            .or_else(|| self.pinned_base(s))
            .unwrap_or_else(|| merge_base(s, s.s, s.t));
        let commits = beyond(s, s.s, base);
        self.s_replays(&mut t, &commits, s.t);
        t.took_in = s.t;
        if let Some(mut take) = t.take.take() {
            let landed = self.landed(&t, &take, t.t);
            take.tip = take.tip.filter(|at| !landed && bounds(&t, *at, t.t));
            take.given
                .retain(|work| holds(&t, *work, t.s) && !holds(&t, *work, t.t));
            take.own
                .retain(|work| work.iter().any(|at| bounds(&t, at, t.t)));
            t.take = Some(take).filter(|take| !take.is_empty());
        }
        t
    }

    fn take_x(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        let Ok(carry_base) = self.judged(s, x) else {
            t.refused = true;
            return t;
        };
        let base = carry_base.unwrap_or_else(|| merge_base(s, s.s, x));
        let commits = beyond(s, s.s, base);
        self.s_replays(&mut t, &commits, x);
        t.taken.extend(x_works(&t, x));
        if self.cfg.mutants.take_as_took_in {
            t.took_in = x;
        } else if !self.cfg.mutants.no_take {
            let known = t.take.take().unwrap_or_default();
            t.take = Some(Take {
                tip: Some(x),
                given: known.given.union(&known.own).cloned().collect(),
                ..Take::default()
            });
        }
        t
    }

    /// S lands into X for one run: S composed onto X, and X moved to it. It
    /// refuses where S's sync would refuse, or would carry.
    fn land_into_x(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        if self.judged(s, x) != Ok(None) {
            t.refused = true;
            return t;
        }
        let commits = beyond(s, s.s, merge_base(s, s.s, x));
        self.s_replays(&mut t, &commits, x);
        t.x = Some(t.s);
        t.taken.extend(x_works(&t, x));
        t.gave.extend(numbers(&t, t.s).iter());
        t.x_pins.insert(t.s);
        if !self.cfg.mutants.no_give {
            let take = t.take.get_or_insert_with(Take::default);
            take.own.clear();
            take.given.insert(Set::from_iter([t.s]));
        }
        t
    }

    /// The same, killed once it landed and aborted: S, X and the record are put
    /// back.
    fn land_into_x_aborted(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        if self.cfg.mutants.give_survives_abort {
            let landed = self.land_into_x(s, x);
            t.commits = landed.commits;
            t.take = landed.take;
        }
        t
    }

    /// X lands into T: a fast-forward where T has not moved since X forked,
    /// else a rebase that resolves conflicts. With `abort`, it is killed once
    /// it landed and aborted: what it recorded stays, T and X are put back. A
    /// stamp of an earlier landing that what landed still holds stands.
    fn land_x(&self, s: &St, x: u8, abort: bool) -> St {
        let mut t = s.clone();
        let landed = if ancestor(s, s.t, x) {
            x
        } else {
            self.x_replays(&mut t, x)
        };
        let stamp = t
            .take
            .as_ref()
            .and_then(|take| take.stamp)
            .filter(|stamp| ancestor(&t, *stamp, landed))
            .unwrap_or(landed);
        if let Some(take) = t.take.as_mut() {
            take.stamp = Some(stamp);
        }
        if !abort {
            t.t = landed;
            t.x = Some(landed);
            t.t_was.insert(landed);
            t.t_pins.extend(t.x_pins.iter());
        } else {
            t.x_pins = s.x_pins;
        }
        t
    }

    /// X syncs with T, resolving conflicts.
    fn sync_x(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        t.x = Some(self.x_replays(&mut t, x));
        t
    }

    /// X is put back on T: its lock history keeps every pin.
    fn give_up_x(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        let gone = beyond(s, x, s.t);
        t.given_up
            .extend(gone.iter().map(|c| s.commits[*c as usize].work.1));
        t.x = Some(s.t);
        t
    }

    /// X lands into T where rwv does not see it, its branch deleted there:
    /// new copies of its commits on T, and no stamp.
    fn land_x_unseen(&self, s: &St, x: u8) -> St {
        let mut t = s.clone();
        let commits = beyond(s, x, merge_base(s, x, s.t));
        let variant = t.commits.len() as u8;
        t.t = replay(&mut t, &commits, s.t, Some(variant));
        t.t_was.insert(t.t);
        t.unseen.extend(numbers(s, x).iter());
        t.x = None;
        t
    }
}

impl Model for OneRunModel {
    type State = St;

    fn initial(&self) -> Vec<(St, String)> {
        let root = Commit {
            parent: 0,
            work: (Owner::T, 0),
            variant: 0,
        };
        vec![(
            St {
                commits: vec![root],
                t: 0,
                x: Some(0),
                s: 0,
                took_in: 0,
                take: None,
                own: Set::default(),
                taken: Set::default(),
                claimed: Set::default(),
                kept: Set::default(),
                gave: Set::default(),
                unseen: Set::default(),
                given_up: Set::default(),
                x_pins: Set::default(),
                t_pins: Set::default(),
                t_was: Set::from_iter([0]),
                next_work: 1,
                steps: self.cfg.steps,
                refused: false,
            },
            "T, X and S at one commit".into(),
        )]
    }

    fn successors(&self, s: &St) -> Vec<(St, String)> {
        let mut out = Vec::new();
        if s.steps == 0 {
            return out;
        }
        let mut base = s.clone();
        base.steps -= 1;
        base.refused = false;
        let s = &base;
        {
            let mut t = s.clone();
            t.t = fresh(&mut t, Owner::T, s.t);
            t.t_was.insert(t.t);
            out.push((t, "T moves".into()));
        }
        {
            let mut t = s.clone();
            t.s = fresh(&mut t, Owner::S, s.s);
            let w = t.commits[t.s as usize].work.1;
            t.own.insert(w);
            out.push((t, "S commits".into()));
        }
        if let Some(x) = s.x {
            let mut t = s.clone();
            t.x = Some(fresh(&mut t, Owner::X, x));
            out.push((t, "X commits".into()));
            out.push((self.take_x(s, x), "S: sync --target X".into()));
            if !ancestor(s, s.s, x) {
                out.push((self.land_into_x(s, x), "S: land --target X".into()));
                out.push((
                    self.land_into_x_aborted(s, x),
                    "S: land --target X, killed once landed, aborted".into(),
                ));
            }
            if !ancestor(s, x, s.t) {
                out.push((self.land_x(s, x, false), "X lands into T".into()));
                out.push((
                    self.land_x(s, x, true),
                    "X lands into T, killed once landed, aborted".into(),
                ));
                out.push((self.give_up_x(s, x), "X: sync --reset-to-target".into()));
                if !ancestor(s, s.t, x) {
                    out.push((self.sync_x(s, x), "X: sync".into()));
                }
                out.push((
                    self.land_x_unseen(s, x),
                    "X lands into T unseen, its branch deleted".into(),
                ));
            }
            let mut t = s.clone();
            t.x = None;
            out.push((t, "X retires, or is abandoned".into()));
        }
        if let Some(take) = s
            .take
            .as_ref()
            .filter(|take| take.shared().next().is_some())
        {
            out.push((self.sync_told_own(s, take), "S: sync --taken-own X".into()));
            out.push((
                self.sync_told_landed(s, take),
                "S: sync --taken-landed X".into(),
            ));
        }
        out.push((self.plain_sync(s), "S: sync".into()));
        out
    }

    fn check(&self, t: &St, _: &str) -> Vec<Violation> {
        let mut found = Vec::new();
        let held = works(t, t.s);
        let (on_s, on_t) = (numbers(t, t.s), numbers(t, t.t));
        let lost = |w: u8| !on_s.contains(w) && !on_t.contains(w) && !t.kept.contains(w);
        for w in t.own.iter() {
            if lost(w) {
                found.push(Violation {
                    kind: "LOSS",
                    key: "S lost work of its own".into(),
                    recovery: None,
                });
            }
        }
        let mut seen = BTreeSet::new();
        for w in &held {
            let told = t.claimed.contains(w.1) || (t.gave.contains(w.1) && t.unseen.contains(w.1));
            if !seen.insert(*w) && !told {
                found.push(Violation {
                    kind: "WRONG-WRITE",
                    key: "S holds a piece of work twice: an old copy replayed onto what landed"
                        .into(),
                    recovery: None,
                });
            }
        }
        for w in t.taken.iter() {
            if lost(w) && !t.given_up.contains(w) {
                found.push(Violation {
                    kind: "LOSS",
                    key: "S dropped X's work T lacks".into(),
                    recovery: None,
                });
            }
        }
        for w in t.claimed.iter() {
            if lost(w) {
                found.push(Violation {
                    kind: "LOSS",
                    key: "S lost work it was told is its own".into(),
                    recovery: None,
                });
            }
        }
        if !t.t_was.contains(t.took_in) {
            found.push(Violation {
                kind: "RECORD-UNTRUTHFUL",
                key: "S's took-in record names a commit T never was".into(),
                recovery: None,
            });
        }
        found.dedup_by(|a, b| a.kind == b.kind && a.key == b.key);
        found
    }

    fn terminal(&self, _: &str) -> bool {
        true
    }

    fn recovery(&self, _: &St) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, _: &St) -> bool {
        false
    }

    fn budget(&self, s: &St) -> Budget {
        [s.steps, 0, 0, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut St, b: Budget) {
        s.steps = b[0];
    }

    fn show(&self, s: &St) -> String {
        format!(
            "T {} X {:?} S {} took-in {} take {:?} S holds {:?}{}",
            s.t,
            s.x,
            s.s,
            s.took_in,
            s.take,
            works(s, s.s),
            if s.refused { " (refused)" } else { "" }
        )
    }
}
