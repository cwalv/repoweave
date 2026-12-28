//! Commits that the person has signed, by a stand-in for the program that signs.

#[cfg(test)]
mod tests {
    use super::super::merges::tests::{all_but_objects, Merge};
    use super::super::*;

    /// What git starts to sign for `gpg.format`, which notes what it was given.
    #[derive(Debug, Clone, Copy)]
    struct Signer {
        format: &'static str,
        program: &'static str,
        signs: &'static str,
        signature: &'static str,
    }

    const SIGNERS: [Signer; 2] = [
        Signer {
            format: "openpgp",
            program: "gpg.program",
            signs: "cat >> \"$given\"; echo '[GNUPG:] SIG_CREATED ' >&2\n\
                    echo '-----BEGIN PGP SIGNATURE-----'; echo stands; \
                    echo '-----END PGP SIGNATURE-----'",
            signature: "PGP",
        },
        Signer {
            format: "ssh",
            program: "gpg.ssh.program",
            signs: "for text; do :; done; cat \"$text\" >> \"$given\"\n\
                    { echo '-----BEGIN SSH SIGNATURE-----'; echo stands; \
                    echo '-----END SSH SIGNATURE-----'; } > \"$text.sig\"",
            signature: "SSH",
        },
    ];

    impl Signer {
        fn given(weave: &Weave) -> PathBuf {
            weave.dir.with_file_name("given")
        }

        fn signs_in(self, weave: &Weave, clone: &str, script: &str) {
            let store = weave.store(clone).0;
            let given = Self::given(weave);
            let script = format!("given='{}'\n{script}", given.display());
            let programs = weave.dir.with_file_name("programs");
            hook_in(&programs, clone, &script);
            let program = programs.join(clone);
            for (key, value) in [
                ("commit.gpgSign", "true"),
                ("gpg.format", self.format),
                ("user.signingKey", "key::ssh-ed25519 AAAA"),
                (self.program, program.to_str().unwrap()),
            ] {
                git(&store, &["config", key, value]);
            }
        }
    }

    fn signature(at: &Path) -> String {
        let commit = git(at, &["cat-file", "commit", "HEAD"]);
        let (headers, _) = commit.split_once("\n\n").unwrap();
        let signature = headers.split_once("\ngpgsig ").map(|(_, of)| of);
        signature.unwrap_or_default().to_owned()
    }

    #[test]
    fn every_commit_a_plan_makes_is_signed_as_the_hooks_left_it() {
        for signer in SIGNERS {
            let (_dir, weave) = made();
            let project = Project::made(&weave);
            for clone in ["a", "b"] {
                signer.signs_in(&weave, clone, signer.signs);
            }
            project.hook("commit-msg", "echo 'by a hook' >> \"$1\"");
            let went = project.write(&weave, &Otherwise::default()).this;
            assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
            assert!(project.is_at_the_new_ones(&weave), "{signer:?}");
            for at in [&weave.member(), &project.at] {
                let signature = signature(&at.0);
                assert!(signature.contains("stands"), "{at}: {signature}");
                assert!(signature.contains(signer.signature), "{at}: {signature}");
            }
            let given = std::fs::read_to_string(Signer::given(&weave)).unwrap();
            assert!(given.contains("by a hook"), "{signer:?}: {given}");

            let merge = Merge::in_a_clone(&weave);
            merge.hook("commit-msg", "echo 'by a hook of a merge' >> \"$1\"");
            merge.write(&weave).unwrap();
            assert!(signature(&merge.at.0).contains("stands"), "{signer:?}");
            let given = std::fs::read_to_string(Signer::given(&weave)).unwrap();
            assert!(given.contains("by a hook of a merge"), "{given}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_signer_that_fails_or_is_not_there_is_named_and_nothing_is_written_but_objects() {
        for signer in SIGNERS {
            let (_dir, weave) = made();
            let project = Project::made(&weave);
            signer.signs_in(&weave, "a", signer.signs);
            signer.signs_in(&weave, "b", "echo 'the card is out' >&2; exit 2");
            let writes = |expected: &str| {
                let before = all_but_objects(&weave);
                let went = project.write(&weave, &Otherwise::default()).this;
                let Err(NotWritten::Refused(why)) = went else {
                    panic!("{signer:?}: {went:?}");
                };
                assert!(why.contains(expected), "{why}");
                assert_eq!(all_but_objects(&weave), before, "{why}");
            };
            writes("the card is out");
            git(&project.at.0, &["config", signer.program, "no-such-signer"]);
            writes("no-such-signer");
        }
    }

    #[test]
    fn where_git_cannot_read_whether_to_sign_nothing_is_written_but_objects() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        git(&project.at.0, &["config", "commit.gpgSign", "perhaps"]);
        let before = all_but_objects(&weave);
        let went = project.write(&weave, &Otherwise::default()).this;
        let Err(NotWritten::Refused(why)) = went else {
            panic!("{went:?}");
        };
        assert!(why.contains("'perhaps'"), "{why}");
        assert_eq!(all_but_objects(&weave), before, "{why}");
    }
}
