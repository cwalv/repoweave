//! Files that their person keeps out of git, each with a secret in it, and addresses
//! with a password: it stands nowhere but in them and in the settings, whatever became
//! of the run that wrote them.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::{planned, Bytes};
    use crate::vcs::{OnDisk, Stands, WriteBit};
    use crate::whose::change::{CheckoutAt, EntryAt, RootAt};
    use crate::writer::on_disk::sample::{kept, text};
    use crate::writer::{ByWord, Kept};
    use std::os::unix::fs::PermissionsExt;

    const SECRET: &str = "made-up-secret";
    /// One that git ignores and one that it doesn't know.
    const REPLACED: [&str; 2] = ["replaced.env", "lines"];
    const PASSWORD: &str = "made-up-password";
    pub(in super::super) const ADDRESS: &str = "https://a:made-up-password@h/x";
    const NEW_ADDRESS: &str = "https://made-up-password-too@h/y";
    /// Of settings in "a", each with what it says before and after.
    const ADDRESSES: [(&str, Option<&str>, Option<&str>); 3] = [
        ("url-changes", Some(ADDRESS), Some(NEW_ADDRESS)),
        ("url-comes", None, Some(NEW_ADDRESS)),
        ("url-goes", Some(ADDRESS), None),
    ];
    const THEIRS: [&str; 3] = ["made.env", "goes.env", "at-root"];

    fn at_root(weave: &Weave) -> FileAt {
        FileAt::AtRoot(EntryAt {
            root: RootAt(weave.dir.clone()),
            name: "at-root".to_owned(),
        })
    }

    pub(in super::super) fn make(weave: &Weave) {
        std::fs::write(weave.note(".gitignore"), "*.env\n").unwrap();
        weave.has_git_track_the_notes();
        for name in REPLACED.into_iter().chain(["goes.env"]) {
            std::fs::write(weave.note(name), format!("{SECRET} was in {name}")).unwrap();
        }
        let only_theirs = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(weave.note("replaced.env"), only_theirs).unwrap();
        types_the_old_addresses(weave);
    }

    pub(in super::super) fn types_the_old_addresses(weave: &Weave) {
        for (name, from, _) in ADDRESSES {
            let key = weave.key("a", name).key;
            let args = match from {
                Some(address) => vec!["--replace-all", &key, address],
                None if weave.values("a", &key).is_empty() => continue,
                None => vec!["--unset-all", &key],
            };
            git(&weave.dir.join("a"), &[&["config"], &args[..]].concat());
        }
    }

    pub(in super::super) fn writes(weave: &Weave, draft: &mut Draft<CommitId>) {
        for name in REPLACED.into_iter().chain(["made.env"]) {
            draft.writes(weave.file(name), text(&format!("{SECRET} is in {name}")));
        }
        draft.writes(weave.file("goes.env"), None);
        draft.writes(at_root(weave), text(SECRET));
        for (name, _, to) in ADDRESSES {
            let to = to.map(|to| Bytes(to.into()));
            draft.sets(weave.key("a", name), to.into_iter().collect());
        }
        draft.moves(weave.branch("b", "back"), Some(weave.commit("b", "one")));
    }

    fn has_it(bytes: &[u8], mark: &str) -> bool {
        let mut windows = bytes.windows(mark.len());
        windows.any(|window| window == mark.as_bytes())
    }

    /// Every object is looked at, for one that nothing leads to lies there all the
    /// same. What lies aside is a file of the person's on its way, and an open entry has
    /// an address in full, to go on with.
    fn is_in_no_store_and_no_entry(weave: &Weave, at: &str) {
        for clone in ["notes", "a", "b", "c"] {
            let mut asks = crate::git::git_command_in_test();
            asks.args(["cat-file", "--batch-all-objects", "--batch"]);
            let all = asks.current_dir(weave.dir.join(clone)).output().unwrap();
            assert!(
                all.status.success() && !all.stdout.is_empty(),
                "{at}: {clone}"
            );
            for mark in [SECRET, PASSWORD] {
                assert!(!has_it(&all.stdout, mark), "{at}: in an object of {clone}");
            }
        }
        for file in below(&weave.dir.join(crate::writer::entry::DIR)) {
            let text = std::fs::read(&file).unwrap();
            assert!(!has_it(&text, SECRET), "{at}: in {}", file.display());
        }
    }

    pub(in super::super) fn is_nowhere_else(weave: &Weave, at: &str) {
        is_in_no_store_and_no_entry(weave, at);
        let all_with = |mark: &str| {
            let mut has = below(&weave.dir);
            has.retain(|file| std::fs::read(file).is_ok_and(|text| has_it(&text, mark)));
            has
        };
        let settings = weave.store("a").0.join("config");
        assert_eq!(all_with(PASSWORD), [settings], "{at}");
        let mut has = all_with(SECRET);
        let theirs = REPLACED.iter().chain(&THEIRS);
        let theirs: Vec<PathBuf> = theirs
            .flat_map(|name| [weave.note(name), weave.dir.join(name)])
            .collect();
        has.retain(|file| !theirs.contains(file));
        assert_eq!(has, Vec::<PathBuf>::new(), "{at}");
        if let Ok(replaced) = weave.note("replaced.env").metadata() {
            assert_eq!(replaced.permissions().mode() & 0o777, 0o600, "{at}");
        }
    }

    fn made() -> (tempfile::TempDir, Weave) {
        let (dir, weave) = crate::writer::on_disk::sample::made();
        make(&weave);
        (dir, weave)
    }

    fn taking_back(weave: &Weave) -> Plan {
        types_the_old_addresses(weave);
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap()
    }

    fn named(plan: &Plan) -> Vec<String> {
        let left = plan.left().iter();
        let mut named: Vec<String> = left
            .map(|left| {
                let Thing::Path(at) = &left.thing else {
                    panic!("{left}");
                };
                format!("{}: {}", at.path, left.why)
            })
            .collect();
        named.sort();
        named
    }

    const GONE_FOR_GOOD: &str = "git doesn't have the file, so rwv kept no text of it, and what \
                                 stood there can't be brought back";

    #[test]
    fn a_secret_is_in_no_plan_no_store_and_no_entry_and_its_file_has_the_mode_it_had() {
        let (_dir, weave) = made();
        let plan = weave.plan(|draft| writes(&weave, draft));
        let said = plan.to_string();
        assert!(!said.contains(SECRET) && !said.contains(PASSWORD), "{said}");
        let changes = said
            .lines()
            .find(|line| line.starts_with("rwv.url-changes"));
        let says = "from \"https://***@h/x\", whose password rwv doesn't keep, to \
                    \"https://***@h/y\"";
        assert!(changes.is_some_and(|line| line.ends_with(says)), "{said}");
        let goes = said.lines().find(|line| line.starts_with("goes.env"));
        let says = "from 30 bytes, which no undo brings back, to nothing";
        assert!(goes.is_some_and(|line| line.ends_with(says)), "{said}");
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        is_nowhere_else(&weave, "written");

        let undo = taking_back(&weave);
        let lost = ["goes.env", "lines", "replaced.env"];
        assert_eq!(
            named(&undo),
            lost.map(|at| format!("{at}: {GONE_FOR_GOOD}"))
        );
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert!(!weave.note("made.env").exists());
        assert!(!at_root(&weave).path().exists());
        let lines = std::fs::read_to_string(weave.note("lines")).unwrap();
        assert_eq!(lines, format!("{SECRET} is in lines"));
        let back = weave.commit("b", "three");
        let stands = weave.stands("b", "refs/heads/back");
        assert_eq!(stands.as_deref(), Some(back.as_str()));
        is_nowhere_else(&weave, "undone");
    }

    /// One that they took away is back already.
    #[test]
    fn an_undo_leaves_a_made_file_that_was_changed_and_takes_the_others_back() {
        let (_dir, weave) = made();
        let plan = weave.plan(|draft| writes(&weave, draft));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        std::fs::write(weave.note("made.env"), "theirs").unwrap();
        std::fs::remove_file(at_root(&weave).path()).unwrap();
        let undo = taking_back(&weave);
        let named = named(&undo);
        let says = "made.env: it was changed since".to_owned();
        assert!(named.contains(&says), "{named:?}");
        assert!(!named.iter().any(|named| named.contains("at-root")));
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        let made = std::fs::read_to_string(weave.note("made.env")).unwrap();
        assert_eq!(made, "theirs");
        assert!(!at_root(&weave).path().exists());
        let back = weave.commit("b", "three");
        let stands = weave.stands("b", "refs/heads/back");
        assert_eq!(stands.as_deref(), Some(back.as_str()));
    }

    /// What it says goes to a terminal, and to whoever is sent that.
    #[test]
    fn a_secret_that_changed_since_the_plan_is_not_said() {
        let (_dir, weave) = made();
        let plan = weave.plan(|draft| writes(&weave, draft));
        std::fs::write(weave.note("goes.env"), format!("{SECRET}, another")).unwrap();
        let went = weave.writer().write(&plan, &weave.typed("write"));
        let why = went.this.unwrap_err().to_string();
        assert!(why.contains("goes.env") && !why.contains(SECRET), "{why}");
    }

    fn says_no_password(said: &impl ToString) -> String {
        let said = said.to_string();
        assert!(!said.contains(PASSWORD), "{said}");
        said
    }

    /// Whether it's git that names it, or rwv.
    #[test]
    fn what_a_person_is_told_of_a_run_has_no_password_in_it() {
        let (_dir, weave) = made();
        let writer = weave.writer();
        let address = |said: &str| vec![Bytes(said.into())];
        let mut typed = weave.typed("write");
        typed.args.push(ADDRESS.to_owned());

        let plan = weave.plan(|draft| writes(&weave, draft));
        let key = weave.key("a", "url-changes").key;
        let theirs = "https://made-up-password-of-theirs@h/x";
        git(&weave.dir.join("a"), &["config", &key, theirs]);
        let moved = says_no_password(&writer.write(&plan, &typed).this.unwrap_err());
        assert!(moved.contains("in what isn't shown of it"), "{moved}");

        // Git reads no such key, and says so with the whole command.
        let refused = weave.plan(|draft| draft.sets(weave.key("a", "no_key"), address(ADDRESS)));
        let went = writer.write(&refused, &typed).this.unwrap_err();
        assert!(matches!(went, NotWritten::Refused(_)), "{went:?}");
        assert!(says_no_password(&went).contains("***@h/x"), "{went}");

        let tool = weave.plan(|draft| {
            let mut tool = weave.tool("");
            tool.args = vec!["no-such-command".to_owned(), ADDRESS.to_owned()];
            draft.runs(tool, &format!("type {ADDRESS}"), Vec::new());
        });
        says_no_password(&tool);
        let ended = writer.write(&tool, &typed).this.unwrap().unwrap();
        says_no_password(&ended.run);
        let owed: Vec<_> = ended.owed().map(says_no_password).collect();
        assert!(owed[0].contains("`type https://***@h/x`"), "{owed:?}");
        writer.told(&ended).unwrap();
        is_nowhere_else(&weave, "a tool that failed");
    }

    /// By a release that says something else there. What can't be read is quoted.
    #[test]
    fn a_password_in_an_entry_that_cannot_be_read_is_neither_said_nor_kept() {
        let (_dir, case) = cut_short(entered_and_nothing_moved);
        let file = case.weave.entry_files().remove(0);
        let mut entry: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        entry["changes"][0]["kind"] = ADDRESS.into();
        std::fs::write(&file, entry.to_string()).unwrap();
        let writer = case.weave.writer();
        let unreadable = writer.open().unwrap().unreadable.remove(0);
        assert!(says_no_password(&unreadable).contains("https://***@h/x"));
        let ended = writer.end_by_word(unreadable.id()).unwrap();
        let ByWord::Stays(stays) = &ended else {
            panic!("{ended:?}");
        };
        says_no_password(stays);
        assert!(matches!(stays.kept, Kept::InStore { .. }), "{stays}");
        is_in_no_store_and_no_entry(&case.weave, "ended by word");
        assert!(case.weave.entry_files().is_empty());
    }

    /// Not even where the plan's own commit would have git know it from then on.
    #[test]
    fn a_plan_that_has_a_commit_take_in_what_git_ignores_is_refused() {
        let (_dir, weave) = crate::writer::on_disk::sample::made();
        let b = weave.dir.join("b");
        for name in ["ignored", "unknown"] {
            std::fs::write(b.join(name), "ours").unwrap();
        }
        git(&b, &["add", "ignored", "unknown"]);
        git(&b, &["commit", "-q", "-m", "has them"]);
        let has_them = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        git(&b, &["reset", "-q", "--hard", "HEAD~"]);
        std::fs::write(weave.excluded("b"), "ignored\n").unwrap();
        let writer = weave.writer();
        let takes_up = |name: &'static str| {
            std::fs::write(b.join(name), "a person's").unwrap();
            let file = Some(OnDisk::Bytes(kept(&b, "100644", "a person's")));
            let now = Stands { index: None, file };
            let otherwise = Otherwise {
                taken_up: [(name.into(), now)].into(),
                ..Otherwise::default()
            };
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                let at = CheckoutAt(b.clone());
                let (head, to) = (weave.head_of(&at, "b"), has_them.clone());
                let otherwise = otherwise.clone();
                draft.brings_otherwise(at, head, to, WriteBit::Writable, &[], otherwise);
                Ok(Planned::Plan(draft))
            };
            let planned = planned(&writer.snapshot(), &planner).unwrap();
            std::fs::remove_file(b.join(name)).unwrap();
            planned
        };
        match takes_up("ignored") {
            Planned::Refused(why) => {
                assert!(why.contains("git is told to ignore ignored"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(takes_up("unknown"), Planned::Plan(_)));
    }

    fn cut_short(is_it: impl Fn(&Case) -> bool) -> (tempfile::TempDir, Case) {
        let (_template, template) = made();
        killed_where(&template, KEPT_OUT, Dies::Rwv, is_it)
    }

    fn cleans_away(weave: &Weave) {
        for aside in weave.asides() {
            std::fs::remove_dir_all(aside).unwrap();
        }
    }

    #[test]
    fn a_run_whose_text_was_cleaned_away_goes_back_and_names_the_file() {
        let (_dir, case) = cut_short(entered_and_nothing_moved);
        is_in_no_store_and_no_entry(&case.weave, "cut short");
        cleans_away(&case.weave);
        let ended = case.weave.end_open().unwrap().remove(0);
        assert_eq!(ended.way, Way::Back);
        let why = ended.why.join("; ");
        let says = ": what was to stand there lay at ";
        assert!(
            why.starts_with("replaced.env in ") && why.contains(says),
            "{why}"
        );
        case.all_are(&Side::From, "went back");
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// Once a ref has moved there is no way back.
    #[test]
    fn a_file_whose_text_was_cleaned_away_is_left_and_named_where_the_run_goes_on() {
        let is_at_the_end = |case: &Case| {
            !case.weave.entry_files().is_empty() && case.sides().iter().all(|at| *at == Side::To)
        };
        let (_dir, case) = cut_short(is_at_the_end);
        cleans_away(&case.weave);
        std::fs::remove_file(case.weave.note("made.env")).unwrap();
        let ended = case.weave.end_open().unwrap().remove(0);
        assert_eq!(ended.way, Way::On);
        let left = left(&ended);
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left[0].starts_with("made.env in "), "{left:?}");
        let says = ": what was to stand there lay at ";
        assert_eq!(left[0].matches(says).count(), 1, "{left:?}");
        assert_eq!(left[0].matches("made.env in ").count(), 1, "{left:?}");
        assert!(!case.weave.note("made.env").exists());
        is_nowhere_else(&case.weave, "went on");
    }

    /// A tool that removes empty folders leaves the one copy that there is.
    #[test]
    fn a_text_that_still_waits_beside_a_cleaned_folder_is_put_in_its_place() {
        let (_dir, case) = cut_short(entered_and_nothing_moved);
        for aside in case.weave.asides() {
            std::fs::remove_dir(aside.join("old")).unwrap();
        }
        assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
        case.all_are(&Side::To, "went on");
    }

    #[test]
    fn a_secret_of_a_run_that_is_ended_where_it_stands_is_nowhere_else() {
        let (_dir, case) = cut_short(entered_and_nothing_moved);
        let file = case.weave.entry_files().remove(0);
        let id = file.file_stem().unwrap().to_str().unwrap();
        case.weave.writer().end_by_word(id).unwrap();
        is_nowhere_else(&case.weave, "ended by word");
    }

    #[test]
    fn a_secret_killed_anywhere_on_and_back_is_nowhere_else() {
        let (_dir, template) = made();
        for dies in [Dies::Rwv, Dies::GitToo] {
            let stopped = killed_everywhere(&template, KEPT_OUT, dies);
            assert!(stopped > 40, "{stopped} effects");
            undone_everywhere(&template, KEPT_OUT, dies);
        }
    }
}
