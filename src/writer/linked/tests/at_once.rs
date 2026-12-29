//! Several checkouts that are made side by side, where nobody asks to see each
//! effect.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::Writer;

    const ALL: [&str; 4] = ["a", "b", "c", "keeps"];

    /// Has every file that git writes in a checkout of `clone` go through `script`.
    fn filters(weave: &Weave, clone: &str, script: &str) {
        let info = weave.store(clone).0.join("info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("attributes"), "* filter=it\n").unwrap();
        let file = weave.dir.with_file_name(format!("filter-{clone}"));
        std::fs::write(&file, format!("cd '{}'\n{script}", place(weave).display())).unwrap();
        for (key, value) in [
            ("smudge", format!("sh '{}'", file.display())),
            ("clean", "cat".to_owned()),
            ("required", "true".to_owned()),
        ] {
            let key = format!("filter.it.{key}");
            git(&weave.dir.join(clone), &["config", &key, &value]);
        }
    }

    /// Where filters tell each other something.
    fn place(weave: &Weave) -> PathBuf {
        weave.dir.parent().unwrap().to_owned()
    }

    fn waits_for(name: &str) -> String {
        format!(
            "n=0; until [ -e {name} ]; do n=$((n + 1)); [ $n -lt 600 ] || exit 1; sleep 0.05; done\n"
        )
    }

    fn one_of_each(weave: &Weave, clones: &[&str]) -> Plan {
        weave.plan(|draft| {
            for clone in clones {
                let head = git(&weave.dir.join(clone), &["rev-parse", "HEAD"]);
                let on = On::None(weave.store(clone), CommitId::parse(&head).unwrap());
                draft.makes_checkout(new(at(weave, &format!("fresh/{clone}")), on));
            }
        })
    }

    fn nothing_was_laid(weave: &Weave, records_before: &[String]) {
        assert_eq!(ALL.map(|clone| records(weave, clone)), records_before);
        assert!(!weave.dir.join("fresh").exists());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn checkouts_of_two_stores_are_made_at_once() {
        let (_dir, weave) = made();
        for (own, other) in [("b", "keeps"), ("keeps", "b")] {
            let script = format!(
                "touch here-{own}\n{}cat",
                waits_for(&format!("here-{other}"))
            );
            filters(&weave, own, &script);
        }
        written(&weave, &one_of_each(&weave, &ALL));
    }

    #[test]
    fn checkouts_of_one_store_are_made_one_after_the_other() {
        let (_dir, weave) = made();
        filters(
            &weave,
            "b",
            "mkdir busy || exit 1\nsleep 0.3\nrmdir busy\ncat",
        );
        let plan = weave.plan(|draft| {
            for name in ["one", "two", "three"] {
                let on = On::None(weave.store("b"), weave.commit("b", "one"));
                draft.makes_checkout(new(at(&weave, &format!("fresh/{name}")), on));
            }
        });
        written(&weave, &plan);
    }

    /// The first of them fails only once another has.
    #[test]
    fn where_one_cannot_be_made_none_is_and_the_first_in_the_plan_is_told() {
        let (_dir, weave) = made();
        filters(&weave, "b", &format!("{}exit 1", waits_for("failed")));
        filters(&weave, "keeps", "touch failed\nexit 1");
        let stood = ALL.map(|clone| records(&weave, clone));
        let why = write(&weave, &one_of_each(&weave, &ALL)).unwrap_err();
        assert!(matches!(why, NotWritten::Refused(_)), "{why:?}");
        let why = why.to_string();
        assert!(why.contains("/fresh/b: "), "{why}");
        nothing_was_laid(&weave, &stood);
    }

    #[test]
    fn a_stop_after_the_first_has_no_other_begun_and_none_stay() {
        let (_dir, weave) = made();
        let stood = ALL.map(|clone| records(&weave, clone));
        for clone in &ALL[1..] {
            filters(&weave, clone, &format!("touch begun-{clone}\ncat"));
        }
        let asked = Cell::new(0);
        let writer = Writer {
            stopped: &|| asked.replace(asked.get() + 1) > 0,
            ..weave.writer()
        };
        let plan = one_of_each(&weave, &ALL);
        let went = writer.write(&plan, &weave.typed("write")).this;
        let why = went.unwrap_err().to_string();
        assert!(why.contains("it was stopped"), "{why}");
        for clone in &ALL[1..] {
            assert!(!place(&weave).join(format!("begun-{clone}")).exists());
        }
        nothing_was_laid(&weave, &stood);
    }
}
