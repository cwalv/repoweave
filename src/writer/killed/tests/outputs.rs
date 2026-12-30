//! What a tool writes in what goes, and git in its index, between a kill and the
//! next command.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;

    /// Write in the output of what is at `place` or lies aside, and have git write
    /// its index as it was.
    fn works_on(weave: &Weave, [place, output]: [&str; 2]) -> bool {
        let aside = weave.asides().into_iter();
        let aside = aside.map(|aside| aside.join("old").join(place));
        let mut places = aside.chain([weave.dir.join(place)]);
        let Some(at) = places.find(|at| at.join(output).exists()) else {
            return false;
        };
        std::fs::write(at.join(output).join("deep/out"), "written since").unwrap();
        std::fs::write(at.join(output).join("new"), "written since").unwrap();
        let anew = ["update-index", "--force-write-index", "--really-refresh"];
        let mut index = crate::git::git_command_in_test();
        // Where a kill left it led nowhere there is none to write.
        let _ = index.args(anew).current_dir(at).output();
        true
    }

    #[test]
    fn a_tool_that_wrote_since_the_kill_keeps_nothing_from_going() {
        in_files(|template| {
            let kinds = name_of(&[Kind::Ref, Kind::Clone, Kind::Linked]);
            let worked = std::sync::atomic::AtomicUsize::new(0);
            let stopped = until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::of(template, dir.path(), &kinds, Dies::Rwv);
                if !case.killed(Deed::Write, n) {
                    return false;
                }
                let at = format!("effect {n}");
                case.wait_for_git();
                let [stays, tooled] = Weave::OUTPUTS;
                for of in [["leaves", stays], ["goes", tooled]] {
                    worked.fetch_add(works_on(&case.weave, of).into(), Ordering::SeqCst);
                }
                let to_end_at = case.is_to_end_at(Side::To);
                case.the_next_command_ends_it(&at);
                case.ended_at(to_end_at, &at);
                true
            });
            let worked = worked.into_inner();
            assert!(stopped > 20 && worked > stopped, "{worked} of {stopped}");
        });
    }
}
