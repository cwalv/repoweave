//! Every change the writer makes to a disk, one after the other and numbered
//! by the run itself. What changes anything asks for a [`Numbered`], which only
//! `Effects::make` has.

use std::cell::{Cell, RefCell};

/// That the change about to be made is numbered.
pub struct Numbered(());

/// Whoever looks on as the writer works.
pub trait Watch {
    /// The effect `n` is about to be made, while the processes `git` hold locks.
    fn before(&self, n: usize, what: &str, git: &[u32]);
    fn after(&self, n: usize);

    /// Whether each deed is to be an effect of its own, one after the other and
    /// in the same order in every run. Else what can be done side by side is, as
    /// one effect.
    fn sees_each(&self) -> bool {
        true
    }

    /// A person's hooks are about to be asked of a commit, and may wait for
    /// whatever is held here.
    fn before_hooks(&self) {}

    /// They have answered, or couldn't be asked.
    fn after_hooks(&self) {}

    /// The entry is closed, nothing is held here any more, and what comes
    /// afterwards is about to begin, which may take long. Not called where nothing
    /// does.
    fn let_go(&self) {}
}

pub struct Unwatched;

impl Watch for Unwatched {
    fn before(&self, _: usize, _: &str, _: &[u32]) {}
    fn after(&self, _: usize) {}

    fn sees_each(&self) -> bool {
        false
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
        let n = self.made.get() + 1;
        self.made.set(n);
        self.watch.before(n, what, &self.git.borrow());
        let done = deed(&Numbered(()));
        self.watch.after(n);
        done
    }

    pub(super) fn sees_each(&self) -> bool {
        self.watch.sees_each()
    }

    pub(super) fn with_hooks<T>(&self, asked: impl FnOnce() -> T) -> T {
        self.watch.before_hooks();
        let answered = asked();
        self.watch.after_hooks();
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
