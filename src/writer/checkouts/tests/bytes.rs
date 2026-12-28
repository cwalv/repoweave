//! Files whose names aren't text, or not plain text, held against what git makes
//! of the same in a copy: on a disk that can't have such a name git notes the
//! file and has none.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::{copy, note};

    const HAS_ANY_NAME: bool = !cfg!(target_vendor = "apple");
    const NAMES: [&[u8]; 6] = [
        b"n\xff",
        b"in\xff/deep",
        "caf\u{e9}\u{fffd}".as_bytes(),
        b"tab\there",
        b"\"quoted\"",
        b"turns\xff/in",
    ];

    /// The commits "none", "one", "two", in which a folder has become a file, and
    /// "beside", which has the names as "one" does and another file.
    fn commits(weave: &Weave) -> CheckoutAt {
        let b = weave.dir.join("b");
        let commit = |name: &str| {
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
        };
        let names = NAMES.map(TreePath::of_bytes);
        let note_all = |text: &str| names.iter().for_each(|path| note(&b, path, Some(text)));
        note(&b, &"before".into(), Some("before"));
        commit("none");
        note_all("one\n");
        commit("one");
        note(&b, &"other".into(), Some("other"));
        commit("beside");
        note_all("two\n");
        note(&b, &names[5], None);
        note(&b, &TreePath::of_bytes(*b"turns\xff"), Some("two\n"));
        commit("two");
        CheckoutAt(b)
    }

    fn stands(at: &Path) -> (BTreeMap<PathBuf, Vec<u8>>, String, String) {
        let (files, index, status) = state(&CheckoutAt(at.to_path_buf()));
        let below = |file: PathBuf| file.strip_prefix(at).unwrap().to_path_buf();
        let files = files.into_iter().map(|(file, text)| (below(file), text));
        (files.collect(), index, status)
    }

    fn at(name: &str) -> (tempfile::TempDir, Weave, CheckoutAt) {
        let (dir, weave) = made();
        let at = commits(&weave);
        let of = format!("refs/x/{name}");
        git(&at.0, &["reset", "-q", "--hard", &of]);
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
            let (_dir, weave, at) = at(from);
            let before = stands(&at.0);
            let gits = weave.dir.join("gits");
            copy(&at.0, &gits);
            let of = format!("refs/x/{to}");
            git(&gits, &["checkout", "-q", "-B", "main", &of]);
            let Planned::Plan(plan) = plan_to(&weave, &at, &weave.commit("b", to)) else {
                panic!("{way} wasn't planned");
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
        let (_dir, weave, at) = at("one");
        let path = TreePath::of_bytes(NAMES[0]);
        let id = git(&at.0, &["rev-parse", "HEAD:before"]);
        let mode = "100644".to_owned();
        let comes = Stands::alike(Some(Tracked { mode, id }));
        let otherwise = Otherwise {
            comes_to: [(path.clone(), comes)].into(),
            ..Otherwise::default()
        };
        let two = weave.commit("b", "two");
        match plan_otherwise(&weave, &at, &two, &otherwise) {
            Planned::Plan(_) => assert!(HAS_ANY_NAME),
            Planned::Refused(why) => {
                assert!(!HAS_ANY_NAME && why.contains(r#""n\377": "#), "{why}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn a_persons_file_of_such_a_name_is_named_and_stays() {
        for (from, text) in [("none", "untracked"), ("one", "edited")] {
            let (_dir, weave, at) = at(from);
            let file = at.0.join(TreePath::of_bytes(NAMES[0]).on_disk().unwrap());
            std::fs::write(&file, text).unwrap();
            let why = refused(&weave, &at, &weave.commit("b", "two"));
            assert!(why.contains(r#""n\377": "#), "{why}");
            assert_eq!(std::fs::read_to_string(file).unwrap(), text);
        }
    }
}
