//! Files whose names aren't text, which come, change, go and take a folder's
//! place, and one of them that stands to the byte.

#[cfg(test)]
pub(super) mod tests {
    use super::super::beside::tests::{list, make_swept};
    use super::super::*;
    use crate::tree_path::TreePath;
    use crate::vcs::{OnDisk, Stands};
    use crate::writer::on_disk::sample::{kept, note};

    const TO_THE_BYTE: &[u8] = b"lf\xff";
    const FILES: [(&[u8], [Option<&str>; 2]); 7] = [
        (b"changes\xff", [Some("one"), Some("two")]),
        (b"goes\xff", [Some("one"), None]),
        (b"made\xff/in\xfe", [None, Some("two")]),
        (b"stays\xff", [Some("one"), Some("one")]),
        (b"turns\xff/in\xfe", [Some("one"), None]),
        (b"turns\xff", [None, Some("two")]),
        (TO_THE_BYTE, [Some("one\ntwo"), Some("two\ntwo")]),
    ];

    fn make(weave: &Weave) {
        let b = weave.dir.join("b");
        for (n, name) in ["committed", "ours"].into_iter().enumerate() {
            for (path, texts) in FILES {
                if texts[n].is_none() {
                    note(&b, &TreePath::of_bytes(path), None);
                }
            }
            for (path, texts) in FILES {
                if let Some(text) = texts[n] {
                    note(&b, &TreePath::of_bytes(path), Some(text));
                }
            }
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            git(&b, &["reset", "-q", "--hard"]);
            make_swept(&b, name);
        }
        list(weave);
        git(&b, &["reset", "-q", "--hard", "refs/x/committed"]);
        crate::git::LineEndings::Converted.pin(&b);
        let theirs = TreePath::of_bytes(TO_THE_BYTE).on_disk().unwrap();
        std::fs::write(b.join(theirs), "one\ntwo").unwrap();
    }

    pub(in super::super) fn brings(weave: &Weave, draft: &mut Draft<CommitId>) {
        let b = weave.dir.join("b");
        let stands = |text: &str| Stands {
            index: Some(kept(&b, "100644", text)),
            file: Some(OnDisk::Bytes(kept(&b, "100644", text))),
        };
        let path = TreePath::of_bytes(TO_THE_BYTE);
        let otherwise = Otherwise {
            taken_up: [(path.clone(), stands("one\ntwo"))].into(),
            comes_to: [(path, stands("two\ntwo"))].into(),
            ..Otherwise::default()
        };
        weave.brings_clone(draft, "b", "ours", otherwise);
    }

    #[test]
    fn files_whose_names_are_no_text_killed_anywhere_on_and_back_end_on_one_side() {
        in_files(|template| {
            make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, BYTES, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, BYTES, dies);
            }
        });
    }

    #[test]
    fn write_bits_of_files_whose_names_are_no_text_killed_anywhere_end_on_one_side() {
        in_files(|template| {
            let c = template.dir.join("c");
            for path in [&b"n\xff"[..], b"in\xff/n\xfe"] {
                note(&c, &TreePath::of_bytes(path), Some("one"));
            }
            git(&c, &["commit", "-q", "-m", "names"]);
            git(&c, &["reset", "-q", "--hard"]);
            let bits = name_of(&[Kind::Bits]);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, &bits, dies);
                assert!(stopped > 5, "{stopped} effects");
                undone_everywhere(template, &bits, dies);
            }
        });
    }
}
