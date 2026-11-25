//! Breadth-first exhaustive exploration of a model's states up to a bound,
//! with every violation replayed into a trace from an initial state.
//!
//! States are stored as 64-bit fingerprints: two distinct states that hash
//! alike merge, so a run can miss a state but never reports one that does
//! not exist. Every reported trace is replayed from its initial state.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

pub struct Violation {
    pub kind: &'static str,
    pub key: String,
    pub recovery: Option<Vec<String>>,
}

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
}

pub struct Limits {
    pub max_states: usize,
    pub traces_per_key: usize,
    pub stop_at: Option<&'static str>,
    /// Print every this-many-th state reached, to see where a space grows.
    pub sample: Option<usize>,
}

pub struct Outcome {
    pub states: usize,
    pub transitions: usize,
    pub bound_hit: bool,
    pub stopped_early: bool,
    pub violations: BTreeMap<&'static str, usize>,
    pub parity: BTreeMap<&'static str, usize>,
    pub pruned: usize,
    pub max_recovery: usize,
    pub elapsed: std::time::Duration,
}

impl Outcome {
    pub fn plus(mut self, o: Outcome) -> Outcome {
        self.states += o.states;
        self.transitions += o.transitions;
        self.bound_hit |= o.bound_hit;
        self.stopped_early |= o.stopped_early;
        for (k, v) in o.violations {
            *self.violations.entry(k).or_default() += v;
        }
        for (k, v) in o.parity {
            *self.parity.entry(k).or_default() += v;
        }
        self.pruned += o.pruned;
        self.max_recovery = self.max_recovery.max(o.max_recovery);
        self.elapsed += o.elapsed;
        self
    }

    pub fn line(&self) -> String {
        format!(
            "states {} transitions {} {} violations {:?} parity {:?} pruned {} max-recovery-steps {} time {:.2?} peak-rss {} MB",
            self.states,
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

fn replay<M: Model>(
    m: &M,
    inits: &[(M::State, String)],
    edges: &[Edge],
    j: u32,
) -> Vec<(String, M::State)> {
    let mut chain = Vec::new();
    let mut c = j;
    while edges[c as usize].parent != u32::MAX {
        chain.push(edges[c as usize].choice);
        c = edges[c as usize].parent;
    }
    let (mut s, name) = inits[edges[c as usize].choice as usize].clone();
    let mut out = vec![(format!("initial: {name}"), s.clone())];
    for ch in chain.into_iter().rev() {
        let (t, l) = m.successors(&s).swap_remove(ch as usize);
        out.push((l, t.clone()));
        s = t;
    }
    out
}

pub fn explore<M: Model>(m: &M, limits: &Limits) -> Outcome {
    let t0 = std::time::Instant::now();
    let inits = m.initial();
    let mut seen: HashSet<u64> = HashSet::new();
    let mut edges: Vec<Edge> = Vec::new();
    let mut q: VecDeque<(u32, M::State)> = VecDeque::new();
    for (k, (s, _)) in inits.iter().enumerate() {
        if seen.insert(fingerprint(s)) {
            edges.push(Edge {
                parent: u32::MAX,
                choice: k as u16,
            });
            q.push_back((edges.len() as u32 - 1, s.clone()));
        }
    }
    let mut out = Outcome {
        states: 0,
        transitions: 0,
        bound_hit: false,
        stopped_early: false,
        violations: BTreeMap::new(),
        parity: BTreeMap::new(),
        pruned: 0,
        max_recovery: 0,
        elapsed: Default::default(),
    };
    let mut shown: HashMap<(&'static str, String), usize> = HashMap::new();
    'bfs: while let Some((i, s)) = q.pop_front() {
        for (ch, (t, label)) in m.successors(&s).into_iter().enumerate() {
            out.transitions += 1;
            if m.pruned(&t) {
                out.pruned += 1;
                continue;
            }
            if seen.contains(&fingerprint(&t)) {
                continue;
            }
            if edges.len() >= limits.max_states {
                out.bound_hit = true;
                break 'bfs;
            }
            seen.insert(fingerprint(&t));
            if limits.sample.is_some_and(|n| edges.len().is_multiple_of(n)) {
                println!("SAMPLE {label} || {}", m.show(&t));
            }
            let j = edges.len() as u32;
            edges.push(Edge {
                parent: i,
                choice: ch as u16,
            });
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
            if !stop_below {
                q.push_back((j, t));
            }
        }
    }
    out.states = edges.len();
    out.elapsed = t0.elapsed();
    out
}
