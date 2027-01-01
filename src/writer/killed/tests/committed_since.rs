//! A person who finds the lock of a killed run removes it, as git tells them to, and
//! commits. What they committed stays, and the next commit takes in nothing of the
//! run's that they weren't told of.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::open_entries::left_by;
    use crate::plan::OfCheckout;
    use crate::tree_path::TreePath;
    use crate::writer::heads::tests::{Stage, Way as Goes};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Commits {
        Staged,
        All,
        OneFile,
        Amends,
    }

    const EACH: [Commits; 4] = [
        Commits::Staged,
        Commits::All,
        Commits::OneFile,
        Commits::Amends,
    ];

    fn text_at(at: &Path, commit: &str, path: &TreePath) -> Option<String> {
        let listed = git(at, &["ls-tree", commit, "--", path.as_text().unwrap()]);
        (!listed.is_empty()).then(|| listed.split('\t').next().unwrap().to_owned())
    }

    fn checkout_of(case: &Case) -> OfCheckout {
        let mut checkouts = case.changes.iter().filter_map(|change| match change {
            Change::Checkout(it) => Some(it.clone()),
            _ => None,
        });
        checkouts.next().unwrap()
    }

    /// The path of the run's that a person commits by its name.
    fn one_of(it: &OfCheckout) -> &str {
        let has_both = |sides: &&TreePath| {
            let [from, to] = &it.paths[*sides];
            from.file().is_some() && to.file().is_some() && from != to
        };
        it.paths.keys().find(has_both).unwrap().as_text().unwrap()
    }

    fn commits(how: Commits, it: &OfCheckout) {
        let at = &it.at.0;
        std::fs::write(at.join("mine"), "mine").unwrap();
        git(at, &["add", "mine"]);
        let one = one_of(it);
        let names_it = ["commit", "-q", "-m", "theirs", "--", one, "mine"];
        git(
            at,
            match how {
                Commits::Staged => &["commit", "-q", "-m", "theirs"][..],
                Commits::All => &["commit", "-q", "-a", "-m", "theirs"],
                Commits::OneFile => &names_it,
                Commits::Amends => &["commit", "-q", "--amend", "-m", "theirs"],
            },
        );
    }

    fn is_named(said: &str, path: &TreePath, among: usize) -> bool {
        said.contains(path.as_text().unwrap()) || said.contains(&format!("{among} files"))
    }

    /// Whether the run was killed where its lock stood, and how many of its texts they
    /// took in.
    fn stays(template: &Weave, name: &str, how: Commits, n: usize) -> Option<usize> {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), name, Dies::Rwv);
        if !case.killed(Deed::Write, n) {
            return None;
        }
        case.wait_for_git();
        let (weave, it) = (&case.weave, checkout_of(&case));
        let at = &it.at.0;
        let own = git(at, &["rev-parse", "--absolute-git-dir"]);
        if std::fs::remove_file(Path::new(&own).join("index.lock")).is_err() {
            return Some(0);
        }
        let [from, to] = [&it.head.from, &it.head.to].map(|on| on.commit.as_str());
        // Once the branch is there the run is through, and the next command says so.
        let is_through = git(at, &["rev-parse", "HEAD"]) == to;
        commits(how, &it);
        let theirs = git(at, &["rev-parse", "HEAD"]);
        let branch = git(at, &["symbolic-ref", "HEAD"]);

        let ended = weave.end_open().unwrap();

        let left = ended.iter().flat_map(left_by);
        let said: Vec<String> = left.map(|it| format!("{}: {}", it.named, it.why)).collect();
        let said = said.join("\n");
        let of = format!("{name}, {how:?}, effect {n}:\n{said}\n");
        assert_eq!(weave.entry_files(), Vec::<PathBuf>::new(), "{of}");
        assert_eq!(git(at, &["rev-parse", &branch]), theirs, "{of}");
        assert_eq!(git(at, &["symbolic-ref", "HEAD"]), branch, "{of}");
        assert_eq!(std::fs::read_to_string(at.join("mine")).unwrap(), "mine");
        // So a commit of all that is on top changes nothing.
        let tracked = ["status", "--porcelain", "--untracked-files=no"];
        assert_eq!(git(at, &tracked), "", "{of}");

        if is_through {
            return Some(0);
        }
        let has = |commit: &str, path: &TreePath| text_at(at, commit, path);
        let changes = |path: &&TreePath| has(from, path) != has(to, path);
        let changed: Vec<&TreePath> = it.paths.keys().filter(changes).collect();
        let mut took_in = changed.clone();
        took_in.retain(|path| has(&theirs, path) == has(to, path));
        for path in &took_in {
            assert!(is_named(&said, path, took_in.len()), "{path} in {of}");
        }
        for path in changed {
            let file = at.join(path.on_disk().unwrap());
            if has(&theirs, path).is_none() && file.exists() {
                let line = format!("add -- {}", path.as_text().unwrap());
                assert!(said.contains(&line), "{path} in {of}");
                git(at, &["add", "--", path.as_text().unwrap()]);
                git(at, &["commit", "-q", "-m", "again"]);
            }
        }
        let undo = said
            .lines()
            .find(|it| it.starts_with("To undo that commit"));
        if let Some((_, line)) = undo.and_then(|line| line.split_once("git -C ")) {
            let (_, line) = line.split_once(' ').unwrap();
            git(at, &line.split(' ').collect::<Vec<_>>());
            assert_eq!(git(at, &["diff", "--name-only", from, "HEAD"]), "", "{of}");
        } else {
            let must_say = it.switches() && !took_in.is_empty();
            assert!(!must_say, "{of}");
        }
        Some(took_in.len())
    }

    fn stays_wherever_it_was_killed(template: &Weave, name: &str) {
        for how in EACH {
            let most = AtomicUsize::new(0);
            let stopped = until_through(|n| {
                let took_in = stays(template, name, how, n);
                most.fetch_max(took_in.unwrap_or(0), Ordering::SeqCst);
                took_in.is_some()
            });
            assert!(stopped > 20, "{name}: {stopped} effects");
            let most = most.into_inner();
            assert!(most > 0, "{name}, {how:?}: none of the run's was taken in");
        }
    }

    #[test]
    fn a_commit_in_a_checkout_that_was_to_stay_on_its_branch_stays_whole() {
        in_files(|template| stays_wherever_it_was_killed(template, &name_of(&[Kind::Checkout])));
    }

    #[test]
    fn a_commit_in_a_checkout_that_was_to_switch_stays_whole() {
        for way in [Goes::ToAnother, Goes::ToAnotherAsOwnMoves] {
            in_files(|template| {
                Stage::of(template, true).set(way);
                stays_wherever_it_was_killed(template, &format!("{SWITCHED}{way:?} true"));
            });
        }
    }
}
