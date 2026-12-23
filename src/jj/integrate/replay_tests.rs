use super::tests::{git, git_out, id, key, Fixture};
use crate::remap::MemberReplay;
use crate::vcs::{
    CommitId, DerivedContentPolicy, Integrated, Integration, OpRecord, Outcome, RecordKey,
    Replayed, Rewrites, Vcs,
};
use std::path::PathBuf;

/// `topic` stopped at its second commit of three, in a replay onto `main`.
struct Stopped {
    f: Fixture,
    key: RecordKey,
}

impl Stopped {
    fn by(vcs: &dyn Vcs) -> Self {
        let f = Fixture::new();
        git(f.dir(), &["switch", "-q", "topic"]);
        let key = key();
        let checkout = vcs.open(f.dir()).unwrap();
        let stopped = checkout
            .integrate(
                &checkout.view().unwrap(),
                Integration::Replay {
                    onto: f.start.clone(),
                    from: id(f.dir(), "main~1"),
                    derived: DerivedContentPolicy::keep_target_side(),
                    key: key.clone(),
                },
            )
            .unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        Self { f, key }
    }

    fn plan(&self) -> PathBuf {
        self.f.dir().join(".git/rebase-merge/git-rebase-todo")
    }

    fn edit_plan(&self, edit: impl Fn(&str) -> String) {
        let plan = std::fs::read_to_string(self.plan()).unwrap();
        let edited = edit(&plan);
        assert_ne!(edited, plan);
        std::fs::write(self.plan(), edited).unwrap();
    }

    fn finish(&self) {
        self.f.resolve("both\n");
        git(self.f.dir(), &["rebase", "--continue"]);
    }

    fn record(&self, vcs: &dyn Vcs) -> OpRecord {
        let checkout = vcs.open(self.f.dir()).unwrap();
        checkout.store().record(&self.key).unwrap().unwrap()
    }

    fn rewrites(&self, vcs: &dyn Vcs) -> Rewrites {
        match self.record(vcs).done {
            Some(Outcome::Integrated { tip, rewrites, .. }) => {
                assert_eq!(tip, id(self.f.dir(), "topic"));
                rewrites
            }
            other => panic!("{other:?}"),
        }
    }

    /// Where a lock's pin on `pin` goes; `None` where nothing says.
    fn pin(&self, vcs: &dyn Vcs, pin: &CommitId) -> Option<CommitId> {
        let rewrites = self.rewrites(vcs);
        let replay = MemberReplay {
            replayed: Replayed {
                images: rewrites.map,
                written: rewrites.written,
            },
            onto: self.f.start.clone(),
        };
        rewrites.complete.then(|| replay.image_of(pin))?
    }
}

fn folded(stopped: &Stopped) {
    stopped.edit_plan(|plan| plan.replace("pick ", "fixup -C "));
    stopped.finish();
    let d = stopped.f.dir();
    assert_eq!(
        git(d, &["log", "--format=%s", "main..topic"]),
        "add c\nadd b"
    );
    assert_eq!(git(d, &["show", "topic:a"]), "both");
}

#[test]
fn a_pin_on_a_commit_folded_with_git_goes_to_no_commit_without_its_work() {
    let stopped = Stopped::by(&crate::jj::JjVcs);
    folded(&stopped);
    if let Some(at) = stopped.pin(&crate::jj::JjVcs, &stopped.f.clashing) {
        let work = git_out(stopped.f.dir(), &["show", &format!("{at}:a")]);
        assert_eq!(
            String::from_utf8_lossy(&work.stdout),
            "both\n",
            "the pin went to {}",
            git(stopped.f.dir(), &["log", "-1", "--format=%s", at.as_str()])
        );
    }
}
