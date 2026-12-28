use crate::plan::{planned, Draft, Plan, Planned};
use crate::vcs::{CommitId, WriteBit};
use crate::whose::change::CheckoutAt;
use crate::writer::effects::Watch;
use crate::writer::on_disk::sample::{git, made, Weave};
use crate::writer::{Ended, NotWritten, Writer};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use WriteBit::{ReadOnly, Writable};

struct Before<F: Fn(&str)>(F);

impl<F: Fn(&str)> Watch for Before<F> {
    fn before(&self, _: usize, what: &str, _: &[u32]) {
        (self.0)(what);
    }

    fn after(&self, _: usize) {}
}

fn is_read_only(at: &Path) -> bool {
    at.metadata().unwrap().permissions().readonly()
}

/// The clone's files: one edited, one shared with `other`, and one of neither.
fn with_files(weave: &Weave) -> (PathBuf, PathBuf) {
    let (c, other) = (weave.dir.join("c"), weave.dir.join("other"));
    for name in ["edited", "shared", "plain"] {
        std::fs::write(c.join(name), format!("{name}\n")).unwrap();
    }
    git(&c, &["add", "."]);
    git(&c, &["commit", "-qm", "files"]);
    std::fs::hard_link(c.join("shared"), &other).unwrap();
    std::fs::write(c.join("edited"), "a person's\n").unwrap();
    std::fs::write(c.join("untracked"), "a person's\n").unwrap();
    (c, other)
}

fn to(weave: &Weave, side: WriteBit) -> Plan {
    weave.plan(|draft| draft.has_files(at(weave), weave.store("c"), side))
}

fn at(weave: &Weave) -> CheckoutAt {
    CheckoutAt(weave.dir.join("c"))
}

fn write(weave: &Weave, writer: &Writer<'_>, plan: &Plan) -> Ended {
    let went = writer.write(plan, &weave.typed("write")).this;
    went.unwrap().unwrap()
}

fn read(at: &Path) -> String {
    std::fs::read_to_string(at).unwrap()
}

#[test]
fn tracked_files_lose_the_write_bit_and_an_undo_gives_it_back() {
    let (_dir, weave) = made();
    let (c, other) = with_files(&weave);
    let before = git(&c, &["status", "--porcelain"]);
    let plan = to(&weave, ReadOnly);
    assert!(plan.left()[0].why.contains("edited"), "{plan}");
    write(&weave, &weave.writer(), &plan);
    let stands =
        ["f", "plain", "shared", "edited", "untracked"].map(|it| is_read_only(&c.join(it)));
    assert_eq!(stands, [true, true, true, false, false]);
    assert!(!is_read_only(&other));
    assert_eq!([read(&other), read(&c.join("shared"))], ["shared\n"; 2]);
    assert_eq!(read(&c.join("edited")), "a person's\n");
    assert_eq!(git(&c, &["status", "--porcelain"]), before);
    assert!(to(&weave, ReadOnly).does_nothing());

    let kept = weave.writer().finished(&weave.store("a")).unwrap();
    let back = weave
        .writer()
        .taking_back(kept[0].as_ref().unwrap())
        .unwrap();
    write(&weave, &weave.writer(), &back);
    assert!(["f", "plain", "shared"]
        .iter()
        .all(|it| !is_read_only(&c.join(it))));
    assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
}

#[test]
fn a_file_that_gets_its_write_bit_back_leaves_the_one_it_was_linked_to_read_only() {
    let (_dir, weave) = made();
    let (c, other) = with_files(&weave);
    write(&weave, &weave.writer(), &to(&weave, ReadOnly));
    std::fs::remove_file(&other).unwrap();
    std::fs::hard_link(c.join("shared"), &other).unwrap();
    write(&weave, &weave.writer(), &to(&weave, Writable));
    assert_eq!(
        [is_read_only(&c.join("shared")), is_read_only(&other)],
        [false, true]
    );
}

#[test]
fn a_file_saved_while_it_is_parted_keeps_its_text_and_all_goes_back() {
    for name in ["shared", "plain"] {
        let (_dir, weave) = made();
        let (c, _) = with_files(&weave);
        let saved = Cell::new(false);
        let watch = Before(|what: &str| {
            let now = what == "take what stands aside" || what == "set the write bit";
            if now && !saved.replace(true) {
                std::fs::write(c.join("shared"), "saved\n").unwrap();
                std::fs::write(c.join("plain"), "saved\n").unwrap();
            }
        });
        let went = weave
            .watched(&watch)
            .write(&to(&weave, ReadOnly), &weave.typed("write"));
        assert!(
            matches!(went.this, Err(NotWritten::WentBack(_))),
            "{:?}",
            went.this
        );
        assert_eq!(read(&c.join(name)), "saved\n");
        assert!(["f", "plain", "shared"]
            .iter()
            .all(|it| !is_read_only(&c.join(it))));
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }
}

#[test]
fn what_stood_on_the_other_side_already_is_named_in_the_plan() {
    let (_dir, weave) = made();
    let (c, _) = with_files(&weave);
    write(&weave, &weave.writer(), &to(&weave, ReadOnly));
    std::fs::write(c.join("new"), "new\n").unwrap();
    git(&c, &["add", "new"]);
    git(&c, &["commit", "-qm", "new"]);
    let plan = to(&weave, ReadOnly).to_string();
    assert!(
        plan.contains("but for 3 that a way back changes too"),
        "{plan}"
    );
}

#[test]
fn a_checkout_does_not_move_in_one_go_with_its_write_bits() {
    let (_dir, weave) = made();
    let plan = planned(
        &weave.writer().snapshot(),
        &|_, mut draft: Draft<CommitId>| {
            weave.brings_clone(&mut draft, "c", "two", crate::plan::Otherwise::default());
            draft.has_files(at(&weave), weave.store("c"), ReadOnly);
            Ok(Planned::Plan(draft))
        },
    );
    let Planned::Refused(why) = plan.unwrap() else {
        panic!("it isn't refused");
    };
    assert!(why.contains("in one go"), "{why}");
}
