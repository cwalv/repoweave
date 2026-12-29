//! A checkout in which submodules move, come and go.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;

    const THEN: &str = "submodules-then";
    const CHECKED_OUT: [&str; 2] = ["moves", "stays"];

    /// All that is a submodule's own, but for its index, which a `git status`
    /// writes.
    fn of_the_submodules(weave: &Weave) -> String {
        let b = weave.dir.join("b");
        let own = CHECKED_OUT.iter().map(|name| b.join(name));
        let own = own.chain([b.join(".git/modules")]);
        let mut files: Vec<PathBuf> = own.flat_map(|at| below(&at)).collect();
        files.retain(|file| !file.ends_with("index"));
        files.sort();
        let read = |file: PathBuf| {
            let named = file.strip_prefix(&b).unwrap().to_path_buf();
            (named, std::fs::read(file).unwrap())
        };
        format!("{:?}", files.into_iter().map(read).collect::<Vec<_>>())
    }

    pub(in super::super) fn are_untouched(weave: &Weave, at: &str) {
        let then = std::fs::read_to_string(weave.dir.join(THEN)).unwrap();
        assert!(of_the_submodules(weave) == then, "{at}");
    }

    /// "b" at a commit that has the submodules at `from`, with those that are
    /// checked out edited, and one that has them at `to`.
    pub(in super::super) fn with_submodules(template: &Weave) {
        let b = template.dir.join("b");
        let source = template.dir.join("source");
        std::fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        let commits = ["one", "two"].map(|text| {
            std::fs::write(source.join("f"), text).unwrap();
            git(&source, &["add", "f"]);
            git(&source, &["commit", "-q", "-m", text]);
            git(&source, &["rev-parse", "HEAD"])
        });
        let sides = [
            [("goes", 0), ("moves", 0), ("stays", 0)].as_slice(),
            &[("comes/deep", 1), ("moves", 1)],
        ];
        for (side, name) in sides.into_iter().zip(["straight", SUBMODULES]) {
            git(&b, &["rm", "-r", "-q", "."]);
            let section = |(path, _): &(&str, usize)| {
                let url = source.display();
                format!("[submodule \"{path}\"]\n\tpath = {path}\n\turl = {url}\n")
            };
            let sections: String = side.iter().map(section).collect();
            std::fs::write(b.join(".gitmodules"), sections.trim_end()).unwrap();
            git(&b, &["add", ".gitmodules"]);
            for (path, n) in side {
                let entry = format!("160000,{},{path}", commits[*n]);
                git(&b, &["update-index", "--add", "--cacheinfo", &entry]);
            }
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
        }
        git(&b, &["reset", "-q", "--hard", "refs/x/straight"]);
        let update = ["submodule", "-q", "update", "--init", "--"];
        let allow = ["-c", "protocol.file.allow=always"];
        git(&b, &[&allow[..], &update, &CHECKED_OUT].concat());
        for name in CHECKED_OUT {
            std::fs::write(b.join(name).join("f"), "a person's").unwrap();
            std::fs::write(b.join(name).join("new"), "a person's").unwrap();
        }
        let listed = [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/x",
        ];
        std::fs::write(template.dir.join("b-commits"), git(&b, &listed)).unwrap();
        std::fs::write(template.dir.join(THEN), of_the_submodules(template)).unwrap();
    }

    #[test]
    fn submodules_that_move_come_and_go_killed_anywhere_end_on_one_side_untouched() {
        in_files(|template| {
            with_submodules(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, SUBMODULES, dies);
                assert!(stopped > 20, "{stopped} effects");
            }
        });
    }

    #[test]
    fn submodules_go_back_untouched_though_it_is_killed_on_the_way() {
        in_files(|template| {
            with_submodules(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                undone_everywhere(template, SUBMODULES, dies);
            }
        });
    }

    const INNER: &str = "outer/inner";

    /// "b" at a commit with a submodule that has one of its own, at which nobody is
    /// at work, and with one that is edited. All of them move.
    fn with_one_that_follows(template: &Weave) {
        let b = template.dir.join("b");
        let allow = ["-c", "protocol.file.allow=always"];
        let made = |name: &str| {
            let at = template.dir.join("sources").join(name);
            std::fs::create_dir_all(&at).unwrap();
            git(&at, &["init", "-q", "-b", "main"]);
            at
        };
        let adds = |at: &Path, from: &Path, name: &str| {
            let add = ["submodule", "-q", "add", from.to_str().unwrap(), name];
            git(at, &[&allow[..], &add].concat());
        };
        let commits = |at: &Path, text: &str| {
            std::fs::write(at.join("f"), text).unwrap();
            std::fs::write(at.join(text), text).unwrap();
            git(at, &["add", "-A"]);
            git(at, &["commit", "-q", "-m", text]);
            git(at, &["rev-parse", "HEAD"])
        };
        let (inner, outer) = (made("inner"), made("outer"));
        let of_inner = ["one", "two", "three"].map(|text| commits(&inner, text));
        adds(&outer, &inner, "inner");
        git(&b, &["rm", "-r", "-q", "."]);
        for (n, name) in ["straight", FOLLOWS, "swept"].into_iter().enumerate() {
            git(&outer.join("inner"), &["checkout", "-q", &of_inner[n]]);
            let of_outer = commits(&outer, name);
            if n == 0 {
                adds(&b, &outer, "outer");
                adds(&b, &inner, "edited");
            }
            git(&b.join("outer"), &["fetch", "-q", "origin"]);
            git(&b.join("outer"), &["checkout", "-q", &of_outer]);
            git(&b.join("edited"), &["checkout", "-q", &of_inner[n]]);
            commits(&b, name);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
        }
        for end in ["straight", FOLLOWS] {
            let swept = format!("refs/x/swept-{end}");
            git(&b, &["update-ref", &swept, "refs/x/swept"]);
        }
        git(&b, &["reset", "-q", "--hard", "refs/x/straight"]);
        let all = ["submodule", "-q", "update", "--init", "--recursive"];
        git(&b, &[&allow[..], &all].concat());
        std::fs::write(b.join("edited/f"), "a person's").unwrap();
        let listed = [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/x",
        ];
        std::fs::write(template.dir.join("b-commits"), git(&b, &listed)).unwrap();
    }

    pub(in super::super) fn are_at(weave: &Weave, side: &Side, at: &str) {
        let b = weave.dir.join("b");
        for sub in ["outer", INNER] {
            let status = git(&b.join(sub), &["status", "--porcelain", "--branch"]);
            assert_eq!(status, "## HEAD (no branch)", "{at}: {sub}");
        }
        let status = git(&b, &["status", "--porcelain", "--ignore-submodules=none"]);
        assert_eq!(status, "M edited", "{at}");
        let texts = ["outer/f", "outer/inner/f", "edited/f"];
        let texts = texts.map(|path| std::fs::read_to_string(b.join(path)).unwrap());
        let of_both = match side {
            Side::From => ["straight", "one"],
            _ => [FOLLOWS, "two"],
        };
        assert_eq!(texts, [of_both[0], of_both[1], "a person's"], "{at}");
    }

    #[test]
    fn submodules_that_come_along_killed_anywhere_end_where_their_member_does() {
        in_files(|template| {
            with_one_that_follows(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, FOLLOWS, dies);
                assert!(stopped > 20, "{stopped} effects");
            }
        });
    }

    /// Each of the two that come along has one, which runs once or is named.
    #[test]
    fn the_hook_of_a_submodule_that_comes_along_is_named_where_a_kill_leaves_it_undone() {
        use afterwards::tests::named_and_whole_after_a_kill_at;
        in_files(|template| {
            with_one_that_follows(template);
            let outer = template.dir.join("b/.git/modules/outer");
            for store in [outer.join("modules/inner"), outer] {
                Weave::lays_hooks(&store, &["post-checkout"], "");
            }
            for deed in [Deed::Write, Deed::Undo] {
                let between = AtomicUsize::new(0);
                until_through(|n| {
                    let named = named_and_whole_after_a_kill_at(template, FOLLOWS, deed, n);
                    between.fetch_add(usize::from(named == Some(true)), Ordering::SeqCst);
                    named.is_some()
                });
                assert!(
                    between.into_inner() > 1,
                    "{deed:?}: no kill between the two"
                );
            }
        });
    }

    #[test]
    fn submodules_that_come_along_go_back_with_it_though_it_is_killed_on_the_way() {
        in_files(|template| {
            with_one_that_follows(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                undone_everywhere(template, FOLLOWS, dies);
            }
        });
    }
}
