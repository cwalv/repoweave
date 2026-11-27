//! `rwv adopt`: a project of another weave moved, with its member clones,
//! into this weave under the operation's record (owner at the destination,
//! leases at the source and at each of the project's workweaves). The
//! source's surfacing is taken down, each member clone and then the project
//! repo moved, each moved store's checkouts relinked, each workweave's marker
//! re-pointed, and the destination surfaced. A move is a rename, or across
//! filesystems a copy into a staging directory, verified and renamed into
//! place, then the source removed. rwv is killed between any two steps and
//! inside a copy; the operator edits a clone wherever one stands while no
//! verb runs, and, where a kill left both copies of one standing and they
//! differ, merges them by hand into the copy they keep. `--continue` goes on,
//! `rwv abort` moves everything back in reverse order.

use std::collections::BTreeSet;

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// A move meeting both copies standing removes its source without
    /// comparing them.
    pub both_unchecked: bool,
    /// A move meeting a staging directory a kill left takes it as the whole
    /// copy.
    pub staging_trusted: bool,
    /// Abort leaves the workweaves' markers naming the destination.
    pub abort_skips_repoint: bool,
    /// A copy removes its source before the verified copy is renamed into
    /// place.
    pub remove_before_rename: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub members: u8,
    pub cross_fs: bool,
    pub kills: u8,
    pub edits: u8,
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Side {
    Src,
    Dst,
}

impl Side {
    fn other(self) -> Side {
        match self {
            Side::Src => Side::Dst,
            Side::Dst => Side::Src,
        }
    }
}

/// One copy of a clone: the operator's edits it holds, or a copy a kill cut
/// short.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Copy {
    Whole(BTreeSet<u8>),
    Partial,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Item {
    src: Option<Copy>,
    dst: Option<Copy>,
    /// The staging directory beside the side a copy goes to.
    staging: Option<Copy>,
}

impl Item {
    fn at(&self, side: Side) -> &Option<Copy> {
        match side {
            Side::Src => &self.src,
            Side::Dst => &self.dst,
        }
    }

    fn at_mut(&mut self, side: Side) -> &mut Option<Copy> {
        match side {
            Side::Src => &mut self.src,
            Side::Dst => &mut self.dst,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    Run,
    Continue,
    Abort,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Start,
    SourceLeft,
    Move(u8),
    Staged(u8),
    Copied(u8),
    Renamed(u8),
    Relink,
    Repoint,
    Surface,
    Drop,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    /// The members, then the project repo.
    items: Vec<Item>,
    /// Where the source root's links into the project, and the destination's
    /// surfacing, stand.
    surfaced: Option<Side>,
    /// Where each moved store's checkouts link.
    links: Side,
    /// Where the workweaves' markers and index parents point.
    markers: Side,
    record: bool,
    proc: Option<(Verb, Pc)>,
    /// The verb ended on two copies that differ, naming both.
    occupied: bool,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    kills: u8,
    wrong: Option<&'static str>,
}

fn goto(s: &mut S, pc: Pc) {
    if let Some(p) = s.proc.as_mut() {
        p.1 = pc;
    }
}

fn to(verb: Verb) -> Side {
    match verb {
        Verb::Abort => Side::Src,
        Verb::Run | Verb::Continue => Side::Dst,
    }
}

/// The step after the `i`th move: the next item, members before the
/// project either way, then the relink.
fn after_move(s: &S, i: u8) -> Pc {
    if (i as usize) + 1 < s.items.len() {
        Pc::Move(i + 1)
    } else {
        Pc::Relink
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    let (verb, pc) = s.proc.expect("a live verb");
    let dest = to(verb);
    let from = dest.other();
    match pc {
        Pc::Start => match verb {
            Verb::Run => {
                s.record = true;
                goto(s, Pc::SourceLeft);
                "the record at the destination, leases at the source and each workweave".into()
            }
            Verb::Continue | Verb::Abort if !s.record => {
                s.proc = None;
                "no operation stands".into()
            }
            Verb::Continue => {
                s.occupied = false;
                goto(s, Pc::SourceLeft);
                "continue".into()
            }
            Verb::Abort => {
                s.occupied = false;
                if s.surfaced == Some(Side::Dst) {
                    s.surfaced = None;
                }
                goto(s, Pc::Repoint);
                "abort: the destination's surfacing taken down".into()
            }
        },
        Pc::SourceLeft => {
            if s.surfaced == Some(Side::Src) {
                s.surfaced = None;
            }
            goto(s, Pc::Move(0));
            "the source's links and its .rwv-active naming the project removed".into()
        }
        Pc::Move(i) => {
            let it = &mut s.items[i as usize];
            if it.staging.is_some() && !cfg.mutants.staging_trusted {
                it.staging = None;
            }
            match (it.at(from).clone(), it.at(dest).clone()) {
                (None, Some(_)) => {
                    it.staging = None;
                    goto(s, after_move(s, i));
                    format!("item {i}: already at the {dest:?}")
                }
                (Some(a), Some(b)) => {
                    if a == b || cfg.mutants.both_unchecked {
                        *s.items[i as usize].at_mut(from) = None;
                        goto(s, after_move(s, i));
                        format!("item {i}: both copies stand and match: the {from:?} removed")
                    } else {
                        s.occupied = true;
                        s.proc = None;
                        format!("item {i}: both copies stand and differ: refused, naming both")
                    }
                }
                (Some(_), None) if it.staging.is_some() => {
                    goto(s, Pc::Copied(i));
                    format!("item {i}: the staging directory a kill left taken as the copy")
                }
                (Some(c), None) if !cfg.cross_fs => {
                    *it.at_mut(dest) = Some(c);
                    *it.at_mut(from) = None;
                    goto(s, after_move(s, i));
                    format!("item {i}: renamed to the {dest:?}")
                }
                (Some(_), None) => {
                    it.staging = Some(Copy::Partial);
                    goto(s, Pc::Staged(i));
                    format!("item {i}: copy into the staging directory begun")
                }
                (None, None) => {
                    s.wrong = Some("a move found its clone at neither side");
                    s.proc = None;
                    format!("item {i}: at neither side")
                }
            }
        }
        Pc::Staged(i) => {
            let it = &mut s.items[i as usize];
            it.staging = it.at(from).clone();
            goto(s, Pc::Copied(i));
            format!("item {i}: copied and verified in staging")
        }
        Pc::Copied(i) => {
            if cfg.mutants.remove_before_rename {
                *s.items[i as usize].at_mut(from) = None;
                goto(s, Pc::Renamed(i));
                return format!("item {i}: the source removed before the rename");
            }
            let it = &mut s.items[i as usize];
            *it.at_mut(dest) = it.staging.take();
            goto(s, Pc::Renamed(i));
            format!("item {i}: the verified copy renamed into place")
        }
        Pc::Renamed(i) => {
            let it = &mut s.items[i as usize];
            if cfg.mutants.remove_before_rename {
                *it.at_mut(dest) = it.staging.take();
            } else {
                *it.at_mut(from) = None;
            }
            goto(s, after_move(s, i));
            format!("item {i}: done at the {dest:?}")
        }
        Pc::Relink => {
            s.links = dest;
            goto(
                s,
                match verb {
                    Verb::Abort => Pc::Surface,
                    Verb::Run | Verb::Continue => Pc::Repoint,
                },
            );
            format!("each moved store's checkouts relinked at the {dest:?}")
        }
        Pc::Repoint => {
            if !(verb == Verb::Abort && cfg.mutants.abort_skips_repoint) {
                s.markers = dest;
            }
            goto(
                s,
                match verb {
                    Verb::Abort => Pc::Move(0),
                    Verb::Run | Verb::Continue => Pc::Surface,
                },
            );
            format!("each workweave's marker and index parent at the {dest:?}")
        }
        Pc::Surface => {
            s.surfaced = Some(dest);
            goto(s, Pc::Drop);
            format!("surfaced at the {dest:?}")
        }
        Pc::Drop => {
            s.record = false;
            s.proc = None;
            "the record and leases cleared".into()
        }
    }
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out = BTreeSet::new();
    for it in &s.items {
        for c in [&it.src, &it.dst].into_iter().flatten() {
            if let Copy::Whole(t) = c {
                out.extend(t.iter().copied());
            }
        }
    }
    out
}

fn loss(s: &S) -> bool {
    !s.obl.is_subset(&present(s))
}

/// With no operation standing, the weave reads as one: every clone whole on
/// one side, and the links, markers and surfacing all naming it.
fn incoherent(s: &S) -> Option<&'static str> {
    if s.proc.is_some() || s.record {
        return None;
    }
    let side = if s
        .items
        .iter()
        .all(|it| it.src.is_some() && it.dst.is_none())
    {
        Side::Src
    } else if s
        .items
        .iter()
        .all(|it| it.dst.is_some() && it.src.is_none())
    {
        Side::Dst
    } else {
        return Some("the operation ended with clones on both sides");
    };
    if s.items
        .iter()
        .any(|it| matches!(it.at(side), Some(Copy::Partial)))
    {
        return Some("a copy a kill cut short stands as the clone");
    }
    if s.links != side || s.markers != side || s.surfaced != Some(side) {
        return Some("a link, marker or surfacing names the side the project is not on");
    }
    None
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && !s.record
}

pub struct AdoptModel {
    pub cfg: Cfg,
}

impl AdoptModel {
    fn drive(&self, from: &S, verb: Verb) -> Result<usize, String> {
        let mut s = from.clone();
        let mut n = 0;
        while !goal(&s) {
            if n > 80 {
                return Err("does not end".into());
            }
            if s.proc.is_none() {
                if s.occupied {
                    if !merge(&mut s) {
                        return Err("both copies differ and neither can be kept whole".into());
                    }
                    n += 1;
                    continue;
                }
                s.proc = Some((verb, Pc::Start));
            }
            step(&self.cfg, &mut s);
            if loss(&s) || s.wrong.is_some() {
                return Err("loses a version or writes wrong".into());
            }
            n += 1;
        }
        match incoherent(&s) {
            Some(w) => Err(w.into()),
            None => Ok(n),
        }
    }
}

/// The operator's hand merge of two differing copies into the destination's
/// side of the move it advised: both edits kept in one copy, the other
/// removed.
fn merge(s: &mut S) -> bool {
    for it in s.items.iter_mut() {
        if let (Some(Copy::Whole(a)), Some(Copy::Whole(b))) = (&it.src, &it.dst) {
            if a != b {
                let both: BTreeSet<u8> = a.union(b).copied().collect();
                it.dst = Some(Copy::Whole(both));
                it.src = None;
                s.occupied = false;
                return true;
            }
        }
    }
    false
}

impl Model for AdoptModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let item = Item {
            src: Some(Copy::Whole(BTreeSet::new())),
            dst: None,
            staging: None,
        };
        let n = self.cfg.members.clamp(1, 2) as usize + 1;
        vec![(
            S {
                items: vec![item; n],
                surfaced: Some(Side::Src),
                links: Side::Src,
                markers: Side::Src,
                record: false,
                proc: Some((Verb::Run, Pc::Start)),
                occupied: false,
                obl: BTreeSet::new(),
                next_id: 0,
                edits_left: self.cfg.edits,
                kills: 0,
                wrong: None,
            },
            format!(
                "{} member(s) and the project at the source, {}",
                n - 1,
                if self.cfg.cross_fs {
                    "across filesystems"
                } else {
                    "one filesystem"
                }
            ),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut out = Vec::new();
        match s.proc {
            Some(_) => {
                let mut t = s.clone();
                let l = step(&self.cfg, &mut t);
                out.push((t, l));
                let mut k = s.clone();
                k.proc = None;
                k.kills += 1;
                out.push((k, "KILL rwv".into()));
            }
            None => {
                if s.record && !s.occupied {
                    for (verb, l) in [
                        (Verb::Continue, "operator runs --continue"),
                        (Verb::Abort, "operator runs rwv abort"),
                    ] {
                        let mut t = s.clone();
                        t.proc = Some((verb, Pc::Start));
                        out.push((t, l.into()));
                    }
                }
                if s.occupied {
                    let mut t = s.clone();
                    if merge(&mut t) {
                        out.push((t, "operator merges the two copies by hand".into()));
                    }
                }
                if s.edits_left > 0 {
                    for (i, it) in s.items.iter().enumerate() {
                        for side in [Side::Src, Side::Dst] {
                            if let Some(Copy::Whole(set)) = it.at(side) {
                                let mut t = s.clone();
                                let mut set = set.clone();
                                set.insert(t.next_id);
                                *t.items[i].at_mut(side) = Some(Copy::Whole(set));
                                t.obl.insert(t.next_id);
                                t.next_id += 1;
                                t.edits_left -= 1;
                                out.push((
                                    t,
                                    format!(
                                        "operator edits item {i} at the {side:?} as T{}",
                                        s.next_id
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if loss(t) {
            v.push(Violation {
                kind: "LOSS",
                key: label.split(':').next().unwrap_or(label).into(),
                recovery: None,
            });
        }
        if let Some(w) = t.wrong.or_else(|| incoherent(t)) {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: w.into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || !t.record || loss(t) || t.wrong.is_some() {
            return None;
        }
        let mut longest = 0;
        for verb in [Verb::Continue, Verb::Abort] {
            match self.drive(t, verb) {
                Ok(n) => longest = longest.max(n),
                Err(why) => {
                    return Some(Err(Violation {
                        kind: "RECOVERY-FAILS",
                        key: format!("{verb:?}: {why}"),
                        recovery: None,
                    }))
                }
            }
        }
        Some(Ok(longest))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "record {} items {:?} links {:?} markers {:?} surfaced {:?} occupied {}",
            s.record, s.items, s.links, s.markers, s.surfaced, s.occupied
        )
    }

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
            0,
            0,
            0,
            0,
            0,
            0,
        ]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.kills = self.cfg.kills - b[0];
        s.edits_left = b[1];
    }
}
