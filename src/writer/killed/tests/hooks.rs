//! A kill while a hook runs, which is shown a git directory beside the store's.

#[cfg(test)]
mod tests {
    use super::super::*;
    use std::time::{Duration, Instant};

    /// Every file of the project's store but those that git puts together anew.
    fn kept_in(weave: &Weave) -> Vec<PathBuf> {
        let mut files = below(&weave.dir.join("b/.git"));
        files.retain(|file| file.iter().all(|name| name != "reftable"));
        files
    }

    fn shown(weave: &Weave) -> Vec<PathBuf> {
        let mut files = below(&weave.dir);
        files.retain(|file| file.to_string_lossy().contains("rwv-scratch-"));
        files
    }

    /// The folder it leaves leads to the store's own: what clears it away goes
    /// no further than the links.
    #[test]
    fn what_a_kill_while_a_hook_runs_leaves_goes_and_nothing_it_leads_to() {
        storages(|template| {
            let before = Project::brought(template).stands(template);
            let dir = crate::tempdir().unwrap();
            let case = Case::of(template, dir.path(), "", Dies::Rwv);
            let project = Project::of(&case.weave);
            let runs = dir.path().join("runs");
            let waits = format!(
                "git tag by-hook; : > '{0}'\n\
                 for i in $(seq 600); do [ -e '{0}' ] || exit 0; sleep 0.1; done; exit 1",
                runs.display()
            );
            project.hook("pre-commit", &waits);
            let stood = kept_in(&case.weave);
            let mut run = case.child(Deed::Makes, usize::MAX).spawn().unwrap();
            let began = Instant::now();
            while !runs.exists() {
                assert!(began.elapsed() < Duration::from_secs(60), "no hook ran");
                std::thread::sleep(Duration::from_millis(10));
            }
            run.kill().unwrap();
            run.wait().unwrap();
            std::fs::remove_file(&runs).unwrap();
            assert_ne!(shown(&case.weave), Vec::<PathBuf>::new());
            let stands = |when: &str| {
                let stands = kept_in(&case.weave);
                let gone = stood.iter().filter(|file| !stands.contains(file));
                assert_eq!(gone.collect::<Vec<_>>(), Vec::<&PathBuf>::new(), "{when}");
            };
            stands("killed");
            assert_eq!(project.stands(&case.weave), before);
            let tag = ["for-each-ref", "refs/tags/by-hook"];
            assert_eq!(git(&project.at.0, &tag), "");

            project.hook("pre-commit", "exit 0");
            let writer = case.the_next_commands("after the hook");
            let went = project.write_with(&writer, &case.weave, &Otherwise::default());
            assert!(went.this.is_ok(), "{went:?}");
            assert!(project.is_at_the_new_ones(&case.weave));
            assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
            assert_eq!(shown(&case.weave), Vec::<PathBuf>::new());
            stands("cleared");
        });
    }
}
