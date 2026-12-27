//! `rwv doctor --migrate`: every arm that finds state an earlier release
//! wrote, run in the order its `after` edges derive, one write a step. No
//! operation record and no abort: a kill anywhere is finished by running the
//! verb again. Three workspaces (the primary, a workweave and a workweave
//! nested under it) share one weave: the old index file, the new index, the
//! lock-driver config and a below-floor row. A current-schema operation
//! holds a workspace's sites except the two resolution arms; an old-schema
//! operation withholds only its starting-state refs. The operator edits and
//! stages the tracked file, runs the lines the verb prints, continues or
//! aborts a current operation, discards an old one and runs `branch
//! set-mode`, between runs and, with `concurrent`, during one.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    /// `after` is ignored: arms run in list order and a choice is printed
    /// whether or not its needs are clear.
    pub list_order: bool,
    /// The index arm removes the old file before it writes the new one.
    pub old_file_first: bool,
    /// The floor is read when the ledger arm's turn comes, after the arms
    /// before it wrote.
    pub floor_per_arm: bool,
    /// A current operation's hold is not read.
    pub held_written: bool,
    /// Any hold withholds the marker and index arms.
    pub resolution_withheld: bool,
    /// An old operation's hold withholds the content arm.
    pub old_op_withholds: bool,
    /// The working file is overwritten with HEAD's transform.
    pub working_from_head: bool,
    /// The refs arm makes a restore point without looking for one holding
    /// the commit.
    pub second_restore_point: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub kills: u8,
    pub edits: u8,
    pub concurrent: bool,
    pub vary: Vary,
    pub nameless: bool,
    pub mutants: Mutants,
}

/// The starting dimensions that take every value; the rest take the value
/// that needs migrating.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vary {
    pub marker: bool,
    pub hold: bool,
    pub file: bool,
    pub ledger: bool,
    pub record: bool,
    pub history: bool,
    pub refs: bool,
    pub index: bool,
    pub driver: bool,
    pub floor: bool,
}

impl Vary {
    pub fn parse(letters: &str) -> Option<Vary> {
        let mut v = Vary::default();
        for c in letters.chars() {
            match c {
                'm' => v.marker = true,
                'h' => v.hold = true,
                'f' => v.file = true,
                'l' => v.ledger = true,
                'r' => v.record = true,
                'y' => v.history = true,
                'x' => v.refs = true,
                'i' => v.index = true,
                'd' => v.driver = true,
                'p' => v.floor = true,
                _ => return None,
            }
        }
        Some(v)
    }
}

const WS: usize = 3;
const ARMS: u8 = 9;

const MARKER: u8 = 0;
const INDEX: u8 = 1;
const OP_RECORD: u8 = 2;
const REFS: u8 = 3;
const CONTENT: u8 = 4;
const DRIVER: u8 = 5;
const LEDGER: u8 = 6;
const RECORDS: u8 = 7;
const HISTORY: u8 = 8;

const NAMES: [&str; ARMS as usize] = [
    "marker-name",
    "index-path",
    "op-record-schema",
    "starting-state-refs",
    "member-keys",
    "lock-driver",
    "digests-format",
    "branch-records",
    "history-unset",
];

const fn bit(arm: u8) -> u16 {
    1 << arm
}

/// The kinds of arm the explorer models. The code maps each of its arms to
/// one, and each of these to the arms it stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shape {
    /// A marker given its name from the records.
    Names,
    /// The index moved to where it is kept now.
    Index,
    /// A choice printed for an old operation record, once the workspace's
    /// content is migrated, and withheld from the refs until none stands.
    ChoiceAfterHolds,
    /// Starting-state refs kept as restore points, after the records.
    RefsAfterRecords,
    /// A tracked file's transform, committed alone, then the working file.
    CommittedContent,
    /// A machine-local file replaced in place.
    UncommittedContent,
    /// Configuration a clone shares.
    Config,
    /// A weave branch's record, written where none stands.
    Record,
    /// A choice printed once the arms its verb reads are clear.
    ChoiceWithNeeds,
}

impl Shape {
    pub const ALL: [Shape; ARMS as usize] = [
        Shape::Names,
        Shape::Index,
        Shape::ChoiceAfterHolds,
        Shape::RefsAfterRecords,
        Shape::CommittedContent,
        Shape::Config,
        Shape::UncommittedContent,
        Shape::Record,
        Shape::ChoiceWithNeeds,
    ];

    fn arm(self) -> u8 {
        match self {
            Shape::Names => MARKER,
            Shape::Index => INDEX,
            Shape::ChoiceAfterHolds => OP_RECORD,
            Shape::RefsAfterRecords => REFS,
            Shape::CommittedContent => CONTENT,
            Shape::Config => DRIVER,
            Shape::UncommittedContent => LEDGER,
            Shape::Record => RECORDS,
            Shape::ChoiceWithNeeds => HISTORY,
        }
    }

    fn of(arm: u8) -> Shape {
        Shape::ALL
            .into_iter()
            .find(|shape| shape.arm() == arm)
            .expect("every arm has a shape")
    }

    fn shapes(set: u16) -> Vec<Shape> {
        Shape::ALL
            .into_iter()
            .filter(|shape| set & bit(shape.arm()) != 0)
            .collect()
    }

    /// The shapes whose sites must be clear before this shape's run,
    /// transitively.
    pub fn after(self) -> Vec<Shape> {
        Self::shapes(after(self.arm()))
    }

    /// The shapes a choice of this shape's verb reads.
    pub fn needs(self) -> Vec<Shape> {
        Self::shapes(needs(self.arm()))
    }

    /// The test pause points the code passes between this shape's writes,
    /// in the order of its steps.
    pub fn pauses(self) -> &'static [&'static str] {
        match self {
            Shape::Names => &["migrate:marker-name:marker"],
            Shape::Index => &["migrate:index-path:index", "migrate:index-path:old-file"],
            Shape::ChoiceAfterHolds | Shape::ChoiceWithNeeds => &[],
            Shape::RefsAfterRecords => &["migrate:starting-state-refs:ref"],
            Shape::CommittedContent => &["migrate:member-keys:manifest"],
            Shape::Config => &[
                "migrate:lock-driver:declaration",
                "migrate:lock-driver:definition",
            ],
            Shape::UncommittedContent => &["migrate:digests-format:ledger"],
            Shape::Record => &["migrate:branch-records:record"],
        }
    }

    /// What the explorer's steps of this shape write, one per step.
    pub fn steps(self) -> &'static [&'static str] {
        match self {
            Shape::Names => &["marker written with its name"],
            Shape::Index => &["the new index written", "the old index file removed"],
            Shape::ChoiceAfterHolds | Shape::ChoiceWithNeeds => &[],
            Shape::RefsAfterRecords => &["restore point taken", "starting-state ref dropped"],
            Shape::CommittedContent => &[
                "HEAD's transform committed",
                "staged text transformed",
                "working file transformed",
            ],
            Shape::Config => &[
                "the current driver definition installed",
                "the superseded driver keys unset",
            ],
            Shape::UncommittedContent => &["ledger replaced"],
            Shape::Record => &["record written"],
        }
    }

    /// The shape the explorer holds for the arm named `name`.
    pub fn named(name: &str) -> Option<Shape> {
        NAMES
            .iter()
            .position(|held| *held == name)
            .map(|arm| Shape::of(arm as u8))
    }
}

/// The arms whose sites must be clear before the arm runs, transitively.
fn after(arm: u8) -> u16 {
    match arm {
        MARKER | CONTENT | DRIVER => 0,
        INDEX => bit(MARKER),
        LEDGER => bit(MARKER) | bit(CONTENT),
        OP_RECORD | RECORDS => bit(MARKER) | bit(INDEX),
        REFS => bit(MARKER) | bit(INDEX) | bit(OP_RECORD),
        _ => bit(MARKER) | bit(INDEX) | bit(CONTENT) | bit(DRIVER) | bit(LEDGER) | bit(RECORDS),
    }
}

/// The arms a printed choice's verb reads. An arm that prints no choice
/// needs none.
fn needs(arm: u8) -> u16 {
    match arm {
        MARKER | INDEX | REFS | CONTENT | DRIVER | LEDGER | RECORDS => 0,
        OP_RECORD => bit(CONTENT),
        _ => bit(CONTENT) | bit(DRIVER) | bit(LEDGER) | bit(RECORDS),
    }
}

fn sites(arm: u8) -> usize {
    if arm == INDEX || arm == DRIVER {
        1
    } else {
        WS
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Marker {
    Current,
    Named,
    Nameless,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Hold {
    None,
    Current,
    Old,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Staged {
    Head,
    Old,
    New,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Ws {
    marker: Marker,
    hold: Hold,
    head_new: bool,
    work_new: bool,
    work_edit: bool,
    edit_made: bool,
    staged: Staged,
    ledger_new: bool,
    record: bool,
    history: bool,
    refs: bool,
    restore_points: u8,
    listed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Pc {
    Scan,
    At(u8, u8, u8),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct S {
    ws: [Ws; WS],
    old_index: bool,
    driver: u8,
    floor: bool,
    proc: Option<Pc>,
    wrong_write: bool,
    bad_line: bool,
    kills: u8,
    edits_left: u8,
}

fn remaining(s: &S, arm: u8, i: usize) -> bool {
    let w = &s.ws[i];
    match arm {
        MARKER => w.marker != Marker::Current && name_available(s, i),
        INDEX => i == 0 && s.old_index,
        OP_RECORD => w.hold == Hold::Old,
        REFS => w.refs,
        CONTENT => !w.head_new || !w.work_new || w.staged == Staged::Old,
        DRIVER => i == 0 && s.driver != 2,
        LEDGER => !w.ledger_new,
        RECORDS => !w.record,
        _ => !w.history,
    }
}

fn arm_remaining(s: &S, arm: u8) -> bool {
    (0..sites(arm)).any(|i| remaining(s, arm, i))
}

fn any_remaining(s: &S, arms: u16) -> bool {
    (0..ARMS).any(|a| arms & bit(a) != 0 && arm_remaining(s, a))
}

fn scan_empty(s: &S) -> bool {
    !s.floor && !any_remaining(s, (1 << ARMS) - 1)
}

fn standing_clean(s: &S) -> bool {
    scan_empty(s) && s.ws.iter().all(|w| w.marker == Marker::Current)
}

fn name_available(s: &S, i: usize) -> bool {
    (s.ws[i].marker == Marker::Named && s.old_index) || s.ws[i].listed
}

fn resolves(s: &S, i: usize) -> bool {
    s.ws[i].marker == Marker::Current && !s.old_index
}

fn content_clear_at(s: &S, i: usize) -> bool {
    !remaining(s, CONTENT, i)
}

fn withheld(cfg: &Cfg, s: &S, arm: u8, i: usize) -> bool {
    let m = &cfg.mutants;
    let hold = s.ws[i].hold;
    if m.resolution_withheld && hold != Hold::None && (arm == MARKER || arm == INDEX) {
        return true;
    }
    if arm == LEDGER && s.ws[i].marker != Marker::Current {
        return true;
    }
    match hold {
        Hold::Current => !m.held_written && arm != MARKER && arm != INDEX && arm != DRIVER,
        Hold::Old => arm == REFS || (m.old_op_withholds && arm == CONTENT),
        Hold::None => false,
    }
}

fn wrote(_cfg: &Cfg, s: &mut S, arm: u8, i: usize) {
    let held = s.ws[i].hold == Hold::Current && arm != MARKER && arm != INDEX && arm != DRIVER;
    if s.floor || held || any_remaining(s, after(arm)) {
        s.wrong_write = true;
    }
}

fn print_choice(cfg: &Cfg, s: &mut S, arm: u8, i: usize) {
    let clear = if arm == OP_RECORD {
        content_clear_at(s, i)
    } else {
        !any_remaining(s, needs(arm))
    };
    if !clear && cfg.mutants.list_order {
        s.bad_line = true;
    }
}

enum Site {
    Skip,
    Wrote(String, Option<u8>),
}

fn site(cfg: &Cfg, s: &mut S, arm: u8, i: usize, sub: u8) -> Site {
    if sub == 0 && (!remaining(s, arm, i) || withheld(cfg, s, arm, i)) {
        return Site::Skip;
    }
    let place = format!("{}: workspace {i}", NAMES[arm as usize]);
    match arm {
        MARKER => {
            if name_available(s, i) {
                wrote(cfg, s, arm, i);
                s.ws[i].marker = Marker::Current;
                Site::Wrote(format!("{place}: {}", Shape::Names.steps()[0]), None)
            } else {
                Site::Skip
            }
        }
        INDEX => {
            let list = |cfg: &Cfg, s: &mut S| {
                wrote(cfg, s, INDEX, 0);
                for w in s.ws.iter_mut() {
                    w.listed |= w.marker == Marker::Current;
                }
            };
            let remove = |cfg: &Cfg, s: &mut S| {
                wrote(cfg, s, INDEX, 0);
                s.old_index = false;
            };
            match (cfg.mutants.old_file_first, sub) {
                (false, 0) => {
                    list(cfg, s);
                    Site::Wrote(Shape::Index.steps()[0].into(), Some(1))
                }
                (false, _) => {
                    remove(cfg, s);
                    Site::Wrote(Shape::Index.steps()[1].into(), None)
                }
                (true, 0) => {
                    remove(cfg, s);
                    Site::Wrote("the old index file removed first".into(), Some(1))
                }
                (true, _) => {
                    list(cfg, s);
                    Site::Wrote("the new index written".into(), None)
                }
            }
        }
        OP_RECORD => {
            print_choice(cfg, s, arm, i);
            Site::Skip
        }
        REFS => {
            if sub == 0 && (cfg.mutants.second_restore_point || s.ws[i].restore_points == 0) {
                wrote(cfg, s, arm, i);
                s.ws[i].restore_points += 1;
                return Site::Wrote(
                    format!("{place}: {}", Shape::RefsAfterRecords.steps()[0]),
                    Some(1),
                );
            }
            wrote(cfg, s, arm, i);
            s.ws[i].refs = false;
            Site::Wrote(
                format!("{place}: {}", Shape::RefsAfterRecords.steps()[1]),
                None,
            )
        }
        CONTENT => {
            let w = s.ws[i];
            if sub == 0 && !w.head_new {
                wrote(cfg, s, arm, i);
                s.ws[i].head_new = true;
                return Site::Wrote(
                    format!("{place}: {}", Shape::CommittedContent.steps()[0]),
                    Some(1),
                );
            }
            if sub <= 1 && w.staged == Staged::Old {
                wrote(cfg, s, arm, i);
                s.ws[i].staged = Staged::New;
                return Site::Wrote(
                    format!("{place}: {}", Shape::CommittedContent.steps()[1]),
                    Some(2),
                );
            }
            if s.ws[i].work_new {
                return Site::Skip;
            }
            wrote(cfg, s, arm, i);
            let w = &mut s.ws[i];
            w.work_new = true;
            if cfg.mutants.working_from_head {
                w.work_edit = false;
            }
            Site::Wrote(
                format!("{place}: {}", Shape::CommittedContent.steps()[2]),
                None,
            )
        }
        DRIVER => {
            if s.driver == 0 {
                wrote(cfg, s, arm, 0);
                s.driver = 1;
                return Site::Wrote(Shape::Config.steps()[0].into(), Some(1));
            }
            if s.driver == 1 {
                wrote(cfg, s, arm, 0);
                s.driver = 2;
                return Site::Wrote(Shape::Config.steps()[1].into(), None);
            }
            Site::Skip
        }
        LEDGER => {
            wrote(cfg, s, arm, i);
            s.ws[i].ledger_new = true;
            Site::Wrote(
                format!("{place}: {}", Shape::UncommittedContent.steps()[0]),
                None,
            )
        }
        RECORDS => {
            if i > 0 && !s.ws[i].listed {
                return Site::Skip;
            }
            wrote(cfg, s, arm, i);
            s.ws[i].record = true;
            Site::Wrote(format!("{place}: {}", Shape::Record.steps()[0]), None)
        }
        _ => {
            print_choice(cfg, s, arm, i);
            Site::Skip
        }
    }
}

fn step(cfg: &Cfg, s: &mut S) -> String {
    loop {
        match s.proc.expect("a live run") {
            Pc::Scan => {
                if s.floor && !cfg.mutants.floor_per_arm {
                    s.proc = None;
                    return "below-floor row found: refused, nothing written".into();
                }
                s.proc = Some(Pc::At(0, 0, 0));
            }
            Pc::At(arm, i, sub) => {
                if arm >= ARMS {
                    s.proc = None;
                    return "the run ends".into();
                }
                if i == 0 && sub == 0 {
                    if arm == LEDGER && s.floor && cfg.mutants.floor_per_arm {
                        s.proc = None;
                        return "below-floor row found after earlier arms wrote: refused".into();
                    }
                    if !cfg.mutants.list_order && any_remaining(s, after(arm)) {
                        s.proc = Some(Pc::At(arm + 1, 0, 0));
                        continue;
                    }
                }
                if usize::from(i) >= sites(arm) {
                    s.proc = Some(Pc::At(arm + 1, 0, 0));
                    continue;
                }
                match site(cfg, s, arm, usize::from(i), sub) {
                    Site::Skip => s.proc = Some(Pc::At(arm, i + 1, 0)),
                    Site::Wrote(label, Some(next)) => {
                        s.proc = Some(Pc::At(arm, i, next));
                        return label;
                    }
                    Site::Wrote(label, None) => {
                        s.proc = Some(Pc::At(arm, i + 1, 0));
                        return label;
                    }
                }
            }
        }
    }
}

fn goal(s: &S) -> bool {
    s.proc.is_none() && scan_empty(s)
}

fn lost(s: &S) -> bool {
    s.ws.iter()
        .any(|w| w.edit_made && !w.work_edit && w.staged == Staged::Head)
}

fn lines(s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    for i in 0..WS {
        let w = s.ws[i];
        if w.hold == Hold::Current && resolves(s, i) {
            let mut t = s.clone();
            t.ws[i].hold = Hold::None;
            out.push((
                t,
                format!("operator continues or aborts workspace {i}'s operation"),
            ));
        }
        if w.hold == Hold::Old && resolves(s, i) && content_clear_at(s, i) {
            let mut t = s.clone();
            t.ws[i].hold = Hold::None;
            out.push((t, format!("operator discards workspace {i}'s old record")));
        }
        if w.marker != Marker::Current && !name_available(s, i) && !s.old_index {
            let mut t = s.clone();
            t.ws[i].marker = Marker::Current;
            t.ws[i].listed = true;
            out.push((
                t,
                format!("operator runs workweave create --dir for workspace {i}"),
            ));
        }
        if !w.history && !any_remaining(s, needs(HISTORY)) {
            let mut t = s.clone();
            t.ws[i].history = true;
            out.push((t, format!("operator sets workspace {i}'s history")));
        }
    }
    out
}

pub struct MigrateModel {
    pub cfg: Cfg,
}

fn values<T: Copy>(vary: bool, all: &[T], pinned: T) -> Vec<T> {
    if vary {
        all.to_vec()
    } else {
        vec![pinned]
    }
}

impl Model for MigrateModel {
    type State = S;

    fn initial(&self) -> Vec<(S, String)> {
        let v = self.cfg.vary;
        let mut markers = vec![Marker::Current, Marker::Named];
        if self.cfg.nameless {
            markers.push(Marker::Nameless);
        }
        let markers = values(v.marker, &markers, Marker::Named);
        let holds = values(v.hold, &[Hold::None, Hold::Current, Hold::Old], Hold::None);
        let files = values(v.file, &[false, true], false);
        let ledgers = values(v.ledger, &[false, true], false);
        let records = values(v.record, &[false, true], false);
        let histories = values(v.history, &[false, true], false);
        let refs = values(v.refs, &[false, true], true);
        let indexes = values(
            v.index,
            &[(true, false), (false, true), (true, true)],
            (true, false),
        );
        let drivers = values(v.driver, &[0u8, 1, 2], 0);
        let floors = values(v.floor, &[false, true], false);

        let mut per_ws = Vec::new();
        for &marker in &markers {
            for &hold in &holds {
                for &file in &files {
                    for &ledger_new in &ledgers {
                        for &record in &records {
                            for &history in &histories {
                                for &r in &refs {
                                    per_ws.push(Ws {
                                        marker,
                                        hold,
                                        head_new: file,
                                        work_new: file,
                                        work_edit: false,
                                        edit_made: false,
                                        staged: Staged::Head,
                                        ledger_new,
                                        record,
                                        history,
                                        refs: r,
                                        restore_points: 0,
                                        listed: false,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        let primary: Vec<Ws> = per_ws
            .iter()
            .map(|w| Ws {
                marker: Marker::Current,
                ..*w
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();

        let mut out = Vec::new();
        for p in &primary {
            for a in &per_ws {
                for b in &per_ws {
                    for &(old_index, new_index) in &indexes {
                        for &driver in &drivers {
                            for &floor in &floors {
                                let mut ws = [*p, *a, *b];
                                for w in ws.iter_mut() {
                                    w.listed = new_index && w.marker != Marker::Nameless;
                                }
                                out.push((
                                    S {
                                        ws,
                                        old_index,
                                        driver,
                                        floor,
                                        proc: None,
                                        wrong_write: false,
                                        bad_line: false,
                                        kills: 0,
                                        edits_left: self.cfg.edits,
                                    },
                                    "a weave an earlier release wrote".to_string(),
                                ));
                            }
                        }
                    }
                }
            }
        }
        out.sort_by(|x, y| x.0.cmp(&y.0));
        out.dedup_by(|x, y| x.0 == y.0);
        out
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut base = s.clone();
        base.wrong_write = false;
        base.bad_line = false;
        let mut out = Vec::new();
        if base.proc.is_some() {
            let mut t = base.clone();
            let l = step(&self.cfg, &mut t);
            out.push((t, l));
            let mut k = base.clone();
            k.proc = None;
            k.kills += 1;
            out.push((k, "KILL rwv".into()));
        } else if !goal(&base) {
            let mut t = base.clone();
            t.proc = Some(Pc::Scan);
            out.push((t, "operator runs rwv doctor --migrate".into()));
        }
        if base.proc.is_some() && !self.cfg.concurrent {
            return out;
        }
        out.extend(lines(&base).into_iter().map(|(mut t, l)| {
            t.proc = base.proc;
            (t, l)
        }));
        if base.floor {
            let mut t = base.clone();
            t.floor = false;
            out.push((t, "operator runs the bridge release's line".into()));
        }
        for i in 0..WS {
            let w = base.ws[i];
            if !w.record && (i == 0 || w.listed) {
                let mut t = base.clone();
                t.ws[i].record = true;
                out.push((t, format!("operator runs branch set-mode in workspace {i}")));
            }
            if base.edits_left == 0 {
                continue;
            }
            if !w.work_edit && !w.edit_made {
                let mut t = base.clone();
                t.ws[i].work_edit = true;
                t.ws[i].edit_made = true;
                t.edits_left -= 1;
                out.push((t, format!("operator edits workspace {i}'s file")));
            }
            if w.work_edit && w.staged == Staged::Head {
                let mut t = base.clone();
                t.ws[i].staged = if w.work_new { Staged::New } else { Staged::Old };
                t.edits_left -= 1;
                out.push((t, format!("operator stages workspace {i}'s file")));
            }
        }
        out
    }

    fn check(&self, t: &S, label: &str) -> Vec<Violation> {
        let mut v = Vec::new();
        if lost(t) {
            v.push(Violation {
                kind: "LOSS",
                key: label.into(),
                recovery: None,
            });
        }
        if t.wrong_write {
            v.push(Violation {
                kind: "WRONG-WRITE",
                key: label.into(),
                recovery: None,
            });
        }
        if t.bad_line {
            v.push(Violation {
                kind: "SPURIOUS-REFUSAL",
                key: "a line printed whose verb refuses".into(),
                recovery: None,
            });
        }
        if t.ws.iter().any(|w| w.restore_points > 1) {
            v.push(Violation {
                kind: "DUPLICATE-BACKUP",
                key: "a second restore point of one commit".into(),
                recovery: None,
            });
        }
        v
    }

    fn terminal(&self, kind: &str) -> bool {
        kind != "RECOVERY-FAILS"
    }

    fn recovery(&self, t: &S) -> Option<Result<usize, Violation>> {
        if t.proc.is_some() || t.floor || lost(t) {
            return None;
        }
        let mut s = t.clone();
        for round in 0..12 {
            if standing_clean(&s) {
                return Some(Ok(round));
            }
            let before = s.clone();
            s.proc = Some(Pc::Scan);
            while s.proc.is_some() {
                step(&self.cfg, &mut s);
            }
            for (next, _) in lines(&s) {
                s = next;
            }
            s.wrong_write = false;
            s.bad_line = false;
            if s == before {
                break;
            }
        }
        if standing_clean(&s) {
            return Some(Ok(12));
        }
        Some(Err(Violation {
            kind: "RECOVERY-FAILS",
            key: "running the verb again and each printed line does not reach an empty scan".into(),
            recovery: None,
        }))
    }

    fn pruned(&self, t: &S) -> bool {
        t.kills > self.cfg.kills
    }

    fn show(&self, s: &S) -> String {
        let ws: Vec<String> =
            s.ws.iter()
                .map(|w| {
                    format!(
                        "{:?}/{:?}/h{}w{}e{}{:?}/l{}r{}y{}x{}p{}/L{}",
                        w.marker,
                        w.hold,
                        u8::from(w.head_new),
                        u8::from(w.work_new),
                        u8::from(w.work_edit),
                        w.staged,
                        u8::from(w.ledger_new),
                        u8::from(w.record),
                        u8::from(w.history),
                        u8::from(w.refs),
                        w.restore_points,
                        u8::from(w.listed)
                    )
                })
                .collect();
        format!(
            "{} old-index {} driver {} floor {} proc {:?}",
            ws.join(" | "),
            s.old_index,
            s.driver,
            s.floor,
            s.proc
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
