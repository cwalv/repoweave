//! Breadth-first exhaustive exploration of a model's states up to a bound,
//! with every violation replayed into a trace from an initial state.
//!
//! States are stored as 64-bit fingerprints: two distinct states that hash
//! alike merge, so a run can miss a state but never reports one that does
//! not exist. Every reported trace is replayed from its initial state.
//!
//! Two reductions are the model's to declare, and both default to none.
//! `canonical` maps a state to the representative of its class: the engine
//! stores and expands only representatives. `budget` names the counts of
//! actions a state may still take; the visited set is keyed without them,
//! and a state arriving with a budget an earlier arrival of the same key
//! covers is not expanded again.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hash, Hasher};

pub struct Violation {
    pub kind: &'static str,
    pub key: String,
    pub recovery: Option<Vec<String>>,
}

/// Counts of actions a state may still take, one per kind of action, each
/// at most 15.
pub type Budget = [u8; 8];

pub trait Model {
    type State: Clone + Eq + Hash;

    fn initial(&self) -> Vec<(Self::State, String)>;
    fn successors(&self, s: &Self::State) -> Vec<(Self::State, String)>;
    /// Violations of the reached state `t`; a returned violation whose kind
    /// is terminal stops exploration below `t`.
    fn check(&self, t: &Self::State, label: &str) -> Vec<Violation>;
    fn terminal(&self, kind: &str) -> bool;
    /// Whether a kind fails the run; one that does not is a PARITY the
    /// model counts and states.
    fn counts_against(&self, kind: &str) -> bool {
        let _ = kind;
        true
    }
    /// The length of the advised recovery from `t`, where one applies.
    fn recovery(&self, t: &Self::State) -> Option<Result<usize, Violation>>;
    /// A state beyond the model's bound, counted and not expanded.
    fn pruned(&self, t: &Self::State) -> bool;
    fn show(&self, s: &Self::State) -> String;

    /// Rewrites `s` to the representative of its class. Sound only where
    /// `s` and its representative violate the same kinds, reach the same
    /// kinds by advised recovery, and have successors whose representatives
    /// pair off one to one: a renaming of interchangeable tokens, a
    /// permutation of components no step tells apart, or a field no later
    /// step, check or recovery reads reset to a fixed value. Must leave the
    /// budget as it found it.
    fn canonical(&self, s: &mut Self::State) {
        let _ = s;
    }

    /// The counts of actions `s` may still take. Sound only where a count
    /// never grows along a transition, every transition a count enables is
    /// also enabled with a larger one and keeps its surplus, nothing else
    /// reads the counts (`pruned` may, to cut a transition that overspends
    /// one), and `check` and `recovery` give the same verdict whatever the
    /// counts.
    fn budget(&self, s: &Self::State) -> Budget {
        let _ = s;
        [0; 8]
    }

    fn set_budget(&self, s: &mut Self::State, b: Budget) {
        let _ = (s, b);
    }
}

pub struct Limits {
    pub max_states: usize,
    /// Whether the model's `canonical` and `budget` apply. Off, a run
    /// explores the unreduced space, which is how a reduction is checked.
    pub reduce: bool,
    /// Instead of exploring, hold every state of the unreduced space to the
    /// contracts of `canonical` and `budget` (`check_contracts`).
    pub contracts: bool,
    pub traces_per_key: usize,
    pub stop_at: Option<&'static str>,
    /// Print every this-many-th state reached, to see where a space grows.
    pub sample: Option<usize>,
}

pub struct Outcome {
    pub states: usize,
    pub distinct: usize,
    pub transitions: usize,
    pub bound_hit: bool,
    pub stopped_early: bool,
    pub violations: BTreeMap<&'static str, usize>,
    pub parity: BTreeMap<&'static str, usize>,
    /// Every kind and key found, whatever the count.
    pub keys: BTreeSet<(&'static str, String)>,
    pub pruned: usize,
    pub max_recovery: usize,
    pub frontier: usize,
    /// The first state found breaking a reduction's contract.
    pub breach: Option<String>,
    pub elapsed: std::time::Duration,
}

impl Outcome {
    pub fn plus(mut self, o: Outcome) -> Outcome {
        self.states += o.states;
        self.distinct += o.distinct;
        self.transitions += o.transitions;
        self.bound_hit |= o.bound_hit;
        self.stopped_early |= o.stopped_early;
        for (k, v) in o.violations {
            *self.violations.entry(k).or_default() += v;
        }
        for (k, v) in o.parity {
            *self.parity.entry(k).or_default() += v;
        }
        self.keys.extend(o.keys);
        self.pruned += o.pruned;
        self.max_recovery = self.max_recovery.max(o.max_recovery);
        self.frontier = self.frontier.max(o.frontier);
        self.breach = self.breach.or(o.breach);
        self.elapsed += o.elapsed;
        self
    }

    pub fn line(&self) -> String {
        format!(
            "states {} distinct {} transitions {} {} violations {:?} parity {:?} pruned {} max-recovery-steps {} frontier {} time {:.2?} peak-rss {} MB",
            self.states,
            self.distinct,
            self.transitions,
            if self.bound_hit {
                "BOUND-HIT"
            } else if self.stopped_early {
                "stopped-at-first"
            } else {
                "complete"
            },
            self.violations,
            self.parity,
            self.pruned,
            self.max_recovery,
            self.frontier,
            self.elapsed,
            peak_rss_mb()
        )
    }
}

struct Edge {
    parent: u32,
    choice: u16,
}

pub fn fingerprint<T: Hash>(s: &T) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// The hasher of a table keyed by fingerprints, which are hashes already.
#[derive(Default)]
pub struct Prehashed(u64);

impl Hasher for Prehashed {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*b);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

pub type FingerprintMap<V> = HashMap<u64, V, BuildHasherDefault<Prehashed>>;

/// Names interchangeable tokens by the order a model's `canonical` meets
/// them, so two states that differ only in which token is which name them
/// alike.
#[derive(Default)]
pub struct Renaming(BTreeMap<u8, u8>);

impl Renaming {
    pub fn name(&mut self, id: &mut u8) {
        let next = self.0.len() as u8;
        *id = *self.0.entry(*id).or_insert(next);
    }

    /// Names the members not yet met in their old order, then renames the
    /// set.
    pub fn set(&mut self, ids: &mut BTreeSet<u8>) {
        *ids = std::mem::take(ids)
            .into_iter()
            .map(|mut id| {
                self.name(&mut id);
                id
            })
            .collect();
    }

    /// Whether `id` was met.
    pub fn met(&self, id: u8) -> bool {
        self.0.contains_key(&id)
    }

    /// The first name no token met has.
    pub fn next(&self) -> u8 {
        self.0.len() as u8
    }
}

/// A memo of advised-recovery lengths in fixed memory: each slot holds the
/// last fingerprint that hashed to it, so a lookup can miss a length it was
/// given and never returns one it was not.
pub struct RecoveryCache {
    keys: std::cell::RefCell<Vec<u64>>,
    lens: std::cell::RefCell<Vec<u16>>,
}

impl RecoveryCache {
    pub fn new(slots_log2: u32) -> Self {
        Self {
            keys: std::cell::RefCell::new(vec![0; 1 << slots_log2]),
            lens: std::cell::RefCell::new(vec![0; 1 << slots_log2]),
        }
    }

    fn slot(&self, key: u64) -> usize {
        let log2 = self.keys.borrow().len().trailing_zeros();
        (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - log2)) as usize
    }

    pub fn get(&self, key: u64) -> Option<usize> {
        let i = self.slot(key);
        let stored = self.lens.borrow()[i];
        (stored != 0 && self.keys.borrow()[i] == key).then(|| usize::from(stored - 1))
    }

    pub fn put(&self, key: u64, len: usize) {
        let i = self.slot(key);
        self.keys.borrow_mut()[i] = key;
        self.lens.borrow_mut()[i] = u16::try_from(len + 1).unwrap_or(u16::MAX);
    }
}

impl Default for RecoveryCache {
    fn default() -> Self {
        Self::new(22)
    }
}

pub fn peak_rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|t| {
            t.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

fn pack(b: Budget) -> u32 {
    b.iter().rev().fold(0, |acc, n| {
        assert!(*n < 16, "a budget count above 15: {b:?}");
        acc << 4 | u32::from(*n)
    })
}

fn covers(a: u32, b: u32) -> bool {
    (0..8).all(|i| (a >> (4 * i)) & 15 >= (b >> (4 * i)) & 15)
}

/// A budget that covers every other: the mark of a key no arrival expands.
const SPENT: u32 = u32::MAX;

/// One budget per fingerprint, by open addressing in flat arrays: eight
/// bytes a slot, twelve where the model declares budgets. Fingerprint 0 is
/// stored as 1, the one merge this adds.
struct Table {
    keys: Vec<u64>,
    budgets: Option<Vec<u32>>,
    len: usize,
}

impl Table {
    fn new(log2: u32, budgeted: bool) -> Table {
        Table {
            keys: vec![0; 1 << log2],
            budgets: budgeted.then(|| vec![0; 1 << log2]),
            len: 0,
        }
    }

    fn slot(&self, key: u64) -> usize {
        let log2 = self.keys.len().trailing_zeros();
        let mask = self.keys.len() - 1;
        let mut i = (key >> (64 - log2)) as usize;
        while self.keys[i] != 0 && self.keys[i] != key {
            i = (i + 1) & mask;
        }
        i
    }

    fn find(&self, key: u64) -> Option<usize> {
        let i = self.slot(key.max(1));
        (self.keys[i] != 0).then_some(i)
    }

    fn budget(&self, i: usize) -> u32 {
        self.budgets.as_ref().map_or(0, |b| b[i])
    }

    fn set(&mut self, i: usize, b: u32) {
        match self.budgets.as_mut() {
            Some(budgets) => budgets[i] = b,
            None => assert!(
                b == 0 || b == SPENT,
                "a budget where no initial state had one"
            ),
        }
    }

    fn insert(&mut self, key: u64, b: u32) {
        let key = key.max(1);
        if (self.len + 1) * 8 > self.keys.len() * 7 {
            self.grow();
        }
        let i = self.slot(key);
        if self.keys[i] == 0 {
            self.len += 1;
        }
        self.keys[i] = key;
        self.set(i, b);
    }

    fn grow(&mut self) {
        let log2 = self.keys.len().trailing_zeros() + 1;
        let old = std::mem::replace(self, Table::new(log2, self.budgets.is_some()));
        for (j, k) in old.keys.iter().enumerate() {
            if *k != 0 {
                let i = self.slot(*k);
                self.keys[i] = *k;
                self.set(i, old.budget(j));
                self.len += 1;
            }
        }
    }
}

/// Each key's arrivals no other arrival of it covers. Most keys hold one;
/// the rest are kept apart so the common case costs one slot.
struct Seen {
    first: Table,
    more: FingerprintMap<Vec<u32>>,
}

enum Arrival {
    New,
    Wider,
    Covered,
}

impl Seen {
    fn new(budgeted: bool) -> Seen {
        Seen {
            first: Table::new(16, budgeted),
            more: FingerprintMap::default(),
        }
    }

    fn arrive(&mut self, key: u64, b: u32) -> Arrival {
        let Some(i) = self.first.find(key) else {
            self.first.insert(key, b);
            return Arrival::New;
        };
        let first = self.first.budget(i);
        if covers(first, b) {
            return Arrival::Covered;
        }
        let more = self.more.entry(key).or_default();
        let covered = more.iter().any(|m| covers(*m, b));
        if !covered {
            more.retain(|m| !covers(b, *m));
            if covers(b, first) {
                self.first.set(i, b);
            } else {
                more.push(b);
            }
        }
        if more.is_empty() {
            self.more.remove(&key);
        }
        if covered {
            Arrival::Covered
        } else {
            Arrival::Wider
        }
    }

    fn spend(&mut self, key: u64) {
        if let Some(i) = self.first.find(key) {
            self.first.set(i, SPENT);
        }
        self.more.remove(&key);
    }

    fn len(&self) -> usize {
        self.first.len
    }
}

/// The edges by which every stored state was first reached, in chunks so
/// that growing never copies them.
#[derive(Default)]
struct Edges {
    chunks: Vec<Vec<Edge>>,
    len: usize,
}

const EDGE_CHUNK: usize = 1 << 20;

impl Edges {
    fn push(&mut self, e: Edge) -> u32 {
        if self.len.is_multiple_of(EDGE_CHUNK) {
            self.chunks.push(Vec::with_capacity(EDGE_CHUNK));
        }
        self.chunks.last_mut().expect("pushed above").push(e);
        self.len += 1;
        (self.len - 1) as u32
    }

    fn get(&self, i: u32) -> &Edge {
        let i = i as usize;
        &self.chunks[i / EDGE_CHUNK][i % EDGE_CHUNK]
    }
}

fn key_of<M: Model>(m: &M, t: &mut M::State) -> (u64, u32) {
    let b = m.budget(t);
    m.set_budget(t, [0; 8]);
    let key = fingerprint(&*t);
    m.set_budget(t, b);
    (key, pack(b))
}

fn replay<M: Model>(
    m: &M,
    inits: &[(M::State, String)],
    edges: &Edges,
    j: u32,
) -> Vec<(String, M::State)> {
    let mut chain = Vec::new();
    let mut c = j;
    while edges.get(c).parent != u32::MAX {
        chain.push(edges.get(c).choice);
        c = edges.get(c).parent;
    }
    let (mut s, name) = inits[edges.get(c).choice as usize].clone();
    m.canonical(&mut s);
    let mut out = vec![(format!("initial: {name}"), s.clone())];
    for ch in chain.into_iter().rev() {
        let (mut t, l) = m.successors(&s).swap_remove(ch as usize);
        m.canonical(&mut t);
        out.push((l, t.clone()));
        s = t;
    }
    out
}

/// A model with its reductions left out.
struct Unreduced<'a, M>(&'a M);

impl<M: Model> Model for Unreduced<'_, M> {
    type State = M::State;

    fn initial(&self) -> Vec<(M::State, String)> {
        self.0.initial()
    }
    fn successors(&self, s: &M::State) -> Vec<(M::State, String)> {
        self.0.successors(s)
    }
    fn check(&self, t: &M::State, label: &str) -> Vec<Violation> {
        self.0.check(t, label)
    }
    fn terminal(&self, kind: &str) -> bool {
        self.0.terminal(kind)
    }
    fn counts_against(&self, kind: &str) -> bool {
        self.0.counts_against(kind)
    }
    fn recovery(&self, t: &M::State) -> Option<Result<usize, Violation>> {
        self.0.recovery(t)
    }
    fn pruned(&self, t: &M::State) -> bool {
        self.0.pruned(t)
    }
    fn show(&self, s: &M::State) -> String {
        self.0.show(s)
    }
}

pub fn explore<M: Model>(m: &M, limits: &Limits) -> Outcome {
    if limits.contracts {
        let t0 = std::time::Instant::now();
        let (states, breach) = match check_contracts(m, limits.max_states) {
            Ok(n) => (n, None),
            Err(b) => (0, Some(b)),
        };
        return Outcome {
            states,
            distinct: states,
            transitions: 0,
            bound_hit: states >= limits.max_states,
            stopped_early: breach.is_some(),
            violations: BTreeMap::new(),
            parity: BTreeMap::new(),
            keys: BTreeSet::new(),
            pruned: 0,
            max_recovery: 0,
            frontier: 0,
            breach,
            elapsed: t0.elapsed(),
        };
    }
    if limits.reduce {
        explore_space(m, limits)
    } else {
        explore_space(&Unreduced(m), limits)
    }
}

fn explore_space<M: Model>(m: &M, limits: &Limits) -> Outcome {
    let t0 = std::time::Instant::now();
    let inits = m.initial();
    let budgeted = inits.iter().any(|(s, _)| m.budget(s) != [0; 8]);
    let mut seen = Seen::new(budgeted);
    let mut edges = Edges::default();
    let mut q: VecDeque<(u32, M::State)> = VecDeque::new();
    for (k, (s, _)) in inits.iter().enumerate() {
        let mut s = s.clone();
        m.canonical(&mut s);
        let (key, b) = key_of(m, &mut s);
        if let Arrival::New | Arrival::Wider = seen.arrive(key, b) {
            let j = edges.push(Edge {
                parent: u32::MAX,
                choice: k as u16,
            });
            q.push_back((j, s));
        }
    }
    let mut out = Outcome {
        states: 0,
        distinct: 0,
        transitions: 0,
        bound_hit: false,
        stopped_early: false,
        violations: BTreeMap::new(),
        parity: BTreeMap::new(),
        keys: BTreeSet::new(),
        pruned: 0,
        max_recovery: 0,
        frontier: q.len(),
        breach: None,
        elapsed: Default::default(),
    };
    let mut shown: HashMap<(&'static str, String), usize> = HashMap::new();
    'bfs: while let Some((i, s)) = q.pop_front() {
        for (ch, (mut t, label)) in m.successors(&s).into_iter().enumerate() {
            out.transitions += 1;
            if m.pruned(&t) {
                out.pruned += 1;
                continue;
            }
            m.canonical(&mut t);
            let (key, b) = key_of(m, &mut t);
            let arrival = seen.arrive(key, b);
            if let Arrival::Covered = arrival {
                continue;
            }
            if edges.len >= limits.max_states {
                out.bound_hit = true;
                break 'bfs;
            }
            if limits.sample.is_some_and(|n| edges.len.is_multiple_of(n)) {
                println!("SAMPLE {label} || {}", m.show(&t));
            }
            let j = edges.push(Edge {
                parent: i,
                choice: ch as u16,
            });
            if let Arrival::Wider = arrival {
                q.push_back((j, t));
                out.frontier = out.frontier.max(q.len());
                continue;
            }
            let mut found = m.check(&t, &label);
            match m.recovery(&t) {
                Some(Ok(n)) => out.max_recovery = out.max_recovery.max(n),
                Some(Err(v)) => found.push(v),
                None => {}
            }
            let mut stop_below = false;
            for v in found {
                if m.counts_against(v.kind) {
                    *out.violations.entry(v.kind).or_default() += 1;
                } else {
                    *out.parity.entry(v.kind).or_default() += 1;
                }
                stop_below |= m.terminal(v.kind);
                let n = shown.entry((v.kind, v.key.clone())).or_default();
                *n += 1;
                if *n <= limits.traces_per_key {
                    println!("\n=== {}: {}", v.kind, v.key);
                    for (l, st) in replay(m, &inits, &edges, j) {
                        println!("  {l}\n      {}", m.show(&st));
                    }
                    if let Some(r) = &v.recovery {
                        println!("  -- the advised recovery:");
                        for l in r.iter().take(40) {
                            println!("    {l}");
                        }
                    }
                }
                if limits.stop_at == Some(v.kind) {
                    out.stopped_early = true;
                    break 'bfs;
                }
            }
            if stop_below {
                seen.spend(key);
            } else {
                q.push_back((j, t));
                out.frontier = out.frontier.max(q.len());
            }
        }
    }
    out.keys = shown.into_keys().collect();
    out.states = edges.len;
    out.distinct = seen.len();
    out.elapsed = t0.elapsed();
    out
}

/// What a state's checks and advised recovery find, as kinds.
fn verdict<M: Model>(
    m: &M,
    s: &M::State,
    label: &str,
) -> (BTreeSet<&'static str>, Option<Result<(), &'static str>>) {
    let kinds = m.check(s, label).into_iter().map(|v| v.kind).collect();
    let recovery = m.recovery(s).map(|r| r.map(|_| ()).map_err(|v| v.kind));
    (kinds, recovery)
}

fn successor_keys<M: Model>(m: &M, s: &M::State) -> BTreeMap<u64, Vec<u32>> {
    let mut out: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
    for (mut t, _) in m.successors(s) {
        if m.pruned(&t) {
            continue;
        }
        m.canonical(&mut t);
        let (key, b) = key_of(m, &mut t);
        out.entry(key).or_default().push(b);
    }
    out
}

fn contract_breach<M: Model>(m: &M, s: &M::State, label: &str) -> Option<String> {
    let mut c = s.clone();
    m.canonical(&mut c);
    if m.budget(&c) != m.budget(s) {
        return Some("canonical changed the budget".into());
    }
    if verdict(m, s, label) != verdict(m, &c, label) {
        return Some(format!(
            "the state and its representative are judged apart:\n    {}\n    {}",
            m.show(s),
            m.show(&c)
        ));
    }
    let here = successor_keys(m, s);
    if successor_keys(m, &c) != here {
        return Some(format!(
            "the state and its representative have different successors:\n    {}\n    {}",
            m.show(s),
            m.show(&c)
        ));
    }
    let b = m.budget(s);
    for i in 0..b.len() {
        if b[i] == 0 {
            continue;
        }
        let mut lower = b;
        lower[i] -= 1;
        let mut low = s.clone();
        m.set_budget(&mut low, lower);
        if verdict(m, &low, label) != verdict(m, s, label) {
            return Some(format!("budget count {i} changes what the state is judged"));
        }
        for (key, budgets) in successor_keys(m, &low) {
            let covered = here.get(&key).is_some_and(|hs| {
                budgets
                    .iter()
                    .all(|lb| hs.iter().any(|hb| covers(*hb, *lb)))
            });
            if !covered {
                return Some(format!(
                    "with one less of budget count {i} the state reaches what it cannot: {}",
                    m.show(s)
                ));
            }
        }
    }
    None
}

/// Explores the unreduced space and holds every reached state to the
/// contracts of `canonical` and `budget`: the state and its representative
/// are judged alike and reach the same representatives, and with one less
/// of any count it is judged alike and reaches nothing the state does not
/// reach with at least as much. Returns the states checked, or the first
/// breach.
pub fn check_contracts<M: Model>(m: &M, max_states: usize) -> Result<usize, String> {
    let mut seen: FingerprintMap<()> = FingerprintMap::default();
    let mut q: VecDeque<(M::State, String)> = VecDeque::new();
    for (s, l) in m.initial() {
        if seen.insert(fingerprint(&s), ()).is_none() {
            q.push_back((s, l));
        }
    }
    while let Some((s, label)) = q.pop_front() {
        if let Some(breach) = contract_breach(m, &s, &label) {
            return Err(format!("after `{label}`: {breach}"));
        }
        if m.check(&s, &label).iter().any(|v| m.terminal(v.kind)) {
            continue;
        }
        for (t, l) in m.successors(&s) {
            if m.pruned(&t) || seen.len() >= max_states {
                continue;
            }
            if seen.insert(fingerprint(&t), ()).is_none() {
                q.push_back((t, l));
            }
        }
    }
    Ok(seen.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two counters climb to 4 one at a time; a jump spends one of `j` to
    /// add 2 to a counter at most 4, and a waste spends one for nothing.
    /// A counter at 6 is the violation, so it needs a jump from 4.
    struct Climb {
        jumps: u8,
        symmetric: bool,
    }

    impl Model for Climb {
        type State = (u8, u8, u8);

        fn initial(&self) -> Vec<((u8, u8, u8), String)> {
            vec![((0, 0, self.jumps), "start".into())]
        }
        fn successors(&self, s: &(u8, u8, u8)) -> Vec<((u8, u8, u8), String)> {
            let (a, b, j) = *s;
            let mut out = Vec::new();
            if a < 4 {
                out.push(((a + 1, b, j), "a".into()));
            }
            if b < 4 {
                out.push(((a, b + 1, j), "b".into()));
            }
            if j > 0 && a <= 4 {
                out.push(((a + 2, b, j - 1), "jump a".into()));
            }
            if j > 0 && b <= 4 && self.symmetric {
                out.push(((a, b + 2, j - 1), "jump b".into()));
            }
            if j > 0 {
                out.push(((a, b, j - 1), "waste".into()));
            }
            out
        }
        fn check(&self, t: &(u8, u8, u8), _: &str) -> Vec<Violation> {
            if t.0 == 6 || t.1 == 6 {
                vec![Violation {
                    kind: "LOSS",
                    key: "a counter at 6".into(),
                    recovery: None,
                }]
            } else {
                vec![]
            }
        }
        fn terminal(&self, _: &str) -> bool {
            true
        }
        fn recovery(&self, _: &(u8, u8, u8)) -> Option<Result<usize, Violation>> {
            None
        }
        fn pruned(&self, _: &(u8, u8, u8)) -> bool {
            false
        }
        fn show(&self, s: &(u8, u8, u8)) -> String {
            format!("{s:?}")
        }
        fn canonical(&self, s: &mut (u8, u8, u8)) {
            if self.symmetric && s.1 < s.0 {
                *s = (s.1, s.0, s.2);
            }
        }
        fn budget(&self, s: &(u8, u8, u8)) -> Budget {
            [s.2, 0, 0, 0, 0, 0, 0, 0]
        }
        fn set_budget(&self, s: &mut (u8, u8, u8), b: Budget) {
            s.2 = b[0];
        }
    }

    fn run(m: &Climb, reduce: bool) -> Outcome {
        explore(
            m,
            &Limits {
                max_states: 1000,
                reduce,
                contracts: false,
                traces_per_key: 0,
                stop_at: None,
                sample: None,
            },
        )
    }

    #[test]
    fn a_budget_reduction_finds_what_the_full_space_finds_in_fewer_states() {
        let m = Climb {
            jumps: 2,
            symmetric: false,
        };
        let (full, reduced) = (run(&m, false), run(&m, true));
        assert_eq!(full.keys, reduced.keys);
        assert_eq!(full.keys.len(), 1);
        assert!(
            reduced.distinct < full.distinct,
            "{} {}",
            reduced.distinct,
            full.distinct
        );
    }

    #[test]
    fn a_state_arriving_with_more_budget_than_before_is_expanded_again() {
        let m = Climb {
            jumps: 1,
            symmetric: false,
        };
        let reduced = run(&m, true);
        assert!(reduced.states > reduced.distinct);
        assert_eq!(reduced.keys.len(), 1);
        assert_eq!(run(&m, false).keys, reduced.keys);
    }

    #[test]
    fn a_symmetry_reduction_finds_what_the_full_space_finds_in_fewer_states() {
        let m = Climb {
            jumps: 1,
            symmetric: true,
        };
        let (full, reduced) = (run(&m, false), run(&m, true));
        assert_eq!(full.keys, reduced.keys);
        assert!(reduced.distinct < full.distinct);
    }

    #[test]
    fn the_table_keeps_every_key_and_budget_across_growth() {
        let mut t = Table::new(1, true);
        for k in 0..10_000u64 {
            t.insert(fingerprint(&k), k as u32);
        }
        assert_eq!(t.len, 10_000);
        for k in 0..10_000u64 {
            let i = t.find(fingerprint(&k)).expect("kept");
            assert_eq!(t.budget(i), k as u32);
        }
        assert!(t.find(fingerprint(&10_001u64)).is_none());
    }

    #[test]
    fn the_cache_keeps_apart_keys_that_differ_in_one_bit() {
        let c = RecoveryCache::new(10);
        for k in 0..64u64 {
            c.put(k << 1, 7);
            assert_eq!(c.get(k << 1 | 1), None, "{k}");
            c.put(k << 1 | 1, 9);
            assert_eq!(c.get(k << 1 | 1), Some(9));
        }
    }
}
