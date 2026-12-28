use crate::plan::{planned, planned_after, Bytes, Draft, FileAt, Otherwise, Plan, Planned};
use crate::state_file::StateFile;
use crate::vcs::{CommitId, Stands, WriteBit};
use crate::whose::change::{CheckoutAt, PathAt, Region, RegionAt};
use crate::writer::effects::Watch;
use crate::writer::on_disk::sample::{git, made, text, Weave};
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

    undone(&weave);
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
        plan.contains(
            "3 of its files stood read-only before, and a way back has them writable too: f, plain"
        ),
        "{plan}"
    );
}

/// The clone's own move to a commit that changes, makes and takes away files,
/// one of them a program and one a link.
fn to_next(weave: &Weave) -> CommitId {
    let c = weave.dir.join("c");
    std::fs::write(c.join("plain"), "next\n").unwrap();
    std::fs::write(c.join("made"), "made\n").unwrap();
    std::fs::write(c.join("program"), "made\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("plain", c.join("link")).unwrap();
    git(&c, &["add", "plain", "made", "program"]);
    #[cfg(unix)]
    git(&c, &["add", "link"]);
    git(&c, &["update-index", "--chmod=+x", "program"]);
    git(&c, &["rm", "-q", "f"]);
    git(&c, &["commit", "-qm", "next"]);
    git(&c, &["checkout-index", "-q", "-f", "-u", "program"]);
    let next = CommitId::parse(&git(&c, &["rev-parse", "HEAD"])).unwrap();
    git(&c, &["reset", "-q", "--keep", "HEAD~1"]);
    next
}

fn brings(weave: &Weave, draft: &mut Draft<CommitId>, to: &CommitId, bit: WriteBit) {
    let head = weave.head_of(&at(weave), "c");
    draft.brings(at(weave), head, to.clone(), bit);
}

fn undone(weave: &Weave) {
    let writer = weave.writer();
    let kept = writer.finished(&weave.store("a")).unwrap();
    let back = writer.taking_back(kept[0].as_ref().unwrap()).unwrap();
    write(weave, &writer, &back);
}

#[test]
fn a_checkout_whose_files_become_read_only_moves_in_the_same_go_and_back() {
    let (_dir, weave) = made();
    let (c, other) = with_files(&weave);
    let next = to_next(&weave);
    let before = git(&c, &["status", "--porcelain"]);
    let settled = StateFile::Settled.in_dir(&weave.store("c").0);
    let settled = FileAt::Own(settled.only_rwv_writes().unwrap());
    let plan = weave.plan(|draft| {
        draft.has_files(at(&weave), weave.store("c"), ReadOnly);
        brings(&weave, draft, &next, ReadOnly);
        draft.writes(settled.clone(), text("read-only"));
    });
    write(&weave, &weave.writer(), &plan);
    assert_eq!(git(&c, &["rev-parse", "HEAD"]), next.as_str());
    let stands = ["plain", "made", "program", "shared", "edited", "untracked"];
    assert_eq!(
        stands.map(|it| is_read_only(&c.join(it))),
        [true, true, true, true, false, false]
    );
    assert!(!is_read_only(&other));
    assert_eq!(git(&c, &["status", "--porcelain"]), before);
    undone(&weave);
    let stands = ["f", "plain", "shared", "edited", "untracked"];
    assert_eq!(stands.map(|it| is_read_only(&c.join(it))), [false; 5]);
    assert_eq!(git(&c, &["status", "--porcelain"]), before);
    assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
}

#[test]
fn a_read_only_checkout_that_moves_brings_its_files_so_and_a_way_back_has_each_as_it_was() {
    let (_dir, weave) = made();
    let (c, _) = with_files(&weave);
    let next = to_next(&weave);
    write(&weave, &weave.writer(), &to(&weave, ReadOnly));
    let by_hand = c.join("plain");
    let meta = by_hand.symlink_metadata().unwrap();
    crate::settle::set_writable(&by_hand, &meta, true).unwrap();
    let plan = || weave.plan(|draft| brings(&weave, draft, &next, ReadOnly));
    let again = weave.dir.join("again");
    let add = ["worktree", "add", "-q", "--detach", again.to_str().unwrap()];
    git(&c, &add);
    let fails = Before(|what: &str| {
        if what == "put git's file in its place" {
            git(&again, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        }
    });
    let went = weave.watched(&fails).write(&plan(), &weave.typed("write"));
    assert!(
        matches!(went.this, Err(NotWritten::WentBack(_))),
        "{:?}",
        went.this
    );
    git(&again, &["checkout", "-q", "--detach"]);
    let of = |names: [&str; 2]| names.map(|it| is_read_only(&c.join(it)));
    assert_eq!(of(["plain", "f"]), [false, true]);

    write(&weave, &weave.writer(), &plan());
    assert_eq!(of(["plain", "made"]), [true, true]);
    assert!(is_read_only(&c.join("program")));
    undone(&weave);
    assert_eq!(of(["plain", "f"]), [true, true]);
}

#[test]
fn a_persons_part_that_a_move_brings_along_stays_writable() {
    let (_dir, weave) = made();
    let (c, _) = with_files(&weave);
    let next = to_next(&weave);
    std::fs::write(c.join("plain"), "theirs\n").unwrap();
    let text = |name: &str| {
        Some(crate::vcs::Tracked {
            mode: "100644".to_owned(),
            id: git(&c, &["hash-object", "-w", name]),
        })
    };
    let (theirs, index) = (text("plain"), Some(text_at(&c, ":plain")));
    let stands = Stands {
        index,
        file: theirs.clone(),
    };
    std::fs::write(c.join("untracked"), "theirs and next\n").unwrap();
    let both = Stands {
        index: Some(text_at(&c, &format!("{next}:plain"))),
        file: text("untracked"),
    };
    let otherwise = Otherwise {
        taken_up: [("plain".to_owned(), stands)].into(),
        comes_to: [("plain".to_owned(), both)].into(),
        ..Otherwise::default()
    };
    let plan = weave.plan(|draft| {
        let head = weave.head_of(&at(&weave), "c");
        let to = next.clone();
        draft.brings_otherwise(at(&weave), head, to, ReadOnly, otherwise.clone());
        draft.has_files(at(&weave), weave.store("c"), ReadOnly);
    });
    let named = plan.left()[0].to_string();
    assert!(named.contains("edited, plain"), "{named}");
    write(&weave, &weave.writer(), &plan);
    assert_eq!(read(&c.join("plain")), "theirs and next\n");
    let of = ["plain", "made", "shared"].map(|it| is_read_only(&c.join(it)));
    assert_eq!(of, [false, true, true]);
}

fn text_at(c: &Path, of: &str) -> crate::vcs::Tracked {
    crate::vcs::Tracked {
        mode: "100644".to_owned(),
        id: git(c, &["rev-parse", of]),
    }
}

fn refused(weave: &Weave, draft: impl Fn(&mut Draft<CommitId>)) -> String {
    let plan = planned(&weave.writer().snapshot(), &|_, mut it: Draft<CommitId>| {
        it.has_files(at(weave), weave.store("c"), ReadOnly);
        draft(&mut it);
        Ok(Planned::Plan(it))
    });
    match plan.unwrap() {
        Planned::Refused(why) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_else_changes_in_the_checkout_in_one_go_is_refused_by_name() {
    let (_dir, weave) = made();
    let (c, _) = with_files(&weave);
    let next = to_next(&weave);
    let file = PathAt {
        checkout: at(&weave),
        path: "f".to_owned(),
    };
    let region = RegionAt {
        file: file.clone(),
        region: Region::Managed("own".to_owned()),
    };
    let bytes = |text: &str| Bytes(text.into());
    let stretch = vec![(bytes(&read(&c.join("f"))), bytes("own"))];
    let elsewhere = CheckoutAt(weave.dir.join("moved"));
    type Drafts<'t> = &'t dyn Fn(&mut Draft<CommitId>);
    let beside: [Drafts<'_>; 5] = [
        &|draft| brings(&weave, draft, &next, Writable),
        &|draft| draft.writes(FileAt::InCheckout(file.clone()), text("own")),
        &|draft| draft.region(region.clone(), stretch.clone()),
        &|draft| draft.moves_clone(at(&weave), elsewhere.clone()),
        &|draft| draft.has_files(at(&weave), weave.store("c"), Writable),
    ];
    for (n, draft) in beside.into_iter().enumerate() {
        let why = refused(&weave, draft);
        let named = why.contains("in one go") || why.contains("two ends");
        assert!(named && why.contains(c.to_str().unwrap()), "{n}: {why}");
    }
}

#[test]
fn write_bits_are_not_planned_on_top_of_a_plan_that_changes_the_same_files() {
    let (_dir, weave) = made();
    with_files(&weave);
    let next = to_next(&weave);
    let writer = weave.writer();
    let now = writer.snapshot();
    let first = weave.plan(|draft| brings(&weave, draft, &next, ReadOnly));
    let then = planned_after(&now.after(&first), &|_, mut draft: Draft<CommitId>| {
        draft.has_files(at(&weave), weave.store("c"), ReadOnly);
        Ok(Planned::Plan(draft))
    });
    let why = format!("{:?}", then.err());
    assert!(why.contains("a plan before this one"), "{why}");
}

/// What an editor writes that holds the file open goes where that file is: under
/// its other name, where it was taken from here, and else in its place.
#[test]
fn what_is_written_into_a_file_held_open_is_lost_nowhere() {
    use std::io::Write;
    let (_dir, weave) = made();
    let (c, other) = with_files(&weave);
    let hold = |name: &str| {
        let mut open = std::fs::OpenOptions::new();
        open.append(true).open(c.join(name)).unwrap()
    };
    let mut held = ["shared", "plain"].map(hold);
    write(&weave, &weave.writer(), &to(&weave, ReadOnly));
    held.iter_mut()
        .for_each(|file| file.write_all(b"more\n").unwrap());
    assert_eq!(read(&other), "shared\nmore\n");
    assert_eq!(read(&c.join("shared")), "shared\n");
    assert_eq!(read(&c.join("plain")), "plain\nmore\n");
}

#[test]
fn the_files_of_a_submodule_stay_as_they_are() {
    let (_dir, weave) = made();
    let (c, _) = with_files(&weave);
    let from = weave.dir.join("a");
    let add = ["submodule", "-q", "add", from.to_str().unwrap(), "sub"];
    git(
        &c,
        &[&["-c", "protocol.file.allow=always"], &add[..]].concat(),
    );
    git(&c, &["commit", "-qm", "sub"]);
    write(&weave, &weave.writer(), &to(&weave, ReadOnly));
    assert!(is_read_only(&c.join(".gitmodules")));
    assert!(!is_read_only(&c.join("sub/f")));
    assert!(is_read_only(&c.join("plain")));
}
