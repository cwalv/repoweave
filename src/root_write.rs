//! A real file at a path an ecosystem tool writes through its weave-root link.
//!
//! The link exists before the file so a tool's first write lands in the
//! project directory, and the tools measured keep it: they write in place
//! through it, or resolve it and rename over its target. Two things still
//! leave a real file at the root: a tool that renames a temporary file over a
//! link that dangles, and any tool writing where the link is missing. That
//! file is the tool's output, not an occupant. A verb that may write takes it
//! into the project directory and puts the link back; one that may not
//! reports it.

use crate::manifest::{Manifest, ProjectName};
use crate::vcs::Vcs;
use crate::whose::parts::ProjectFiles;
use crate::whose::{tools, Kept};
use crate::workspace::{project_dir, WorkspaceSession};
use std::path::{Path, PathBuf};

/// Whether a root file can be taken into the project without losing the
/// project's own copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// With what goes into a restore point first.
    Adopt(Vec<Kept>),
    /// The project's copy was changed and can't be kept, or nobody can say.
    Conflict,
}

/// A real file found at `name` under the weave root, with the project copy
/// taking it in would replace.
#[derive(Debug, Clone)]
pub(crate) struct RootWrite {
    pub name: String,
    pub owner: ProjectName,
    pub bytes: Vec<u8>,
    project_copy: Option<Vec<u8>>,
}

/// The real file at `name`, if that is what stands there. A link, a directory
/// or nothing is not a root write.
pub(crate) fn read(
    root: &Path,
    owner: &ProjectName,
    name: &str,
) -> anyhow::Result<Option<RootWrite>> {
    let path = root.join(crate::path_spelling::native_relative(name));
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let bytes = std::fs::read(&path)?;
    let dir = project_dir(root, owner);
    let project_copy = match std::fs::read(dir.join(crate::path_spelling::native_relative(name))) {
        Ok(copy) => Some(copy),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    Ok(Some(RootWrite {
        name: name.to_string(),
        owner: owner.clone(),
        bytes,
        project_copy,
    }))
}

impl RootWrite {
    pub(crate) fn verdict(&self, vcs: &dyn Vcs, root: &Path) -> anyhow::Result<Verdict> {
        if self
            .project_copy
            .as_ref()
            .is_none_or(|copy| *copy == self.bytes)
        {
            return Ok(Verdict::Adopt(Vec::new()));
        }
        let manifest =
            Manifest::from_path(&project_dir(root, &self.owner).join(Manifest::FILE_NAME))?;
        let session = WorkspaceSession::new(root);
        let files = ProjectFiles::new(vcs, &session, &self.owner, &manifest, &manifest);
        let kept = tools::before_replacing(vcs, &files, root, &self.name)?;
        Ok(kept.map_or(Verdict::Conflict, Verdict::Adopt))
    }

    /// The file changes that take this root file into its project: the
    /// project copy takes its bytes, and the root file goes so the link can
    /// stand there again.
    pub(crate) fn adoption(&self, root: &Path) -> Vec<Op> {
        let dest =
            project_dir(root, &self.owner).join(crate::path_spelling::native_relative(&self.name));
        let mut ops = Vec::new();
        if std::fs::read(&dest).ok().as_deref() != Some(self.bytes.as_slice()) {
            ops.push(Op::Write {
                path: dest,
                bytes: self.bytes.clone(),
            });
        }
        ops.push(Op::Remove {
            path: root.join(crate::path_spelling::native_relative(&self.name)),
        });
        ops
    }

    fn in_project(&self) -> String {
        in_project(&self.owner, &self.name)
    }

    /// What a verb that may not write says about it.
    pub(crate) fn unadopted_message(&self, root: &Path) -> String {
        unadopted(root, &self.owner, &self.name, "doctor --fix")
    }

    fn conflict_reason(&self) -> String {
        format!(
            "`{name}` at the weave root and `{project}` differ, and the project's copy can't be \
             kept before it is replaced",
            name = self.name,
            project = self.in_project()
        )
    }

    fn conflict_remedy(&self) -> String {
        format!(
            "To keep the root's, delete `{}`; to keep the project's, delete `{}` at the weave \
             root",
            self.in_project(),
            self.name
        )
    }

    /// What is said when the root file cannot be taken over the project's copy.
    pub(crate) fn conflict_message(&self, root: &Path) -> String {
        format!(
            "{}, so neither is taken over the other and the link is left out. {}. Then re-run \
             `{}`",
            self.conflict_reason(),
            self.conflict_remedy(),
            crate::workspace::rwv_line(root, "doctor --fix")
        )
    }

    /// Why selecting `incoming` in place of this file's owner is refused.
    pub(crate) fn switch_refusal_message(&self, incoming: &ProjectName) -> String {
        format!(
            "{reason}; switching would leave `{name}` at the root for whichever project next \
             surfaces that name to take in. {remedy}. Then run `rwv doctor --fix` and re-run \
             `rwv activate {incoming}`",
            reason = self.conflict_reason(),
            name = self.name,
            remedy = self.conflict_remedy(),
        )
    }
}

fn in_project(owner: &ProjectName, name: &str) -> String {
    format!("{}/{name}", crate::workspace::project_rel_path(owner))
}

/// What is said of a tool's file at `name` that stays at the root, with the
/// `verb` that takes it in.
pub(crate) fn unadopted(root: &Path, owner: &ProjectName, name: &str, verb: &str) -> String {
    format!(
        "`{name}` at the weave root is a real file a tool wrote where its link belongs, not yet \
         taken into `{}`; its link is left out until it is. Run `{}` to adopt it",
        in_project(owner, name),
        crate::workspace::rwv_line(root, verb)
    )
}

/// One file change, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Write { path: PathBuf, bytes: Vec<u8> },
    Remove { path: PathBuf },
}

/// What a path held before a change.
#[derive(Debug)]
enum Prior {
    Absent,
    File(Vec<u8>),
    Link(PathBuf),
}

/// Every path a pass changed, with what it held first, so a pass that fails
/// partway can put each one back.
#[derive(Debug, Default)]
pub(crate) struct FileJournal {
    priors: Vec<(PathBuf, Prior)>,
}

impl FileJournal {
    fn note(&mut self, path: &Path) -> anyhow::Result<()> {
        if self.priors.iter().any(|(noted, _)| noted == path) {
            return Ok(());
        }
        let prior = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Prior::Absent,
            Err(e) => return Err(e.into()),
            Ok(meta) if meta.file_type().is_symlink() => Prior::Link(std::fs::read_link(path)?),
            Ok(_) => Prior::File(std::fs::read(path)?),
        };
        self.priors.push((path.to_path_buf(), prior));
        Ok(())
    }

    /// Carry out `ops`, noting what each path held before touching it.
    pub(crate) fn apply(&mut self, ops: &[Op]) -> anyhow::Result<()> {
        for op in ops {
            match op {
                Op::Write { path, bytes } => {
                    self.note(path)?;
                    crate::durable_file::replace(path, bytes)?;
                }
                Op::Remove { path } => {
                    self.note(path)?;
                    remove_entry(path)?;
                }
            }
        }
        Ok(())
    }

    /// Put every noted path back as it was, newest change first. Returns the
    /// paths that could not be.
    pub(crate) fn roll_back(self) -> Vec<PathBuf> {
        let mut unrestored = Vec::new();
        for (path, prior) in self.priors.into_iter().rev() {
            let restored = match prior {
                Prior::Absent => remove_entry(&path).or_else(absent_is_done).is_ok(),
                Prior::File(bytes) => crate::durable_file::replace(&path, &bytes).is_ok(),
                Prior::Link(target) => {
                    let kind = crate::symlink::LinkTarget::on_disk(
                        &path.parent().unwrap_or(Path::new("")).join(&target),
                    );
                    remove_entry(&path).or_else(absent_is_done).is_ok()
                        && crate::symlink::create(&target, &path, kind).is_ok()
                }
            };
            if !restored {
                unrestored.push(path);
            }
        }
        unrestored
    }
}

fn absent_is_done(e: std::io::Error) -> std::io::Result<()> {
    if e.kind() == std::io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(e)
    }
}

/// Unlink a file or a link by what it is.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    if path.symlink_metadata()?.file_type().is_symlink() {
        crate::symlink::remove(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(repo: &Path, args: &[&str]) {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn commit(repo: &Path) {
        git(
            repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=T",
                "commit",
                "-qm",
                "c",
            ],
        );
    }

    fn commit_lock(repo: &Path, bytes: &str) {
        std::fs::write(repo.join("Cargo.lock"), bytes).unwrap();
        git(repo, &["add", "Cargo.lock"]);
        commit(repo);
    }

    type State<'a> = (&'a str, &'a dyn Fn(&Path));

    /// Whether taking a root `Cargo.lock` in keeps the copy of a project repo
    /// that `stage` left in some state; `None` where it isn't taken in.
    fn keeps_over(stage: impl FnOnce(&Path)) -> Option<bool> {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let repo = project(root);
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "rwv.toml"]);
        commit(&repo);
        stage(&repo);
        keeps(root)
    }

    fn project(root: &Path) -> PathBuf {
        let member = root.join("github/acme/server");
        std::fs::create_dir_all(&member).unwrap();
        let package = "[package]\nname = \"server\"\nversion = \"0.1.0\"\n";
        std::fs::write(member.join("Cargo.toml"), package).unwrap();
        let project = root.join("projects/demo");
        std::fs::create_dir_all(&project).unwrap();
        let manifest = "[repositories.\"github/acme/server\"]\ntype = \"git\"\n\
             url = \"https://example.com/server.git\"\nbranch = \"main\"\nrole = \"owned\"\n";
        std::fs::write(project.join("rwv.toml"), manifest).unwrap();
        project
    }

    fn keeps(root: &Path) -> Option<bool> {
        std::fs::write(root.join("Cargo.lock"), "# the tool's\n").unwrap();
        let write = read(root, &ProjectName::new("demo").unwrap(), "Cargo.lock");
        let vcs = crate::vcs::project_vcs();
        let verdict = write.unwrap().unwrap().verdict(vcs.as_ref(), root);
        match verdict.unwrap() {
            Verdict::Adopt(kept) => Some(!kept.is_empty()),
            Verdict::Conflict => None,
        }
    }

    fn write_lock(repo: &Path, text: &str) {
        std::fs::write(repo.join("Cargo.lock"), text).unwrap();
    }

    fn note_lock(repo: &Path, text: &str) {
        let digest = crate::owned_state::owned_digest(text.as_bytes());
        let edit = |own: &mut crate::owned_state::OwnTexts| {
            own.files.insert("Cargo.lock".to_owned(), digest);
        };
        crate::owned_state::edit_own_texts(repo, edit).unwrap();
    }

    #[test]
    fn a_root_write_over_what_nobody_changed_keeps_nothing() {
        let states: [State; 6] = [
            ("no copy", &|_| {}),
            ("the same text", &|repo| write_lock(repo, "# the tool's\n")),
            ("as rwv last wrote it", &|repo| {
                write_lock(repo, "# rwv's\n");
                note_lock(repo, "# rwv's\n");
            }),
            ("as committed", &|repo| commit_lock(repo, "# committed\n")),
            ("beside an edit of another file", &|repo| {
                commit_lock(repo, "# committed\n");
                std::fs::write(repo.join("notes"), "# edited\n").unwrap();
            }),
            ("as committed under a hiding flag", &|repo| {
                commit_lock(repo, "# committed\n");
                git(repo, &["update-index", "--assume-unchanged", "Cargo.lock"]);
            }),
        ];
        for (state, stage) in states {
            assert_eq!(keeps_over(stage), Some(false), "{state}");
        }
    }

    #[test]
    fn a_root_write_over_a_copy_somebody_changed_keeps_that_first() {
        let hidden = |repo: &Path, flag: &str| {
            commit_lock(repo, "# committed\n");
            git(repo, &["update-index", flag, "Cargo.lock"]);
            write_lock(repo, "# hidden edit\n");
        };
        let states: [State; 7] = [
            ("untracked", &|repo| write_lock(repo, "# untracked\n")),
            ("changed since rwv wrote it", &|repo| {
                write_lock(repo, "# moved\n");
                note_lock(repo, "# rwv's\n");
            }),
            ("changed since its commit", &|repo| {
                commit_lock(repo, "# committed\n");
                write_lock(repo, "# edited\n");
            }),
            ("staged", &|repo| {
                commit_lock(repo, "# committed\n");
                write_lock(repo, "# staged\n");
                git(repo, &["add", "Cargo.lock"]);
            }),
            ("assumed unchanged", &|repo| {
                hidden(repo, "--assume-unchanged")
            }),
            ("outside the sparse checkout", &|repo| {
                hidden(repo, "--skip-worktree")
            }),
            ("renamed to it and edited", &|repo| {
                std::fs::write(repo.join("old.lock"), "# committed\n").unwrap();
                git(repo, &["add", "old.lock"]);
                commit(repo);
                git(repo, &["mv", "old.lock", "Cargo.lock"]);
                write_lock(repo, "# edited on top\n");
            }),
        ];
        for (state, stage) in states {
            assert_eq!(keeps_over(stage), Some(true), "{state}");
        }
    }

    #[test]
    fn a_root_write_over_a_changed_copy_in_no_repository_is_not_taken_in() {
        let tmp = crate::tempdir().unwrap();
        write_lock(&project(tmp.path()), "# the project's\n");
        assert_eq!(keeps(tmp.path()), None);
    }
}
