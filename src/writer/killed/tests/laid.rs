//! A workweave that comes whole, beside the weave and not below it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::linked::{NewCheckout, On};
    use crate::vcs::{RawRefName, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt};

    fn root(weave: &Weave) -> PathBuf {
        weave.dir.with_file_name("beside")
    }

    pub(in super::super) fn makes(weave: &Weave, draft: &mut Draft<CommitId>) {
        for (clone, bit) in [("b", WriteBit::Writable), ("keeps", WriteBit::ReadOnly)] {
            let head = git(&weave.dir.join(clone), &["rev-parse", "HEAD"]);
            let head = CommitId::parse(&head).unwrap();
            let on = match bit {
                WriteBit::ReadOnly => On::None(weave.store(clone), head),
                WriteBit::Writable => {
                    let branch = BranchAt {
                        store: weave.store(clone),
                        branch: RawRefName::new("beside"),
                    };
                    On::New(branch, head)
                }
            };
            draft.makes_checkout(NewCheckout {
                at: CheckoutAt(root(weave).join("deep").join(clone)),
                on,
                bit,
                submodules: false,
            });
        }
    }

    pub(in super::super) fn nothing_waits(weave: &Weave, at: &str) {
        for clone in ["b", "keeps"] {
            let list = ["worktree", "list", "--porcelain"];
            let all = git(&weave.dir.join(clone), &list);
            assert!(!all.contains("/.rwv-"), "{at}: {all}");
        }
        let beside = std::fs::read_dir(weave.dir.parent().unwrap()).unwrap();
        let beside = beside.map(|one| one.unwrap().path());
        let asides: Vec<_> = beside.filter(|at| crate::writer::is_aside(at)).collect();
        assert_eq!(asides, Vec::<PathBuf>::new(), "{at}");
    }

    #[test]
    fn a_root_beside_the_weave_killed_anywhere_on_and_back_is_whole_or_not_there() {
        storages(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, BESIDE_THE_WEAVE, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, BESIDE_THE_WEAVE, dies);
            }
        });
    }
}
