//! Files that stand as their person wrote them, where git would write them
//! otherwise, beside one that a commit brings and one that git is given back.

#[cfg(test)]
pub(super) mod tests {
    use super::super::beside::tests::{list, make_swept};
    use super::super::*;
    use crate::vcs::{OnDisk, Stands};
    use crate::writer::on_disk::sample::kept;

    const ENDS: [(&str, &str); 2] = [("committed", "key = 0\nother"), ("ours", "key = 1\nother")];

    fn with_crlf(text: &str) -> String {
        text.replace('\n', "\r\n")
    }

    type Written = fn(&str) -> String;

    /// The person's own, each with how they wrote it.
    const THEIRS: [(&str, Written); 4] = [
        ("crlf", with_crlf),
        ("filtered", |text| text.replace("key", "Key")),
        ("lf", str::to_owned),
        ("program", str::to_owned),
    ];

    /// Its bytes are those that git writes, and only the plan says whose they
    /// are. No commit changes it.
    const GIVEN_BACK: &str = "given-back";

    fn mode_of(path: &str) -> &'static str {
        match path {
            "program" => "100755",
            _ => "100644",
        }
    }

    fn make(weave: &Weave) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let b = weave.dir.join("b");
        std::fs::write(b.join(GIVEN_BACK), ENDS[0].1).unwrap();
        std::fs::write(b.join("program"), "").unwrap();
        std::fs::set_permissions(b.join("program"), PermissionsExt::from_mode(0o755)).unwrap();
        for (name, text) in ENDS {
            for path in ["brought", "crlf", "filtered", "lf", "program"] {
                std::fs::write(b.join(path), text).unwrap();
            }
            git(&b, &["add", "."]);
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            make_swept(&b, name);
        }
        list(weave);
        git(&b, &["reset", "-q", "--hard", "refs/x/committed"]);
        crate::git::LineEndings::Converted.pin(&b);
        for (key, value) in [
            ("smudge", "tr a-z A-Z"),
            ("clean", "tr A-Z a-z"),
            ("required", "true"),
        ] {
            git(&b, &["config", &format!("filter.up.{key}"), value]);
        }
        std::fs::create_dir_all(b.join(".git/info")).unwrap();
        std::fs::write(b.join(".git/info/attributes"), "filtered filter=up\n").unwrap();
        let by_git = ["brought", GIVEN_BACK].map(|path| (path, with_crlf as Written));
        for (path, written) in THEIRS.into_iter().chain(by_git) {
            std::fs::write(b.join(path), written(ENDS[0].1)).unwrap();
        }
        git(&b, &["add", "."]);
        assert_eq!(git(&b, &["status", "--porcelain"]), "");
        b
    }

    pub(in super::super) fn brings(weave: &Weave, draft: &mut Draft<CommitId>) {
        let b = weave.dir.join("b");
        let stands = |path: &str, text: &str, written: Written| Stands {
            index: Some(kept(&b, mode_of(path), text)),
            file: Some(OnDisk::Bytes(kept(&b, mode_of(path), &written(text)))),
        };
        let mut otherwise = Otherwise::default();
        for (path, written) in THEIRS {
            let [now, then] = ENDS.map(|(_, text)| stands(path, text, written));
            otherwise.taken_up.insert(path.to_owned(), now);
            otherwise.comes_to.insert(path.to_owned(), then);
        }
        let now = stands(GIVEN_BACK, ENDS[0].1, with_crlf);
        otherwise.taken_up.insert(GIVEN_BACK.to_owned(), now);
        weave.brings_clone(draft, "b", "ours", otherwise);
    }

    #[test]
    fn files_to_the_byte_killed_anywhere_on_and_back_end_with_the_bytes_of_one_side() {
        in_files(|template| {
            make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, TO_THE_BYTE, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, TO_THE_BYTE, dies);
            }
        });
    }
}
