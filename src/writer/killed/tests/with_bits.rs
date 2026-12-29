//! A checkout that moves in one go with whether its files are writable.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::vcs::WriteBit::ReadOnly;

    const OTHER: &str = "other-name";

    /// One file that stays has a second name.
    pub(in super::super) fn brings(weave: &Weave, draft: &mut Draft<CommitId>) {
        let (member, other) = (weave.member(), weave.dir.join(OTHER));
        if !other.exists() {
            std::fs::hard_link(member.0.join("stays"), other).unwrap();
        }
        let head = weave.head_of(&member, "a");
        draft.has_files(member.clone(), weave.store("a"), ReadOnly);
        draft.brings(member, head, weave.commit("a", "after"), ReadOnly, &[]);
    }

    fn is_read_only(at: &Path) -> bool {
        at.metadata().unwrap().permissions().readonly()
    }

    /// Every file is as the side has it that the rest stands at, and the one of
    /// the second name is as it was.
    fn all_are_alike(case: &Case, at: &str) {
        let member = case.weave.member().0;
        let is_to = case.sides()[0] == Side::To;
        for path in git(&member, &["ls-files"]).lines() {
            if path != "next" {
                assert_eq!(is_read_only(&member.join(path)), is_to, "{at}: {path}");
            }
        }
        let other = case.weave.dir.join(OTHER);
        assert!(!is_read_only(&other), "{at}");
        assert_eq!(std::fs::read_to_string(other).unwrap(), "stays\n");
        assert_eq!(git(&member, &["status", "--porcelain"]), "", "{at}");
    }

    fn stopped_everywhere(template: &Weave, deed: Deed, dies: Dies) -> usize {
        until_through(|n| {
            let dir = crate::tempdir().unwrap();
            let case = Case::of(template, dir.path(), WITH_BITS, dies);
            let at = format!("{deed:?}, {dies:?} dies, effect {n}");
            let there = match deed {
                Deed::Undo => {
                    assert!(!case.killed(Deed::Write, usize::MAX));
                    all_are_alike(&case, &at);
                    Side::From
                }
                _ => Side::To,
            };
            if !case.killed(deed, n) {
                case.all_are(&there, &at);
                all_are_alike(&case, &at);
                return false;
            }
            if case.had_no_git_to_kill() {
                return true;
            }
            case.all_stand_at_a_side(&at);
            let to_end_at = case.is_to_end_at(there);
            case.the_next_command_ends_it(&at);
            case.ended_at(to_end_at, &at);
            all_are_alike(&case, &at);
            true
        })
    }

    #[test]
    fn a_move_and_its_write_bits_killed_anywhere_on_and_back_end_on_one_side() {
        in_files(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                for deed in [Deed::Write, Deed::Undo] {
                    let stopped = stopped_everywhere(template, deed, dies);
                    assert!(stopped > 20, "{deed:?}: {stopped} effects");
                }
            }
        });
    }

    /// While another file is still to be brought.
    #[test]
    fn a_file_that_a_person_saves_where_a_kill_left_none_is_theirs() {
        in_files(|template| {
            let c = template.dir.join("c");
            std::fs::write(c.join("later"), "later\n").unwrap();
            git(&c, &["add", "later"]);
            git(&c, &["commit", "-qm", "later"]);
            let bits = name_of(&[Kind::Bits]);
            let is_away = |case: &Case| !case.weave.dir.join("c/f").exists();
            let (_dir, case) = killed_where(template, &bits, Dies::Rwv, is_away);
            let c = case.weave.dir.join("c");
            assert!(!is_read_only(&c.join("later")));
            std::fs::write(c.join("f"), "a person's").unwrap();
            assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
            assert_eq!(std::fs::read_to_string(c.join("f")).unwrap(), "a person's");
            assert_eq!(
                [c.join("f"), c.join("later")].map(|at| is_read_only(&at)),
                [false, true]
            );
        });
    }
}
