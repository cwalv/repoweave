//! One checkout's hold and marker as other processes see them: a writer A
//! runs a bracketed write whose VCS step is a child process it leads, while
//! readers (`rwv status`, `rwv doctor`) probe the checkout and other writers
//! (`recover`, `doctor --fix`, a landing) try to write it. A may be killed
//! at any step, its child left running; the child may leave a hook's job in
//! its group. The hold is a lock, or, on a filesystem without one, the
//! marker's holder body read by the pid-and-host rule.
//!
//! What a reader reads, and when another writer writes, is held to the
//! processes that still run: `interrupted` only once A and the child it
//! leads have ended, `busy` only while one of them (or a live writer) runs
//! or the holder is on a host this one cannot check; no write while another
//! still writes.

use crate::explore::{Budget, Model, Violation};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Apc {
    Start,
    Held,
    Marked,
    Forked,
    Named,
    Led,
    Waited,
    Unmarked,
    Done,
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Child {
    None,
    Blocked,
    RunningGit,
    Exited,
    ExitedNoGit,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Wpc {
    Idle,
    Held,
    Checked,
    Writing,
    Written,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Reading {
    Clean,
    Interrupted,
    BusyRwv,
    BusyLeftRunning,
    BusyUnreachable,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Last {
    Fine,
    WrongRead(&'static str),
    Race(&'static str),
    GitUnnamed,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct S {
    a: Apc,
    a_alive: bool,
    child: Child,
    hook_job: bool,
    marker: bool,
    group_named: bool,
    /// Who holds the lock exclusively: 0 none, 1 A, 2+k writer k.
    exclusive: u8,
    /// Without locks, whose holder body stands: 0 none, 1 A, 2+k writer k.
    body: u8,
    /// A reader midway through a probe that takes the lock exclusively.
    probing: Option<u8>,
    writers: [Wpc; 2],
    readers_left: u8,
    kills_left: u8,
    /// A child another thread of A forked, holding a copy of every
    /// descriptor A has, the hold's included, until it execs.
    forked: bool,
    /// A's hold ended without an unlock, as a kill ends it, and the forked
    /// child's copy keeps the lock.
    lingering: bool,
    forks_left: u8,
    last: Last,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Mutants {
    pub no_group_rule: bool,
    pub exclusive_probe: bool,
    pub write_without_hold: bool,
    pub git_before_handshake: bool,
    pub other_host_gone: bool,
    pub group_members_count: bool,
    /// A writer's read of its own checkout under its own hold takes the
    /// lock test, as a reader's does.
    pub own_read_lock_test: bool,
    /// Releasing the hold closes its file without unlocking the open
    /// description, so a forked child's copy keeps the lock.
    pub close_without_unlock: bool,
    /// A verb judging a checkout reads it without the busy test, so a
    /// checkout another live process holds reads idle.
    pub busy_read_idle: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub readers: u8,
    pub writers: u8,
    pub kills: u8,
    /// Forks another thread of A makes while A holds the checkout.
    pub forks: u8,
    pub hook_job: bool,
    /// The filesystem has no advisory locks: the marker's holder body decides.
    pub unavailable: bool,
    /// With `unavailable`, A runs on another host.
    pub other_host: bool,
    pub mutants: Mutants,
}

impl Cfg {
    fn locks(&self) -> bool {
        !self.unavailable
    }
}

/// A's write is under way and A still runs.
fn a_holds(s: &S) -> bool {
    s.a_alive && !matches!(s.a, Apc::Start | Apc::Done | Apc::Refused)
}

fn leader_runs(s: &S) -> bool {
    matches!(s.child, Child::Blocked | Child::RunningGit)
}

fn any_group_member_runs(s: &S) -> bool {
    leader_runs(s) || s.hook_job
}

/// Whether A's holder body names a process this host shows gone.
fn holder_gone(s: &S, cfg: &Cfg) -> bool {
    match (cfg.other_host, cfg.mutants.other_host_gone) {
        (true, false) => false,
        (true, true) => true,
        (false, _) => !s.a_alive,
    }
}

fn group_busy(s: &S, cfg: &Cfg) -> bool {
    if cfg.mutants.no_group_rule || !s.group_named {
        return false;
    }
    match cfg.mutants.group_members_count {
        true => any_group_member_runs(s),
        false => leader_runs(s),
    }
}

/// What a probe reads now.
fn read(s: &S, cfg: &Cfg) -> Reading {
    if cfg.mutants.busy_read_idle {
        return match s.marker {
            true => Reading::Interrupted,
            false => Reading::Clean,
        };
    }
    if cfg.locks() {
        if s.exclusive != 0 || s.probing.is_some() {
            return Reading::BusyRwv;
        }
    } else if s.body >= 2 {
        return Reading::BusyRwv;
    } else if s.body == 1 && !holder_gone(s, cfg) {
        return match cfg.other_host {
            true => Reading::BusyUnreachable,
            false => Reading::BusyRwv,
        };
    }
    if !s.marker {
        return Reading::Clean;
    }
    match group_busy(s, cfg) {
        true => Reading::BusyLeftRunning,
        false => Reading::Interrupted,
    }
}

/// Whether `r` misreads the processes that run.
fn misread(s: &S, cfg: &Cfg, r: Reading) -> Option<&'static str> {
    let writing = s.writers.iter().any(|w| *w != Wpc::Idle && *w != Wpc::Done);
    let may_still_write = a_holds(s) || s.child == Child::RunningGit || writing;
    let any_process = may_still_write || s.child == Child::Blocked || (s.lingering && !s.a_alive);
    match r {
        Reading::Interrupted if may_still_write => {
            Some("interrupted while a process may still write there")
        }
        Reading::Clean if may_still_write => Some("idle while a process may still write there"),
        Reading::BusyRwv | Reading::BusyLeftRunning
            if !any_process && !(cfg.unavailable && cfg.other_host) =>
        {
            Some("busy once every process that wrote there has ended")
        }
        _ => None,
    }
}

fn may_take(s: &S, cfg: &Cfg) -> bool {
    if cfg.locks() {
        s.exclusive == 0 && s.probing.is_none()
    } else {
        s.body == 0 || (s.body == 1 && holder_gone(s, cfg))
    }
}

fn a_steps(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if !s.a_alive {
        return out;
    }
    let mut t = s.clone();
    let label = format!("A {:?}", s.a);
    match s.a {
        Apc::Start => {
            if !may_take(s, cfg) || s.marker {
                t.a = Apc::Refused;
            } else {
                t.a = Apc::Held;
                match cfg.locks() {
                    true => t.exclusive = 1,
                    false => t.body = 1,
                }
            }
        }
        Apc::Held => {
            t.marker = true;
            t.a = Apc::Marked;
        }
        Apc::Marked => {
            t.child = match cfg.mutants.git_before_handshake {
                true => Child::RunningGit,
                false => Child::Blocked,
            };
            t.a = Apc::Forked;
        }
        Apc::Forked => {
            t.group_named = true;
            t.a = Apc::Named;
        }
        Apc::Named => {
            if t.child == Child::Blocked {
                t.child = Child::RunningGit;
            }
            t.a = Apc::Led;
        }
        Apc::Led => {
            if leader_runs(s) {
                return out;
            }
            t.a = Apc::Waited;
        }
        Apc::Waited => {
            t.marker = false;
            t.group_named = false;
            t.a = Apc::Unmarked;
        }
        Apc::Unmarked => {
            if t.exclusive == 1 {
                match s.forked && cfg.locks() && cfg.mutants.close_without_unlock {
                    true => t.lingering = true,
                    false => t.exclusive = 0,
                }
            }
            if t.body == 1 {
                t.body = 0;
            }
            t.a = Apc::Done;
        }
        Apc::Done | Apc::Refused => return out,
    }
    out.push((t, label));
    out
}

fn kill_a(s: &S) -> Vec<(S, String)> {
    if s.kills_left == 0 || !a_holds(s) {
        return vec![];
    }
    let mut t = s.clone();
    t.a_alive = false;
    t.kills_left -= 1;
    if t.exclusive == 1 {
        match s.forked {
            true => t.lingering = true,
            false => t.exclusive = 0,
        }
    }
    vec![(t, format!("kill rwv A at {:?}", s.a))]
}

fn child_steps(s: &S) -> Vec<(S, String)> {
    let mut out = Vec::new();
    match s.child {
        Child::Blocked if !s.a_alive => {
            let mut t = s.clone();
            t.child = Child::ExitedNoGit;
            out.push((
                t,
                "child reads end of file and exits without running git".into(),
            ));
        }
        Child::RunningGit => {
            let mut t = s.clone();
            t.child = Child::Exited;
            out.push((t, "git exits".into()));
        }
        _ => {}
    }
    if s.hook_job {
        let mut t = s.clone();
        t.hook_job = false;
        out.push((t, "the hook's job exits".into()));
    }
    out
}

fn fork_steps(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.forked {
        let mut t = s.clone();
        t.forked = false;
        if t.lingering {
            t.lingering = false;
            t.exclusive = 0;
        }
        out.push((
            t,
            "the forked child execs, closing its copy of the hold".into(),
        ));
    } else if s.forks_left > 0 && a_holds(s) && s.exclusive == 1 && !s.lingering {
        let mut t = s.clone();
        t.forked = true;
        t.forks_left -= 1;
        out.push((t, "another thread of A forks a child".into()));
    }
    let _ = cfg;
    out
}

fn hook_spawn(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    if !cfg.hook_job || s.child != Child::RunningGit || s.hook_job {
        return vec![];
    }
    let mut t = s.clone();
    t.hook_job = true;
    vec![(t, "a hook backgrounds a job in git's group".into())]
}

fn reader_steps(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    if s.readers_left == 0 && s.probing.is_none() {
        return out;
    }
    if cfg.mutants.exclusive_probe && cfg.locks() {
        match s.probing {
            Some(_) => {
                let mut t = s.clone();
                t.probing = None;
                out.push((t, "a reader releases its probe".into()));
            }
            None if s.exclusive == 0 => {
                let mut t = s.clone();
                t.probing = Some(0);
                t.readers_left -= 1;
                out.push((t, "a reader takes the lock to probe".into()));
            }
            None => {}
        }
        if s.probing.is_none() && s.readers_left > 0 {
            let mut t = s.clone();
            let r = read(s, cfg);
            t.readers_left -= 1;
            if let Some(why) = misread(s, cfg, r) {
                t.last = Last::WrongRead(why);
            }
            out.push((t, format!("a reader reads {r:?}")));
        }
        return out;
    }
    if s.readers_left > 0 {
        let mut t = s.clone();
        let r = read(s, cfg);
        t.readers_left -= 1;
        if let Some(why) = misread(s, cfg, r) {
            t.last = Last::WrongRead(why);
        }
        out.push((t, format!("a reader reads {r:?}")));
    }
    out
}

/// What writer `k` reads of the checkout it holds.
fn own_read(s: &S, cfg: &Cfg) -> Reading {
    if cfg.mutants.own_read_lock_test {
        return read(s, cfg);
    }
    if !s.marker {
        return Reading::Clean;
    }
    match group_busy(s, cfg) {
        true => Reading::BusyLeftRunning,
        false => Reading::Interrupted,
    }
}

fn own_misread(s: &S, r: Reading) -> Option<&'static str> {
    match r {
        Reading::BusyRwv | Reading::BusyUnreachable => {
            Some("a writer reads its own hold as another's")
        }
        Reading::Interrupted if s.child == Child::RunningGit => {
            Some("a writer reads interrupted while the git a killed call led still runs")
        }
        Reading::Clean if s.marker => Some("a writer reads no marker where one stands"),
        _ => None,
    }
}

/// Each writer holding the checkout reads it under its own hold.
fn own_reads(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    (0..cfg.writers as usize)
        .filter(|k| matches!(s.writers[*k], Wpc::Held | Wpc::Checked))
        .filter_map(|k| {
            let r = own_read(s, cfg);
            let why = own_misread(s, r)?;
            let mut t = s.clone();
            t.last = Last::WrongRead(why);
            Some((t, format!("writer {k} reads {r:?} under its own hold")))
        })
        .collect()
}

fn writer_steps(s: &S, cfg: &Cfg) -> Vec<(S, String)> {
    let mut out = Vec::new();
    for k in 0..cfg.writers as usize {
        let mut t = s.clone();
        let label = format!("writer {k} {:?}", s.writers[k]);
        match s.writers[k] {
            Wpc::Idle => {
                if !(cfg.mutants.write_without_hold || may_take(s, cfg)) {
                    let r = read(s, cfg);
                    if let Some(why) = misread(s, cfg, r) {
                        t.last = Last::WrongRead(why);
                    }
                    t.writers[k] = Wpc::Done;
                    out.push((t, format!("writer {k} refuses: {r:?}")));
                    continue;
                }
                if !cfg.mutants.write_without_hold {
                    match cfg.locks() {
                        true => t.exclusive = 2 + k as u8,
                        false => t.body = 2 + k as u8,
                    }
                }
                t.writers[k] = Wpc::Held;
            }
            Wpc::Held => {
                if s.marker && group_busy(s, cfg) {
                    if t.exclusive == 2 + k as u8 {
                        t.exclusive = 0;
                    }
                    if t.body == 2 + k as u8 {
                        t.body = 0;
                    }
                    t.writers[k] = Wpc::Done;
                    out.push((t, format!("writer {k} refuses busy LeftRunning")));
                    continue;
                }
                t.writers[k] = Wpc::Checked;
            }
            Wpc::Checked => {
                if a_holds(s) {
                    t.last = Last::Race("a writer writes while the writer holding it still runs");
                } else if s.child == Child::RunningGit {
                    t.last =
                        Last::Race("a writer writes while the git a killed call led still runs");
                } else if s
                    .writers
                    .iter()
                    .enumerate()
                    .any(|(j, w)| j != k && *w == Wpc::Writing)
                {
                    t.last = Last::Race("two writers write at once");
                }
                t.writers[k] = Wpc::Writing;
            }
            Wpc::Writing => {
                t.marker = false;
                t.group_named = false;
                t.writers[k] = Wpc::Written;
            }
            Wpc::Written => {
                if t.exclusive == 2 + k as u8 {
                    t.exclusive = 0;
                }
                if t.body == 2 + k as u8 {
                    t.body = 0;
                }
                t.writers[k] = Wpc::Done;
            }
            Wpc::Done => continue,
        }
        out.push((t, label));
    }
    out
}

pub struct HoldModel {
    pub cfg: Cfg,
}

impl Model for HoldModel {
    type State = S;

    fn budget(&self, s: &S) -> Budget {
        [s.readers_left, s.kills_left, s.forks_left, 0, 0, 0, 0, 0]
    }

    fn set_budget(&self, s: &mut S, b: Budget) {
        s.readers_left = b[0];
        s.kills_left = b[1];
        s.forks_left = b[2];
    }

    fn initial(&self) -> Vec<(S, String)> {
        vec![(
            S {
                a: Apc::Start,
                a_alive: true,
                child: Child::None,
                hook_job: false,
                marker: false,
                group_named: false,
                exclusive: 0,
                body: 0,
                probing: None,
                writers: [Wpc::Idle, Wpc::Idle],
                readers_left: self.cfg.readers,
                kills_left: self.cfg.kills,
                forked: false,
                lingering: false,
                forks_left: self.cfg.forks,
                last: Last::Fine,
            },
            "A starts a bracketed write; readers and writers come and go".into(),
        )]
    }

    fn successors(&self, s: &S) -> Vec<(S, String)> {
        let mut base = s.clone();
        base.last = Last::Fine;
        let mut out = a_steps(&base, &self.cfg);
        out.extend(kill_a(&base));
        out.extend(child_steps(&base));
        out.extend(hook_spawn(&base, &self.cfg));
        out.extend(fork_steps(&base, &self.cfg));
        out.extend(reader_steps(&base, &self.cfg));
        out.extend(writer_steps(&base, &self.cfg));
        out.extend(own_reads(&base, &self.cfg));
        for (t, _) in out.iter_mut() {
            if t.last == Last::Fine && t.child == Child::RunningGit && !t.group_named && !t.a_alive
            {
                t.last = Last::GitUnnamed;
            }
        }
        out
    }

    fn check(&self, t: &S, _: &str) -> Vec<Violation> {
        let (kind, key) = match t.last {
            Last::Fine => return vec![],
            Last::WrongRead(why) => ("WRONG-READ", why),
            Last::Race(why) => ("RACE", why),
            Last::GitUnnamed => (
                "RACE",
                "git runs for a killed call while its marker names no group",
            ),
        };
        vec![Violation {
            kind,
            key: key.into(),
            recovery: None,
        }]
    }

    fn terminal(&self, _: &str) -> bool {
        false
    }

    fn recovery(&self, _: &S) -> Option<Result<usize, Violation>> {
        None
    }

    fn pruned(&self, _: &S) -> bool {
        false
    }

    fn show(&self, s: &S) -> String {
        format!(
            "A {:?} alive {} child {:?} hook {} marker {} group {} excl {} forked {} lingering {} probing {:?} writers {:?}",
            s.a,
            s.a_alive,
            s.child,
            s.hook_job,
            s.marker,
            s.group_named,
            s.exclusive,
            s.forked,
            s.lingering,
            s.probing,
            s.writers
        )
    }
}
