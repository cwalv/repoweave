//! As many files in one checkout as are read side by side, by several gits.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::effects::Watch;
    use std::io::{Seek, Write};

    /// More than two gits are given to read.
    const MANY: usize = 1100;

    fn name(n: usize) -> String {
        format!("in/d{}/f{n}", n % 7)
    }

    fn with(b: &Path, files: std::ops::Range<usize>, text: &str) {
        let names: Vec<String> = files.map(name).collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .map(|name| (name.as_str(), text.as_bytes()))
            .collect();
        write(b, &files);
    }

    /// The first hundred go, the last hundred come, and all others change.
    fn many(weave: &Weave) -> (CheckoutAt, CommitId) {
        with(&weave.dir.join("b"), 0..MANY - 100, "one\n");
        between(weave, &[("last", b"goes")], |b| {
            (0..100).for_each(|n| std::fs::remove_file(b.join(name(n))).unwrap());
            std::fs::remove_file(b.join("last")).unwrap();
            with(b, 100..MANY, "another\n");
        })
    }

    fn planned(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> Plan {
        match plan_to(weave, at, to) {
            Planned::Plan(plan) => plan,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn many_files_come_change_and_go_and_an_undo_takes_them_back() {
        let (_dir, weave) = made();
        let (at, to) = many(&weave);
        let before = state(&at);
        let ended = brought(&weave, &at, &to);
        assert_eq!(ended.still_aside, Vec::<PathBuf>::new());
        assert!(!at.0.join(name(99)).exists());
        for n in [100, MANY - 1] {
            assert_eq!(std::fs::read(at.0.join(name(n))).unwrap(), b"another\n");
        }
        assert_eq!(status(&at.0), "");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        undo(&weave);
        assert_eq!(state(&at), before);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn an_edit_is_found_wherever_it_is_among_many_files() {
        let (_dir, weave) = made();
        let (at, to) = many(&weave);
        let mut names: Vec<String> = (0..MANY - 100).map(name).collect();
        names.sort();
        for edited in [&names[0], &names[names.len() / 2], &names[names.len() - 1]] {
            let file = at.0.join(edited);
            std::fs::write(&file, "two\n").unwrap();
            let Planned::Refused(why) = plan_to(&weave, &at, &to) else {
                panic!("{edited} was planned");
            };
            assert!(why.contains(&format!("{edited}: it was changed")), "{why}");
            std::fs::write(&file, "one\n").unwrap();
        }
        planned(&weave, &at, &to);
    }

    struct BeforeClearing<F: Fn()>(F);

    impl<F: Fn()> Watch for BeforeClearing<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            if what == "clear the texts aside" {
                (self.0)();
            }
        }

        fn after(&self, _: usize) {}
    }

    #[test]
    fn what_an_editor_writes_into_one_of_many_files_that_went_stays_aside_and_is_named() {
        let (_dir, weave) = made();
        let (at, to) = many(&weave);
        let plan = planned(&weave, &at, &to);
        let mut open = std::fs::OpenOptions::new();
        let editor = open.write(true).open(at.0.join(name(500))).unwrap();
        let writes = BeforeClearing(|| {
            let mut editor = &editor;
            editor.rewind().unwrap();
            editor.write_all(b"two\n").unwrap();
        });
        let went = weave.watched(&writes).write(&plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        let [theirs] = &ended.still_aside[..] else {
            panic!("{} stay", ended.still_aside.len());
        };
        assert!(theirs.ends_with(Path::new("old").join(name(500))));
        assert_eq!(std::fs::read(theirs).unwrap(), b"two\n");
    }

    #[test]
    #[cfg(unix)]
    fn a_run_cut_off_with_some_of_many_texts_cleared_has_the_rest_cleared_by_the_next() {
        let (_dir, weave) = made();
        let (at, to) = many(&weave);
        let plan = planned(&weave, &at, &to);
        weave.cut_short_before(&plan, "clear a text aside", 1);
        let mut asides = weave.asides().into_iter();
        let aside = asides.find(|aside| aside.join("old/in").exists()).unwrap();
        for n in (0..MANY - 100).step_by(3) {
            std::fs::remove_file(aside.join("old").join(name(n))).unwrap();
        }
        let ended = weave.next(&weave.writer()).before;
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].way, crate::writer::Way::On);
        assert_eq!(ended[0].still_aside, Vec::<PathBuf>::new());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(status(&at.0), "");
    }

    /// Does it as the first file is about to be taken, when all that waits was read.
    fn written_as_it_begins(weave: &Weave, plan: &Plan, does: impl Fn()) -> Result<(), String> {
        let first = Cell::new(true);
        let watch = Before(|_, what: &str| {
            if what == "take what stands aside" && first.replace(false) {
                does();
            }
        });
        let went = weave.watched(&watch).write(plan, &weave.typed("write"));
        assert!(!first.get());
        went.this.map(drop).map_err(|why| why.to_string())
    }

    fn two_files(weave: &Weave) -> (CheckoutAt, Plan) {
        let from: [(&str, &[u8]); 2] = [("f", b"one"), ("g", b"one")];
        let (at, to) = between(weave, &from, |b| write(b, &[("f", b"two"), ("g", b"two")]));
        let plan = planned(weave, &at, &to);
        (at, plan)
    }

    #[test]
    fn a_file_saved_right_before_it_is_taken_is_in_its_place_again_and_all_else_goes_back() {
        let (_dir, weave) = made();
        let (at, plan) = two_files(&weave);
        let theirs = at.0.join("g");
        let went = written_as_it_begins(&weave, &plan, || {
            std::fs::write(&theirs, "a person's").unwrap();
        });
        let why = went.unwrap_err();
        assert!(why.starts_with("it was taken back: g in"), "{why}");
        assert!(why.contains(": it was changed in between"), "{why}");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"a person's");
        assert_eq!(std::fs::read(at.0.join("f")).unwrap(), b"one");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_is_written_into_a_text_that_waits_once_it_was_read_is_not_lost() {
        let (_dir, weave) = made();
        let (at, plan) = two_files(&weave);
        let went = written_as_it_begins(&weave, &plan, || {
            let asides = weave.asides().into_iter();
            let waits = asides.map(|aside| aside.join("new/g"));
            let mut waits = waits.filter(|waits| waits.exists());
            std::fs::write(waits.next().unwrap(), "a person's").unwrap();
        });
        assert_eq!(went, Ok(()));
        assert_eq!(std::fs::read(at.0.join("g")).unwrap(), b"a person's");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }
}
