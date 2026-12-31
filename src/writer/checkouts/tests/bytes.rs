//! Files whose names aren't text, or not plain text, held against what git makes
//! of the same in a copy: on a disk that can't have such a name git notes the
//! file and has none.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::{copy, note};

    const HAS_ANY_NAME: bool = !cfg!(target_vendor = "apple");
    const NAMES: [&[u8]; 4] = [
        b"n\xff",
        "caf\u{e9}\u{fffd}".as_bytes(),
        b"tab\there",
        b"\"quoted\"",
    ];

    /// The commits "none", "one" and "two", which have a text of their own at each
    /// of `names`, and "beside", which has those of "one" and another file.
    fn commits(weave: &Weave, names: &[&[u8]]) -> CheckoutAt {
        let b = weave.dir.join("b");
        let commit = |name: &str| {
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
        };
        let note_all = |text: &str| {
            for path in names.iter() {
                note(&b, &TreePath::of_bytes(*path), Some(text));
            }
        };
        note(&b, &"before".into(), Some("before"));
        commit("none");
        note_all("one\n");
        commit("one");
        note(&b, &"other".into(), Some("other"));
        commit("beside");
        note_all("two\n");
        commit("two");
        CheckoutAt(b)
    }

    fn named(at: &CheckoutAt, name: &str) -> CommitId {
        CommitId::parse(&git(&at.0, &["rev-parse", &format!("refs/x/{name}")])).unwrap()
    }

    fn stands(at: &Path) -> (BTreeMap<PathBuf, Vec<u8>>, String, String) {
        let (files, index, status) = state(&CheckoutAt(at.to_path_buf()));
        let below = |file: PathBuf| file.strip_prefix(at).unwrap().to_path_buf();
        let files = files.into_iter().map(|(file, text)| (below(file), text));
        (files.collect(), index, status)
    }

    fn at(name: &str, names: &[&[u8]]) -> (tempfile::TempDir, Weave, CheckoutAt) {
        let (dir, weave) = made();
        let at = commits(&weave, names);
        git(
            &at.0,
            &["reset", "-q", "--mixed", &format!("refs/x/{name}")],
        );
        write(&at.0, &[("before", b"before")]);
        if ["beside", "two"].contains(&name) {
            write(&at.0, &[("other", b"other")]);
        }
        let text = if name == "two" { "two\n" } else { "one\n" };
        let on_disk = names.iter().map(|path| TreePath::of_bytes(*path).on_disk());
        for path in on_disk.flatten().filter(|_| name != "none") {
            std::fs::write(at.0.join(path), text).unwrap();
        }
        (dir, weave, at)
    }

    /// Where the disk has no such file, that one is missing is nobody's edit.
    #[test]
    fn files_of_any_name_come_change_and_go_as_git_has_them_and_back() {
        for (from, to, is_brought) in [
            ("none", "one", true),
            ("one", "two", true),
            ("two", "one", true),
            ("one", "beside", false),
            ("beside", "one", false),
            ("two", "none", false),
        ] {
            let way = format!("{from} to {to}");
            let (_dir, weave, at) = at(from, &NAMES);
            let before = stands(&at.0);
            let gits = weave.dir.join("gits");
            copy(&at.0, &gits);
            let of = format!("refs/x/{to}");
            git(&gits, &["checkout", "-q", "-B", "main", &of]);
            let plan = match plan_to(&weave, &at, &named(&at, to)) {
                Planned::Plan(plan) => plan,
                other => panic!("{way}: {other:?}"),
            };
            let is_told = plan.left().iter().any(|left| left.why.contains("UTF-8"));
            assert_eq!(is_told, is_brought && !HAS_ANY_NAME, "{way}");
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            went.unwrap();
            assert_eq!(stands(&at.0), stands(&gits), "{way}");
            let is_clean = stands(&at.0).2.is_empty();
            assert_eq!(is_clean, HAS_ANY_NAME || to == "none", "{way}");
            undo(&weave);
            assert_eq!(stands(&at.0), before, "{way} and back");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{way}");
        }
    }

    #[test]
    fn a_text_named_where_the_disk_has_no_such_file_is_refused_by_name() {
        let (_dir, weave, at) = at("one", &NAMES);
        let path = TreePath::of_bytes(NAMES[0]);
        let id = git(&at.0, &["rev-parse", "HEAD:before"]);
        let mode = "100644".to_owned();
        let comes = Stands::alike(Some(Tracked { mode, id }));
        let otherwise = Otherwise {
            comes_to: [(path.clone(), comes)].into(),
            ..Otherwise::default()
        };
        let planned = plan_otherwise(&weave, &at, &named(&at, "two"), &otherwise);
        let why = match planned {
            Planned::Refused(why) => why,
            other => {
                assert_eq!(matches!(other, Planned::Plan(_)), HAS_ANY_NAME);
                return;
            }
        };
        assert!(why.contains(r#""n\377": no file here"#), "{why}");
    }

    #[test]
    fn a_file_outside_commits_of_such_a_name_is_written_or_refused_and_no_other_is() {
        let (_dir, weave, at) = at("none", &NAMES);
        let file = PathAt::new(&at, TreePath::of_bytes(NAMES[0]));
        let region = RegionAt {
            file: file.clone(),
            region: Region::Managed("own".to_owned()),
        };
        let before = stands(&at.0);
        let whole = |draft: &mut Draft<CommitId>| {
            draft.writes(FileAt::InCheckout(file.clone()), text("ours"));
        };
        let part = |draft: &mut Draft<CommitId>| {
            draft.region(
                region.clone(),
                vec![(Bytes(Vec::new()), Bytes(b"ours\n".into()))],
            );
        };
        for writes in [&whole as &dyn Fn(&mut Draft<CommitId>), &part] {
            let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                writes(&mut draft);
                draft.excludes(weave.line("a", "for-an-undo/"), true);
                Ok(Planned::Plan(draft))
            });
            let plan = match planned {
                Ok(Planned::Plan(plan)) => plan,
                other => {
                    let why = format!("{other:?}");
                    assert!(!HAS_ANY_NAME && why.contains("no file here"), "{why}");
                    continue;
                }
            };
            weave
                .writer()
                .write(&plan, &weave.typed("write"))
                .this
                .unwrap();
            assert!(
                HAS_ANY_NAME && status(&at.0) == r#"?? "n\377""#,
                "{}",
                status(&at.0)
            );
            undo(&weave);
            assert_eq!(stands(&at.0), before);
        }
    }

    /// Git stops where it can't make the folder, and goes on where it needs none.
    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_file_in_a_folder_the_disk_cannot_have_goes_and_never_comes() {
        for (from, to, is_brought) in [
            ("none", "one", true),
            ("one", "two", true),
            ("one", "beside", false),
            ("one", "none", false),
        ] {
            let (_dir, weave, at) = at(from, &[b"in\xff/deep"]);
            let before = stands(&at.0);
            let to = named(&at, to);
            if is_brought {
                let why = refused(&weave, &at, &to);
                assert!(why.contains(r#""in\377/deep": no file here"#), "{why}");
                continue;
            }
            brought(&weave, &at, &to);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{from}");
            undo(&weave);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{from} back");
            assert_eq!(stands(&at.0), before, "{from}");
        }
    }

    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_persons_file_of_such_a_name_is_named_and_stays() {
        for (from, text) in [("none", "untracked"), ("one", "edited")] {
            let (_dir, weave, at) = at(from, &NAMES);
            let file = at.0.join(TreePath::of_bytes(NAMES[0]).on_disk().unwrap());
            std::fs::write(&file, text).unwrap();
            let why = refused(&weave, &at, &named(&at, "two"));
            assert!(why.contains(r#""n\377": "#), "{why}");
            assert_eq!(std::fs::read_to_string(file).unwrap(), text);
        }
    }
}
