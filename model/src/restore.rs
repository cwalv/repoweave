//! `restore_backup` on its own (`RestoreBackup`): a `Paths` restore of the
//! working or the next-commit versions, with or without `merge` and
//! `resolve`, and a `Whole` restore of a restore point no carry names, taken on a
//! branch or detached. Killed between and inside its steps, with the
//! operator editing, staging and moving HEAD before, during and after the
//! call, and finished by running the same restore again.
//!
//! The restore point B was taken at commit O; the checkout stands on its branch at
//! N. Every write compares what stands with the keep-first restore point the
//! marker names: a component that changed since is never written.
//!
//! With `--set-aside` B is a set-aside restore point. A `Paths` restore of every path that
//! leaves nothing of B's other version still to take back journals in its
//! marker that it renames B taken back, and renames it after its writes, only
//! where it left no path: a renamed B is no longer the only home of what it
//! holds, so every version B holds must then stand in the checkout.

use std::collections::BTreeSet;

use crate::content::{
    content, ids_idx, ids_of, initial_edits, merge, rename, rename_idx, Commit, Idx, C, P,
};
use crate::explore::{Budget, Model, Renaming, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Version {
    Working,
    NextCommit,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum What {
    Paths {
        version: Version,
        merge: bool,
        resolve: bool,
    },
    Whole {
        taken_detached: bool,
    },
}

impl What {
    pub fn parse(s: &str, resolve: bool) -> Option<What> {
        let paths = |version, merge| What::Paths {
            version,
            merge,
            resolve,
        };
        Some(match s {
            "working" => paths(Version::Working, false),
            "next-commit" => paths(Version::NextCommit, false),
            "merge" => paths(Version::Working, true),
            "merge-next-commit" => paths(Version::NextCommit, true),
            "whole" => What::Whole {
                taken_detached: false,
            },
            "whole-detached" => What::Whole {
                taken_detached: true,
            },
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    pub files_unchecked: bool,
    pub index_unchecked: bool,
    pub no_keep_first: bool,
    pub conflicted_unrefused: bool,
    pub writes_not_compared: bool,
    pub no_group_rule: bool,
    pub recover_ignores_moved: bool,
    /// The rename runs though the restore left a path.
    pub rename_despite_left: bool,
    /// The rename runs before the restore writes anything.
    pub rename_first: bool,
    /// Whether to rename is held by the call, not journaled in the marker.
    pub rename_unjournaled: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub what: What,
    /// The restore point is a set-aside.
    pub set_aside: bool,
    pub concurrent: bool,
    pub edits: u8,
    pub moves: u8,
    pub kills: u8,
    pub init: (Option<usize>, Option<usize>),
    pub mutants: Mutants,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Pc {
    Start,
    Keep,
    Mark,
    Files(u8),
    Index,
    Rename,
    Head,
    Record,
    Unmark,
    RecoverMarked,
    Recover,
    Abandon,
}

/// The `RestoreBackup` table step each program counter runs.
pub fn table_step(pc: Pc) -> Option<&'static str> {
    match pc {
        Pc::Keep => Some("K"),
        Pc::Mark => Some("M"),
        Pc::Files(_) => Some("W1"),
        Pc::Index => Some("W2"),
        Pc::Rename => Some("N"),
        Pc::Head => Some("W3"),
        Pc::Record => Some("R"),
        Pc::Unmark => Some("U"),
        Pc::Start | Pc::RecoverMarked | Pc::Recover | Pc::Abandon => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Verb {
    Run,
    Abandon,
}

type Snap = ([C; P], [Idx; P]);

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Marker {
    keep_first: Snap,
    renames: bool,
    recovering: bool,
    failed: bool,
}

/// What a restore point's name says it is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Mark {
    Plain,
    SetAside,
    TakenBack,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Proc {
    verb: Verb,
    pc: Pc,
    keep_first: Option<Snap>,
    refused_moved: bool,
    renames: bool,
    left: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    f: [C; P],
    ix: [Idx; P],
    not_compared: [bool; P],
    head: Commit,
    record: bool,
    marker: Option<Marker>,
    lock: bool,
    child: Option<u8>,
    backup: Snap,
    mark: Mark,
    /// The restore under way takes back every version the set-aside holds.
    full: bool,
    /// The operator changed the checkout since the restore under way read it.
    touched: bool,
    kept: BTreeSet<u8>,
    proc: Option<Proc>,
    wrong_write: bool,
    renamed_early: bool,
    untruthful: bool,
    markers_unseen: bool,
    obl: BTreeSet<u8>,
    next_id: u8,
    edits_left: u8,
    moves_left: u8,
    kills: u8,
}

fn base(p: usize) -> C {
    content(Commit::O, p)
}

fn stage0(i: &Idx) -> C {
    match i {
        Idx::Stage0(c) => c.clone(),
        Idx::Unmerged(_, ours, _) => ours.clone(),
    }
}

/// What the keep-first restore point records: for a path the VCS does not compare,
/// the next-commit version stands in for the file, since the VCS reads the
/// file as unchanged.
fn snapshot(s: &S) -> Snap {
    let f = std::array::from_fn(|p| {
        if s.not_compared[p] {
            stage0(&s.ix[p])
        } else {
            s.f[p].clone()
        }
    });
    (f, s.ix.clone())
}

/// The file and next-commit entry the restore writes at a path, `None`
/// where it writes none.
fn targets(what: What, b: &Snap, kf: &Snap, p: usize) -> (Option<C>, Option<Idx>) {
    match what {
        What::Whole { .. } => (Some(b.0[p].clone()), Some(b.1[p].clone())),
        What::Paths {
            version: Version::Working,
            merge: false,
            ..
        } => (Some(b.0[p].clone()), None),
        What::Paths {
            version: Version::NextCommit,
            merge: false,
            ..
        } => (None, Some(b.1[p].clone())),
        What::Paths {
            version: Version::Working,
            merge: true,
            ..
        } => {
            let (m, conflict) = merge(&base(p), &kf.0[p], &b.0[p]);
            let entry = conflict.then(|| Idx::Unmerged(base(p), kf.0[p].clone(), b.0[p].clone()));
            (Some(m), entry)
        }
        What::Paths {
            version: Version::NextCommit,
            merge: true,
            ..
        } => {
            let (ours, theirs) = (stage0(&kf.1[p]), stage0(&b.1[p]));
            let (m, conflict) = merge(&base(p), &ours, &theirs);
            let entry = if conflict {
                Idx::Unmerged(base(p), ours, theirs)
            } else {
                Idx::Stage0(m)
            };
            (None, Some(entry))
        }
    }
}

fn proc(s: &mut S) -> &mut Proc {
    s.proc.as_mut().expect("a step runs inside a live call")
}

fn goto(s: &mut S, pc: Pc) {
    proc(s).pc = pc;
}

fn end(s: &mut S) {
    s.proc = None;
}

fn keep_first(s: &S) -> Snap {
    s.marker
        .as_ref()
        .expect("every write runs under the marker")
        .keep_first
        .clone()
}

fn fail_step(s: &mut S) {
    if let Some(m) = s.marker.as_mut() {
        m.failed = true;
    }
    end(s);
}

fn whole(cfg: &Cfg) -> bool {
    matches!(cfg.what, What::Whole { .. })
}

/// Whether the restore refuses a checkout standing conflicted at a path it
/// names: every `Paths` restore without `resolve`, and every `merge`.
fn refuses_conflicted(cfg: &Cfg) -> bool {
    match cfg.what {
        What::Paths { merge, resolve, .. } => merge || !resolve,
        What::Whole { .. } => false,
    }
}

fn write_file(s: &mut S, p: usize, cfg: &Cfg) -> String {
    let (b, kf) = (s.backup.clone(), keep_first(s));
    let Some(t) = targets(cfg.what, &b, &kf, p).0 else {
        return format!("file {p}: not named");
    };
    if s.not_compared[p] && !cfg.mutants.writes_not_compared {
        left(s);
        return format!("file {p}: not compared by the VCS: left");
    }
    let as_the_vcs_reads_it = if s.not_compared[p] {
        stage0(&s.ix[p])
    } else {
        s.f[p].clone()
    };
    if s.f[p] == t {
        format!("file {p} at the restore point's")
    } else if as_the_vcs_reads_it == kf.0[p] || cfg.mutants.files_unchecked {
        s.f[p] = t;
        format!("file {p} := the restore point's")
    } else {
        left(s);
        format!("file {p} changed since the keep-first restore point: left")
    }
}

fn left(s: &mut S) {
    if let Some(p) = s.proc.as_mut() {
        p.left = true;
    }
}

/// Whether a restore planned from `s` against keep-first `kf` takes back
/// every version the set-aside holds: a `Paths` restore of every path, with
/// the other version standing as the restore point holds it once it has
/// written.
fn takes_back_all(s: &S, cfg: &Cfg, kf: &Snap) -> bool {
    let What::Paths { version, .. } = cfg.what else {
        return false;
    };
    cfg.set_aside
        && s.mark == Mark::SetAside
        && (0..P).all(|p| {
            let (file, entry) = targets(cfg.what, &s.backup, kf, p);
            match version {
                Version::Working => entry.unwrap_or_else(|| s.ix[p].clone()) == s.backup.1[p],
                Version::NextCommit => file.unwrap_or_else(|| s.f[p].clone()) == s.backup.0[p],
            }
        })
}

/// Every version the restore point holds stands in the checkout.
fn all_back(s: &S) -> bool {
    let mut held = BTreeSet::new();
    ids_of(&s.backup.0, &s.backup.1, &mut held);
    let mut here = BTreeSet::new();
    ids_of(&s.f, &s.ix, &mut here);
    held.is_subset(&here)
}

fn rename_taken_back(s: &mut S) -> String {
    if !s.touched && !all_back(s) {
        s.renamed_early = true;
    }
    s.mark = Mark::TakenBack;
    "restore point renamed taken back, in one ref transaction".into()
}

fn after_files(i: u8) -> Pc {
    if (i as usize) + 1 < P {
        Pc::Files(i + 1)
    } else {
        Pc::Index
    }
}

fn step(s: &mut S, cfg: &Cfg) -> String {
    let pr = s.proc.clone().expect("a step runs inside a live call");
    let label = format!("rwv {:?}.{:?}", pr.verb, pr.pc);
    let what: String = match pr.pc {
        Pc::Start => {
            if s.child.is_some() && !cfg.mutants.no_group_rule {
                end(s);
                "busy LeftRunning".into()
            } else if s.lock {
                end(s);
                "busy VcsMark".into()
            } else {
                match pr.verb {
                    Verb::Run if s.marker.is_some() => {
                        goto(s, Pc::RecoverMarked);
                        "the same restore again: takes the marker over".into()
                    }
                    Verb::Run
                        if refuses_conflicted(cfg)
                            && !cfg.mutants.conflicted_unrefused
                            && s.ix.iter().any(|i| matches!(i, Idx::Unmerged(..))) =>
                    {
                        end(s);
                        "a named path stands conflicted: refused".into()
                    }
                    Verb::Run => {
                        goto(s, Pc::Keep);
                        "hold taken; compared".into()
                    }
                    Verb::Abandon if s.marker.is_some() => {
                        goto(s, Pc::Abandon);
                        "recover(Abandon)".into()
                    }
                    Verb::Abandon => {
                        end(s);
                        "nothing interrupted".into()
                    }
                }
            }
        }
        Pc::Keep => {
            let snap = snapshot(s);
            if !cfg.mutants.no_keep_first {
                ids_of(&snap.0, &snap.1, &mut s.kept);
            }
            let full = takes_back_all(s, cfg, &snap);
            s.full = full;
            s.touched = false;
            proc(s).renames = full;
            proc(s).keep_first = Some(snap);
            goto(s, Pc::Mark);
            "keep-first restore point (KeptBeforeRestore)".into()
        }
        Pc::Mark => {
            s.marker = Some(Marker {
                keep_first: pr.keep_first.expect("K before M"),
                renames: pr.renames && !cfg.mutants.rename_unjournaled,
                recovering: false,
                failed: false,
            });
            goto(s, Pc::Files(0));
            if pr.renames && cfg.mutants.rename_first {
                return format!("{label}: marker; {}", rename_taken_back(s));
            }
            "marker".into()
        }
        Pc::Files(i) => {
            let l = write_file(s, i as usize, cfg);
            goto(s, after_files(i));
            l
        }
        Pc::Index => {
            if s.lock {
                fail_step(s);
                return format!("{label}: index.lock exists: StepFailed, interrupted");
            }
            let (b, kf) = (s.backup.clone(), keep_first(s));
            let mut l = Vec::new();
            for p in 0..P {
                let Some(t) = targets(cfg.what, &b, &kf, p).1 else {
                    continue;
                };
                if s.not_compared[p] && !cfg.mutants.writes_not_compared {
                    l.push(format!("entry {p}: not compared by the VCS: left"));
                } else if s.ix[p] == t {
                    l.push(format!("entry {p} at target"));
                } else if s.ix[p] == kf.1[p] || cfg.mutants.index_unchecked {
                    let resolve_named = match cfg.what {
                        What::Paths { resolve, .. } => resolve,
                        What::Whole { .. } => true,
                    };
                    if matches!(s.ix[p], Idx::Unmerged(..))
                        && matches!(t, Idx::Stage0(_))
                        && !resolve_named
                    {
                        s.markers_unseen = true;
                    }
                    s.ix[p] = t;
                    l.push(format!("entry {p} := target"));
                } else {
                    left(s);
                    l.push(format!(
                        "entry {p} changed since the keep-first restore point: left"
                    ));
                }
            }
            goto(s, if whole(cfg) { Pc::Head } else { Pc::Rename });
            l.join("; ")
        }
        Pc::Rename => {
            goto(s, Pc::Unmark);
            let journaled = s.marker.as_ref().is_some_and(|m| m.renames) || pr.renames;
            let renames = journaled && (!pr.left || cfg.mutants.rename_despite_left);
            if !renames || s.mark == Mark::TakenBack {
                "no rename".into()
            } else {
                rename_taken_back(s)
            }
        }
        Pc::Head => match s.head {
            Commit::N => {
                s.head = Commit::O;
                goto(s, Pc::Record);
                "HEAD N -> detached at O by compare-and-swap".into()
            }
            Commit::O => {
                goto(s, Pc::Record);
                "HEAD already at O".into()
            }
            Commit::N2 | Commit::Other => {
                fail_step(s);
                "compare-and-swap refused: StepFailed, interrupted".into()
            }
        },
        Pc::Record => {
            let taken_detached = matches!(
                cfg.what,
                What::Whole {
                    taken_detached: true
                }
            );
            s.record = !taken_detached;
            goto(s, Pc::Unmark);
            if taken_detached {
                "taken detached: no set-back record".into()
            } else {
                "set-back record".into()
            }
        }
        Pc::Unmark => {
            if s.full && !pr.left && s.mark == Mark::SetAside {
                s.untruthful = true;
            }
            s.full = false;
            s.marker = None;
            end(s);
            "unmarked".into()
        }
        Pc::RecoverMarked => {
            if let Some(m) = s.marker.as_mut() {
                m.recovering = true;
            }
            goto(s, Pc::Recover);
            "marker records recovering".into()
        }
        Pc::Recover => {
            let foreign = whole(cfg) && !matches!(s.head, Commit::N | Commit::O);
            if foreign && !cfg.mutants.recover_ignores_moved {
                proc(s).refused_moved = true;
                end(s);
                "refused Moved".into()
            } else {
                if foreign {
                    s.wrong_write = true;
                    s.head = Commit::N;
                }
                goto(s, Pc::Files(0));
                "finish per path against the marker's keep-first restore point".into()
            }
        }
        Pc::Abandon => {
            s.full = false;
            s.marker = None;
            end(s);
            "marker removed; checkout as it stands; the keep-first restore point listed".into()
        }
    };
    format!("{label}: {what}")
}

fn child_step(s: &mut S, cfg: &Cfg) -> String {
    let i = s.child.expect("a running child");
    let l = write_file(s, i as usize, cfg);
    s.child = ((i as usize) + 1 < P).then_some(i + 1);
    format!("git child left running: {l}")
}

fn operator(s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.edits_left > 0 {
        for p in 0..P {
            let mut t = s.clone();
            t.f[p] = C::T(t.next_id, false);
            t.obl.insert(t.next_id);
            t.next_id += 1;
            t.edits_left -= 1;
            out.push((t, format!("operator edits file {p} to T{}", s.next_id)));
        }
    }
    for p in 0..P {
        if !s.not_compared[p] && s.ix[p] != Idx::Stage0(s.f[p].clone()) && !s.lock {
            let mut t = s.clone();
            t.ix[p] = Idx::Stage0(t.f[p].clone());
            out.push((t, format!("operator git add {p}")));
        }
    }
    if s.moves_left > 0 && !s.lock && s.head != Commit::Other {
        let mut t = s.clone();
        t.head = Commit::Other;
        t.moves_left -= 1;
        for i in &s.ix {
            ids_idx(i, &mut t.kept);
        }
        out.push((t, "operator commits, or moves HEAD".into()));
    }
    if s.lock {
        let mut t = s.clone();
        t.lock = false;
        out.push((t, "operator removes index.lock (advised)".into()));
    }
    out
}

fn present(s: &S) -> BTreeSet<u8> {
    let mut out = s.kept.clone();
    ids_of(&s.f, &s.ix, &mut out);
    ids_of(&s.backup.0, &s.backup.1, &mut out);
    out
}

fn release_own(prev: &S, t: &mut S) {
    let pres = present(t);
    t.obl = t
        .obl
        .iter()
        .copied()
        .filter(|i| pres.contains(i) || !prev.obl.contains(i))
        .collect();
}

fn loss(s: &S) -> bool {
    let pres = present(s);
    s.obl.iter().any(|i| !pres.contains(i))
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && s.marker.is_none() && s.child.is_none() && !s.lock
}

/// One path's restore point and what stands there: the restore point's versions are the
/// operator's from before (ids `2p`, `2p+1`), what stands holds later ones
/// (ids `4+2p`, `5+2p`).
#[derive(Clone)]
struct PathStart {
    name: String,
    backup: (C, Idx),
    now: (C, Idx),
    not_compared: bool,
}

fn path_starts(p: usize) -> Vec<PathStart> {
    let o = base(p);
    let mut backups: Vec<(String, C, Idx)> = initial_edits()
        .into_iter()
        .map(|(n, e)| {
            let (w, i) = e((p * 2) as u8);
            let w = if w == C::Abs { o.clone() } else { w };
            let i = if i == C::Abs { o.clone() } else { i };
            (format!("restore point {n}"), w, Idx::Stage0(i))
        })
        .collect();
    backups.push(("restore point deleted".into(), C::Abs, Idx::Stage0(C::Abs)));
    let a = (4 + 2 * p) as u8;
    let nows: Vec<(&str, C, Idx, bool)> = vec![
        ("at O", o.clone(), Idx::Stage0(o.clone()), false),
        ("edited", C::T(a, false), Idx::Stage0(o.clone()), false),
        ("staged", C::T(a, false), Idx::Stage0(C::T(a, false)), false),
        (
            "staged!=working",
            C::T(a + 1, false),
            Idx::Stage0(C::T(a, false)),
            false,
        ),
        (
            "conflicted",
            C::Markers(Box::new(C::T(a, false))),
            Idx::Unmerged(o.clone(), content(Commit::N, p), C::T(a, false)),
            false,
        ),
        ("not compared", C::T(a, false), Idx::Stage0(o.clone()), true),
        ("deleted", C::Abs, Idx::Stage0(C::Abs), false),
    ];
    let mut out = Vec::new();
    for (bn, bw, bi) in &backups {
        for (nn, nw, ni, nc) in &nows {
            out.push(PathStart {
                name: format!("{bn}, now {nn}"),
                backup: (bw.clone(), bi.clone()),
                now: (nw.clone(), ni.clone()),
                not_compared: *nc,
            });
        }
    }
    out
}

pub fn path_start_count() -> usize {
    path_starts(0).len()
}

pub struct RestoreModel {
    cfg: Cfg,
    recovers: std::cell::RefCell<std::collections::HashMap<u64, usize>>,
}

impl RestoreModel {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            recovers: Default::default(),
        }
    }

    fn remember(&self, path: &[u64], total: usize) -> usize {
        let mut known = self.recovers.borrow_mut();
        for (i, key) in path.iter().enumerate() {
            known.insert(*key, total - i);
        }
        total
    }

    /// The advised recovery: run the same `rwv restore-point restore` again, and
    /// after it refuses `Moved`, again under `--abandon-interrupted`;
    /// remove the VCS's own mark once no VCS command runs.
    fn drive(&self, start: &S) -> Result<usize, (Vec<String>, String)> {
        let mut s = start.clone();
        let mut trace = Vec::new();
        let mut seen = BTreeSet::new();
        let mut moved = false;
        let mut path = Vec::new();
        for n in 0..100 {
            if goal(&s) {
                return Ok(self.remember(&path, n));
            }
            let key = crate::explore::fingerprint(&(&s, moved));
            let known = self.recovers.borrow().get(&key).copied();
            if let Some(rest) = known {
                return Ok(self.remember(&path, n + rest));
            }
            path.push(key);
            if !seen.insert((s.clone(), moved)) {
                return Err((trace, "cycle: the advised recovery revisits a state".into()));
            }
            let (t, l) = if s.proc.is_some() {
                let mut t = s.clone();
                let l = step(&mut t, &self.cfg);
                moved |= l.ends_with("refused Moved");
                (t, l)
            } else if s.child.is_some() {
                let mut t = s.clone();
                let l = child_step(&mut t, &self.cfg);
                (t, l)
            } else if s.lock {
                let mut t = s.clone();
                t.lock = false;
                (t, "operator removes index.lock (advised)".into())
            } else {
                let verb = if moved { Verb::Abandon } else { Verb::Run };
                let mut t = s.clone();
                t.proc = Some(Proc {
                    verb,
                    pc: Pc::Start,
                    keep_first: None,
                    refused_moved: false,
                    renames: false,
                    left: false,
                });
                (t, format!("operator runs the restore again ({verb:?})"))
            };
            trace.push(l);
            if loss(&t) {
                return Err((trace, "LOSS during recovery".into()));
            }
            s = t;
        }
        Err((trace, "no convergence in 100 steps".into()))
    }
}

impl Model for RestoreModel {
    type State = S;

    fn budget(&self, s: &S) -> Budget {
        [
            self.cfg.kills.saturating_sub(s.kills),
            s.edits_left,
            s.moves_left,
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
        s.moves_left = b[2];
    }

    fn canonical(&self, s: &mut S) {
        fn snap(x: &mut Snap, r: &mut Renaming) {
            for p in 0..P {
                rename(&mut x.0[p], r);
                rename_idx(&mut x.1[p], r);
            }
        }
        let obl = s.obl.clone();
        s.kept.retain(|t| obl.contains(t));
        let mut r = Renaming::default();
        for p in 0..P {
            rename(&mut s.f[p], &mut r);
            rename_idx(&mut s.ix[p], &mut r);
        }
        snap(&mut s.backup, &mut r);
        if let Some(m) = s.marker.as_mut() {
            snap(&mut m.keep_first, &mut r);
        }
        if let Some(kf) = s.proc.as_mut().and_then(|p| p.keep_first.as_mut()) {
            snap(kf, &mut r);
        }
        let mut both: BTreeSet<u8> = s.obl.intersection(&s.kept).copied().collect();
        r.set(&mut both);
        r.set(&mut s.obl);
        r.set(&mut s.kept);
        s.next_id = r.next();
    }

    fn initial(&self) -> Vec<(S, String)> {
        let starts: [Vec<PathStart>; P] = std::array::from_fn(path_starts);
        let pick = |p: usize, fixed: Option<usize>| -> Vec<PathStart> {
            match fixed {
                Some(i) => vec![starts[p][i].clone()],
                None => starts[p].clone(),
            }
        };
        let mut out = Vec::new();
        for a in pick(0, self.cfg.init.0) {
            for b in pick(1, self.cfg.init.1) {
                let both = [&a, &b];
                let f: [C; P] = std::array::from_fn(|p| both[p].now.0.clone());
                let ix: [Idx; P] = std::array::from_fn(|p| both[p].now.1.clone());
                let backup: Snap = (
                    std::array::from_fn(|p| both[p].backup.0.clone()),
                    std::array::from_fn(|p| both[p].backup.1.clone()),
                );
                let mut obl = BTreeSet::new();
                ids_of(&f, &ix, &mut obl);
                let s = S {
                    f,
                    ix,
                    not_compared: std::array::from_fn(|p| both[p].not_compared),
                    head: Commit::N,
                    record: false,
                    marker: None,
                    lock: false,
                    child: None,
                    backup,
                    mark: if self.cfg.set_aside {
                        Mark::SetAside
                    } else {
                        Mark::Plain
                    },
                    full: false,
                    touched: false,
                    kept: BTreeSet::new(),
                    proc: Some(Proc {
                        verb: Verb::Run,
                        pc: Pc::Start,
                        keep_first: None,
                        refused_moved: false,
                        renames: false,
                        left: false,
                    }),
                    wrong_write: false,
                    renamed_early: false,
                    untruthful: false,
                    markers_unseen: false,
                    obl,
                    next_id: 8,
                    edits_left: self.cfg.edits,
                    moves_left: self.cfg.moves,
                    kills: 0,
                };
                out.push((s, format!("{} / {}", a.name, b.name)));
            }
        }
        out
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let cfg = &self.cfg;
        let mut out = Vec::new();
        match &s.proc {
            Some(pr) => {
                let mut t = s.clone();
                let l = step(&mut t, cfg);
                out.push((t, l));
                let killed_from = out.len();
                let mut k = s.clone();
                k.proc = None;
                out.push((k, "KILL rwv and its git".into()));
                if let Pc::Files(i) = pr.pc {
                    let p = i as usize;
                    let mut c = s.clone();
                    c.proc = None;
                    c.child = Some(i);
                    out.push((c, "KILL rwv alone; its git runs on".into()));
                    let mut w = s.clone();
                    let wrote = write_file(&mut w, p, cfg).ends_with(":= the restore point's");
                    if wrote {
                        let mut d = s.clone();
                        d.f[p] = C::Debris;
                        d.proc = None;
                        out.push((d, format!("KILL inside file {p}'s write (debris)")));
                    }
                }
                if pr.pc == Pc::Index && !s.lock {
                    let mut d = s.clone();
                    d.lock = true;
                    d.proc = None;
                    out.push((d, "KILL inside the index write (index.lock left)".into()));
                }
                for (t, _) in out.iter_mut().skip(killed_from) {
                    t.kills += 1;
                }
            }
            None => {
                for verb in [Verb::Run, Verb::Abandon] {
                    if s.marker.is_some() {
                        let mut t = s.clone();
                        t.proc = Some(Proc {
                            verb,
                            pc: Pc::Start,
                            keep_first: None,
                            refused_moved: false,
                            renames: false,
                            left: false,
                        });
                        out.push((t, format!("operator runs the restore again ({verb:?})")));
                    }
                }
            }
        }
        if s.child.is_some() {
            let mut t = s.clone();
            let l = child_step(&mut t, cfg);
            out.push((t, l));
        }
        if s.proc.is_none() || cfg.concurrent {
            for (mut t, l) in operator(s) {
                release_own(s, &mut t);
                t.touched |= s.proc.is_some() || s.marker.is_some();
                out.push((t, l));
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
        if t.wrong_write {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "recover moved HEAD it did not move".into(),
                recovery: None,
            });
        }
        if t.renamed_early {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: "a set-aside renamed taken back while a version it holds is not in the \
                      checkout"
                    .into(),
                recovery: None,
            });
        }
        if t.untruthful {
            v.push(Violation {
                kind: "RECORD-UNTRUTHFUL",
                key: "a restore that took back every version a set-aside holds left it marked \
                      the only home of them"
                    .into(),
                recovery: None,
            });
        }
        if t.markers_unseen {
            v.push(Violation {
                kind: "MARKERS-UNSEEN",
                key: "a conflicted path's next-commit entry replaced without --resolve".into(),
                recovery: None,
            });
        }
        if t.child.is_some() && t.proc.as_ref().is_some_and(|p| p.pc != Pc::Start) {
            v.push(Violation {
                kind: "RACE",
                key: "a call writes beside the git a killed rwv left running".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some()
            || loss(t)
            || t.wrong_write
            || t.markers_unseen
            || t.renamed_early
            || t.untruthful
        {
            return None;
        }
        Some(self.drive(t).map_err(|(tr, why)| Violation {
            kind: "RECOVERY-FAILS",
            key: why,
            recovery: Some(tr),
        }))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        format!(
            "files {:?} index {:?} not-compared {:?} head {:?}{} marker {}{}{} restore point {:?} kept {:?} obl {:?}",
            s.f,
            s.ix,
            s.not_compared,
            s.head,
            if s.record { " set-back" } else { "" },
            match &s.marker {
                None => "none".to_string(),
                Some(m) => format!(
                    "keep-first {:?}{}{}",
                    m.keep_first,
                    if m.recovering { " recovering" } else { "" },
                    if m.failed { " failed" } else { "" }
                ),
            },
            if s.lock { " index.lock" } else { "" },
            if s.child.is_some() {
                " git-child-running"
            } else {
                ""
            },
            s.backup,
            s.kept,
            s.obl
        )
    }
}

/// Every step of `RestoreBackup`'s table some program counter runs.
pub fn steps_run() -> BTreeSet<&'static str> {
    [
        Pc::Start,
        Pc::Keep,
        Pc::Mark,
        Pc::Files(0),
        Pc::Index,
        Pc::Rename,
        Pc::Head,
        Pc::Record,
        Pc::Unmark,
        Pc::RecoverMarked,
        Pc::Recover,
        Pc::Abandon,
    ]
    .into_iter()
    .filter_map(table_step)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::{self, Operation};

    #[test]
    fn the_explored_steps_are_exactly_the_tables_steps() {
        let table: BTreeSet<_> = tables::steps(Operation::RestoreBackup)
            .iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(steps_run(), table);
    }

    #[test]
    fn each_path_starts_from_every_backup_against_every_standing() {
        assert_eq!(path_start_count(), 8 * 7);
    }

    #[test]
    fn a_merge_keeps_both_sides_where_they_do_not_conflict() {
        let b: Snap = (
            [C::T(0, false), base(1)],
            [Idx::Stage0(base(0)), Idx::Stage0(base(1))],
        );
        let kf: Snap = (
            [C::T(4, false), base(1)],
            [Idx::Stage0(base(0)), Idx::Stage0(base(1))],
        );
        let what = What::parse("merge", false).unwrap();
        let (file, entry) = targets(what, &b, &kf, 0);
        assert_eq!(file, Some(C::Merged(Box::new(C::T(0, false)))));
        assert_eq!(entry, None);
    }
}
