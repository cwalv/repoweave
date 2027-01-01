//! Every change the writer makes to a disk, one after the other and numbered
//! by the run itself. What changes anything asks for a [`Numbered`], which only
//! `Effects` has.

use super::afterwards::After;
use crate::plan::afterwards::Act;
use std::cell::{Cell, RefCell};

/// That the change about to be made is numbered, and how.
pub struct Numbered(usize);

/// Who has a deed done: [`Effects`] as an effect of its own, a [`Numbered`] as part of
/// the one that is being made.
pub(super) trait Makes {
    fn make<T>(&self, what: &str, deed: impl FnOnce(&Numbered) -> T) -> T;
}

impl Makes for Numbered {
    fn make<T>(&self, _: &str, deed: impl FnOnce(&Numbered) -> T) -> T {
        deed(self)
    }
}

impl Makes for Effects<'_> {
    fn make<T>(&self, what: &str, deed: impl FnOnce(&Numbered) -> T) -> T {
        Effects::make(self, what, deed)
    }
}

/// Whoever looks on as the writer works.
pub trait Watch {
    /// The effect `n` is about to be made, while the processes `git` hold locks.
    fn before(&self, n: usize, what: &str, git: &[u32]);
    fn after(&self, n: usize);

    /// Whether each deed is to be an effect of its own, one after the other and
    /// in the same order in every run. Else what can be done side by side is, as
    /// one effect, or as several of which the next begins before the last has ended.
    fn sees_each(&self) -> bool {
        false
    }

    /// What is held here is to be let go for a while: a person's hooks are about to be
    /// asked of a commit, and may wait for it, or something is fetched, which may take
    /// long. The writer holds nothing of its own then.
    fn before_a_wait(&self) {}

    /// It's to be taken again. What was judged by it is judged anew.
    fn after_a_wait(&self) {}

    /// The entry is closed, nothing is held here any more, and what comes
    /// afterwards is about to begin, which may take long. Not called where nothing
    /// does.
    fn let_go(&self) {}

    /// `act`, which comes afterwards, is begun. Others may be at work by then.
    fn begins(&self, act: &Act) {
        let _ = act;
    }

    /// What came of one, which may never have begun. By now no command names it
    /// after a kill if it's done. They end as they come, not in the plan's order.
    fn ends(&self, after: &After) {
        let _ = after;
    }
}

pub struct Unwatched;

impl Watch for Unwatched {
    fn before(&self, _: usize, _: &str, _: &[u32]) {}
    fn after(&self, _: usize) {}
}

/// A [`Watch`] of a test, for which each deed is an effect of its own.
#[cfg(test)]
pub(crate) trait SeesEach {
    fn before(&self, n: usize, what: &str, git: &[u32]);
    fn after(&self, n: usize);
}

#[cfg(test)]
impl<W: SeesEach> Watch for W {
    fn before(&self, n: usize, what: &str, git: &[u32]) {
        SeesEach::before(self, n, what, git);
    }

    fn after(&self, n: usize) {
        SeesEach::after(self, n);
    }

    fn sees_each(&self) -> bool {
        true
    }
}

pub(super) struct Effects<'a> {
    watch: &'a dyn Watch,
    made: Cell<usize>,
    git: RefCell<Vec<u32>>,
}

impl<'a> Effects<'a> {
    pub(super) fn new(watch: &'a dyn Watch) -> Self {
        Self {
            watch,
            made: Cell::new(0),
            git: RefCell::default(),
        }
    }

    pub(super) fn make<T>(&self, what: &str, deed: impl FnOnce(&Numbered) -> T) -> T {
        let by = self.begin(what);
        let done = deed(&by);
        self.end(by);
        done
    }

    /// One that others begin or end beside, as [`make`](Self::make) until its
    /// [end](Self::end).
    pub(super) fn begin(&self, what: &str) -> Numbered {
        let n = self.made.get() + 1;
        self.made.set(n);
        self.watch.before(n, what, &self.git.borrow());
        Numbered(n)
    }

    pub(super) fn end(&self, Numbered(n): Numbered) {
        self.watch.after(n);
    }

    pub(super) fn sees_each(&self) -> bool {
        self.watch.sees_each()
    }

    pub(super) fn waiting<T>(&self, waits: impl FnOnce() -> T) -> T {
        self.watch.before_a_wait();
        let answered = waits();
        self.watch.after_a_wait();
        answered
    }

    pub(super) fn let_go(&self) {
        self.watch.let_go();
    }

    pub(super) fn git_runs(&self, process: u32) {
        self.git.borrow_mut().push(process);
    }

    pub(super) fn git_ended(&self, process: u32) {
        self.git.borrow_mut().retain(|runs| *runs != process);
    }
}

#[cfg(test)]
mod tests {
    use super::Watch;
    use crate::setter::ledger::LedgerHeld;

    #[test]
    fn a_command_that_holds_its_ledgers_has_what_can_be_done_side_by_side_done_so() {
        let held = LedgerHeld::from_now([]).unwrap();
        assert!(!held.sees_each());
    }
}
