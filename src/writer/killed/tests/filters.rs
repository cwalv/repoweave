//! A checkout whose files go through a filter of the person's, as those of Git
//! LFS do: what is stored of each is a pointer, and its content lies elsewhere.

#[cfg(test)]
mod tests {
    use super::super::*;

    /// Speaks git's filter protocol for as long as git runs, or filters one file
    /// where it's told which way.
    const FILTER: &str = r#"#!/bin/sh
contents=$1
packet() {
  size=$(dd bs=1 count=4 2>/dev/null)
  [ -n "$size" ] || exit 0
  size=$((0x$size))
  [ "$size" -gt 4 ] || return 1
  dd bs=1 count=$((size - 4)) 2>/dev/null
}
say() { printf '%04x%s\n' $((${#1} + 5)) "$1"; }
end() { printf 0000; }
filter() {
  case "$1 $(head -c 8 "$2")" in
    "clean pointer "*) cat "$2" > "$3" ;;
    clean*)
      key=$(cksum < "$2" | tr ' ' -)
      cp "$2" "$contents/$key.$$" && mv "$contents/$key.$$" "$contents/$key"
      echo "pointer $key" > "$3" ;;
    "smudge pointer "*)
      key=$(sed 's/pointer //' "$2")
      if [ -e "$contents/pointers-only" ]; then cat "$2" > "$3"
      elif [ -e "$contents/$key" ]; then cp "$contents/$key" "$3"
      else echo "no content for $key" >&2; return 1; fi ;;
    *) cat "$2" > "$3" ;;
  esac
}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -n "$2" ]; then
  cat > "$work/in"
  filter "$2" "$work/in" "$work/out" || exit 1
  cat "$work/out"
  exit 0
fi
while packet > /dev/null; do :; done
say git-filter-server; say version=2; end
while packet > /dev/null; do :; done
say capability=clean; say capability=smudge; end
while :; do
  command=
  while line=$(packet); [ -n "$line" ]; do
    case $line in command=*) command=${line#*=} ;; esac
  done
  [ -n "$command" ] || exit 0
  : > "$work/in"
  while packet >> "$work/in"; do :; done
  if filter "$command" "$work/in" "$work/out"; then
    say status=success; end
    size=$(wc -c < "$work/out")
    [ "$size" -eq 0 ] || { printf '%04x' $((size + 4)); cat "$work/out"; }
    end; end
  else say status=error; end; fi
done
"#;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Runs {
        Once,
        AsAProcess,
        GitLfs,
    }

    fn has_git_lfs() -> bool {
        let mut asks = crate::test_env::command("git-lfs");
        asks.arg("version").output().is_ok()
    }

    /// A weave in whose clones every file goes through [`FILTER`].
    struct Filtered {
        dir: tempfile::TempDir,
        weave: Weave,
    }

    impl Filtered {
        fn made(runs: Runs) -> Self {
            let dir = crate::tempdir().unwrap();
            let of_git = dir.path().join("of-git");
            std::fs::create_dir(&of_git).unwrap();
            std::fs::create_dir(dir.path().join("contents")).unwrap();
            std::fs::write(dir.path().join("filter"), FILTER).unwrap();
            let attributes = dir.path().join("attributes");
            std::fs::write(&attributes, "* filter=it\n").unwrap();
            let starts = Self::starts(dir.path());
            let ways = match runs {
                Runs::Once => ["clean", "smudge"]
                    .map(|way| (way, format!("{starts} {way}")))
                    .to_vec(),
                Runs::AsAProcess => vec![("process", starts)],
                Runs::GitLfs => vec![
                    ("clean", "git-lfs clean -- %f".to_owned()),
                    ("smudge", "git-lfs smudge -- %f".to_owned()),
                    ("process", "git-lfs filter-process".to_owned()),
                ],
            };
            let mut config = format!(
                "[core]\n\tattributesFile = {}\n[filter \"it\"]\n\trequired = true\n",
                attributes.display()
            );
            for (key, way) in ways {
                config += &format!("\t{key} = {way}\n");
            }
            std::fs::write(of_git.join("config"), config).unwrap();
            let of_git = format!("--template={}", of_git.display());
            let weave = Weave::make(&dir.path().join("template"), &[&of_git]);
            Self { dir, weave }
        }

        fn starts(dir: &Path) -> String {
            let (filter, contents) = (dir.join("filter"), dir.join("contents"));
            format!("sh '{}' '{}'", filter.display(), contents.display())
        }

        fn set(&self, key: &str, value: &str) {
            set(&self.weave, key, value);
        }

        fn lose_the_new_contents(&self) {
            let of_lfs = self.weave.dir.join("a/.git/lfs/objects");
            let mut contents = below(&self.dir.path().join("contents"));
            if of_lfs.exists() {
                contents.extend(below(&of_lfs));
            }
            for file in contents {
                let text = std::fs::read_to_string(&file).unwrap();
                if ["new\n", "made\n"].contains(&text.as_str()) {
                    std::fs::remove_file(file).unwrap();
                }
            }
        }

        fn brought(&self) -> Went {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                self.weave.sample(&[Kind::Checkout], &mut draft);
                Ok(Planned::Plan(draft))
            };
            let typed = self.weave.typed("write");
            let went = self.weave.writer().write_planned(&planner, &typed);
            let this = went.this.map(|planned| match planned {
                Planned::Plan(ended) => ended,
                other => panic!("{other:?}"),
            });
            Went {
                before: went.before,
                left: went.left,
                this,
                goes_on: went.goes_on,
            }
        }

        fn stands(&self) -> Vec<(PathBuf, Vec<u8>)> {
            let member = self.weave.member().0;
            let mut files = below(&member);
            files.push(self.weave.dir.join("a/.git/worktrees/member/index"));
            let read = |file: PathBuf| (file.clone(), std::fs::read(file).unwrap());
            files.into_iter().map(read).collect()
        }

        fn status(&self) -> String {
            git(&self.weave.member().0, &["status", "--porcelain"])
        }
    }

    fn set(weave: &Weave, key: &str, value: &str) {
        let key = format!("filter.it.{key}");
        git(&weave.dir.join("a"), &["config", &key, value]);
    }

    #[test]
    fn a_filtered_checkout_killed_anywhere_ends_on_one_side() {
        for runs in [Runs::Once, Runs::AsAProcess] {
            let of = Filtered::made(runs);
            let stored = git(&of.weave.dir.join("a"), &["show", "refs/x/after:changes"]);
            assert!(stored.starts_with("pointer "), "{stored}");
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(&of.weave, &name_of(&[Kind::Checkout]), dies);
                assert!(stopped > 6, "{runs:?}: {stopped} effects");
            }
        }
    }

    #[test]
    fn a_filter_that_must_work_and_fails_is_named_and_nothing_is_written() {
        type Fails<'t> = &'t dyn Fn(&Filtered);
        let ways: [(Runs, Fails<'_>, &str); 5] = [
            (
                Runs::AsAProcess,
                &Filtered::lose_the_new_contents,
                "no content for",
            ),
            (
                Runs::AsAProcess,
                &|of| of.set("process", "no-such-filter"),
                "no-such-filter",
            ),
            (
                Runs::Once,
                &Filtered::lose_the_new_contents,
                "no content for",
            ),
            (
                Runs::Once,
                &|of| of.set("smudge", "no-such-filter"),
                "no-such-filter",
            ),
            (
                Runs::Once,
                &|of| of.set("clean", "echo its own words >&2; exit 1"),
                "its own words",
            ),
        ];
        for (runs, fails, words) in ways {
            let of = Filtered::made(runs);
            fails(&of);
            let before = of.stands();
            let why = of.brought().this.unwrap_err().to_string();
            assert!(why.contains(words), "{runs:?}, {words}: {why}");
            assert!(!why.contains("changed"), "{why}");
            assert_eq!(of.stands(), before, "{why}");
            assert_eq!(of.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{why}");
        }
    }

    /// As git goes on there, and what it says of it reaches the person.
    #[test]
    fn a_filter_that_need_not_work_leaves_the_text_as_it_is_stored() {
        for (runs, words) in [
            (Runs::Once, "external filter"),
            (Runs::AsAProcess, "no content for"),
        ] {
            let of = Filtered::made(runs);
            of.set("required", "false");
            of.lose_the_new_contents();
            let dir = crate::tempdir().unwrap();
            let case = Case::new(&of.weave, dir.path(), &[Kind::Checkout], Dies::Rwv);
            let out = case.child(Deed::Write, 0).output().unwrap();
            let member = case.weave.member();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains(&format!("{member}: ")), "{runs:?}: {said}");
            assert!(said.contains(words), "{runs:?}: {said}");
            assert!(!String::from_utf8_lossy(&out.stdout).contains(words));
            let text = || std::fs::read_to_string(member.0.join("changes")).unwrap();
            assert!(text().starts_with("pointer "), "{}", text());
            assert_eq!(git(&member.0, &["status", "--porcelain"]), "");
            assert!(!case.killed(Deed::Undo, 0), "{runs:?}");
            assert_eq!(text(), "old\n");
        }
    }

    #[test]
    fn pointers_whose_contents_nobody_wants_come_as_they_are() {
        let of = Filtered::made(Runs::AsAProcess);
        std::fs::write(of.dir.path().join("contents/pointers-only"), "").unwrap();
        let member = of.weave.member().0;
        std::fs::remove_file(member.join("changes")).unwrap();
        git(&member, &["checkout", "-q", "."]);
        of.lose_the_new_contents();
        of.brought().this.unwrap();
        let text = std::fs::read_to_string(member.join("changes")).unwrap();
        assert!(text.starts_with("pointer "), "{text}");
        assert_eq!(of.status(), "");
    }

    #[test]
    fn a_run_goes_on_after_a_kill_though_its_filter_is_gone() {
        let of = Filtered::made(Runs::AsAProcess);
        let plan = name_of(&[Kind::Checkout]);
        let (_dir, case) = killed_where(&of.weave, &plan, Dies::Rwv, entered_and_nothing_moved);
        set(&case.weave, "process", "no-such-filter");
        assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
        case.all_are(&Side::To, "its filter is gone");
    }

    #[test]
    fn git_lfs_itself_does_as_the_filter_that_plays_it() {
        if !has_git_lfs() {
            return crate::report_skip("git-lfs is not on PATH");
        }
        let of = Filtered::made(Runs::GitLfs);
        let stored = git(&of.weave.dir.join("a"), &["show", "refs/x/after:changes"]);
        assert!(stored.starts_with("version https://git-lfs"), "{stored}");
        for dies in [Dies::Rwv, Dies::GitToo] {
            let stopped = killed_everywhere(&of.weave, &name_of(&[Kind::Checkout]), dies);
            assert!(stopped > 6, "{stopped} effects");
        }

        of.lose_the_new_contents();
        let before = of.stands();
        let why = of.brought().this.unwrap_err().to_string();
        assert!(why.contains("git-lfs") || why.contains("LFS"), "{why}");
        assert_eq!(of.stands(), before, "{why}");
        assert_eq!(of.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{why}");

        of.set("process", "git-lfs filter-process --skip");
        of.brought().this.unwrap();
        let text = std::fs::read_to_string(of.weave.member().0.join("changes")).unwrap();
        assert!(text.starts_with("version https://git-lfs"), "{text}");
        assert_eq!(of.status(), "");
    }
}
