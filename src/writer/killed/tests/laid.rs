//! A workweave that comes whole, beside the weave and not below it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::Content;
    use crate::vcs::{RawRefName, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt, EntryAt, RootAt};
    use crate::workspace::WorkweaveMarker;

    fn root(weave: &Weave) -> PathBuf {
        weave.dir.with_file_name("beside")
    }

    pub(in super::super) fn makes(weave: &Weave, draft: &mut Draft<CommitId>) {
        let marker = WorkweaveMarker::path_in(&root(weave));
        let text = serde_json::to_vec(&weave.marker(&weave.dir)).unwrap();
        let marker = FileAt::Own(marker.only_rwv_writes().unwrap());
        draft.writes(marker, Some(Content::Text(crate::plan::Bytes(text))));
        for (name, to) in [("notes", "../weave/notes"), ("in/f", "../deep/b/f")] {
            let at = FileAt::AtRoot(EntryAt {
                root: RootAt(root(weave)),
                name: name.to_owned(),
            });
            draft.writes(at, Some(Content::Link(to.into())));
        }
        for (clone, bit) in [
            ("a", WriteBit::Writable),
            ("b", WriteBit::Writable),
            ("keeps", WriteBit::ReadOnly),
        ] {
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

    pub(in super::super) fn is_at(weave: &Weave, side: &Side, at: &str) {
        assert_eq!(root(weave).exists(), *side == Side::To, "{at}");
        for clone in ["a", "b", "keeps"] {
            let list = ["worktree", "list", "--porcelain"];
            let all = git(&weave.dir.join(clone), &list);
            assert!(!all.contains("/.rwv-"), "{at}: {all}");
        }
        let beside = std::fs::read_dir(weave.dir.parent().unwrap()).unwrap();
        let beside = beside.map(|one| one.unwrap().path());
        let asides: Vec<_> = beside.filter(|at| crate::writer::is_aside(at)).collect();
        assert_eq!(asides, Vec::<PathBuf>::new(), "{at}");
        if *side == Side::To && weave.dir.join("b/in").exists() {
            let b = root(weave).join("deep/b");
            let marks = git(&b, &["ls-files", "-v"]);
            assert_eq!(marks, "H f\nH in/f\nS out/f", "{at}");
            assert!(b.join("in/f").exists() && !b.join("out").exists(), "{at}");
        }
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

    #[test]
    fn a_root_with_a_checkout_of_a_sparse_clone_killed_anywhere_is_whole_or_not_there() {
        in_files(|template| {
            let b = template.dir.join("b");
            for folder in ["in", "out"] {
                std::fs::create_dir(b.join(folder)).unwrap();
                std::fs::write(b.join(folder).join("f"), folder).unwrap();
            }
            git(&b, &["add", "in", "out"]);
            git(&b, &["commit", "-q", "-m", "folders"]);
            git(&b, &["sparse-checkout", "set", "--cone", "in"]);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, BESIDE_THE_WEAVE, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, BESIDE_THE_WEAVE, dies);
            }
        });
    }
}
