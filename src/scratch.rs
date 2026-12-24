//! A folder outside the weave that a tool takes for the weave root, for a
//! tool whose answer is the file it writes.

use crate::path_spelling::CanonicalPath;
use crate::symlink::LinkTarget;
use anyhow::Context;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The weave root, stood up elsewhere at the end of the same directory names,
/// so a relative path that leaves the root finds what it finds from there.
/// Everything in it is a link to the weave's own but what a caller writes.
pub(crate) struct ScratchRoot {
    base: PathBuf,
    root: PathBuf,
    weave: PathBuf,
}

/// `path` with its `.` and `..` taken by their spelling, as tools do that
/// follow no link.
fn spelled_out(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn link(target: &Path, at: &Path) -> anyhow::Result<()> {
    if at.symlink_metadata().is_ok() {
        return Ok(());
    }
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    crate::symlink::create(target, at, LinkTarget::on_disk(target))
}

fn new_base() -> anyhow::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let temp = CanonicalPath::of(&std::env::temp_dir()).into_path_buf();
    loop {
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = temp.join(format!("rwv-scratch-{}-{next}", std::process::id()));
        match std::fs::create_dir(&base) {
            Ok(()) => return Ok(base),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", base.display())),
        }
    }
}

impl ScratchRoot {
    /// `own` are the names at the root the caller writes itself, `inherited`
    /// the names the tool also reads in the directories above it, and
    /// `reached` the paths outside the root it is known to read.
    pub(crate) fn of(
        root: &Path,
        own: &[&str],
        inherited: &[&str],
        reached: &[PathBuf],
    ) -> anyhow::Result<Self> {
        let weave = CanonicalPath::of(root).into_path_buf();
        let base = new_base()?;
        let mirrored = |path: &Path| {
            let names = path
                .components()
                .filter(|c| matches!(c, Component::Normal(_)));
            base.join(names.collect::<PathBuf>())
        };
        let scratch = Self {
            root: mirrored(&weave),
            base: base.clone(),
            weave: weave.clone(),
        };
        std::fs::create_dir_all(&scratch.root)
            .with_context(|| format!("creating {}", scratch.root.display()))?;
        scratch.link_entries(&weave, Path::new(""), own)?;
        for above in weave.ancestors().skip(1) {
            for name in inherited {
                let path = above.join(name);
                if path.exists() {
                    link(&path, &mirrored(&path))?;
                }
            }
        }
        for path in reached {
            let path = match path.strip_prefix(root) {
                Ok(inside) => spelled_out(&weave.join(inside)),
                Err(_) => spelled_out(path),
            };
            #[expect(
                clippy::disallowed_methods,
                reason = "a path is mirrored by its spelling, so what lies above it is asked of the spelling"
            )]
            let beside = path
                .ancestors()
                .take_while(|at| !weave.starts_with(at))
                .last()
                .filter(|at| !at.starts_with(&weave) && at.exists());
            if let Some(beside) = beside {
                link(beside, &mirrored(beside))?;
            }
        }
        Ok(scratch)
    }

    /// Link each entry of `from` into the folder `at` of this root, but those
    /// named in `except`.
    pub(crate) fn link_entries(
        &self,
        from: &Path,
        at: &Path,
        except: &[&str],
    ) -> anyhow::Result<()> {
        let entries = match std::fs::read_dir(from) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", from.display())),
        };
        for entry in entries {
            let entry = entry.with_context(|| format!("reading {}", from.display()))?;
            if except.iter().all(|name| entry.file_name() != **name) {
                link(&entry.path(), &self.root.join(at).join(entry.file_name()))?;
            }
        }
        Ok(())
    }

    pub(crate) fn put(&self, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        let path = self.root.join(crate::path_spelling::native_relative(name));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))
    }

    /// Put `bytes` at `path` under the root, where a folder above it is a link
    /// into the weave: that folder is stood up here, its other entries links.
    pub(crate) fn put_beneath_links(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        let mut folder = PathBuf::new();
        for name in path.parent().into_iter().flat_map(Path::components) {
            folder.push(name);
            let at = self.root.join(&folder);
            if at.is_symlink() {
                crate::symlink::remove(&at)?;
                std::fs::create_dir(&at).with_context(|| format!("creating {}", at.display()))?;
                self.link_entries(&self.weave.join(&folder), &folder, &[])?;
            }
        }
        let at = self.root.join(path);
        if at.is_symlink() {
            crate::symlink::remove(&at)?;
        }
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&at, bytes).with_context(|| format!("writing {}", at.display()))
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for ScratchRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_goes_and_what_it_linked_stays() {
        let tmp = crate::tempdir().unwrap();
        let weave = tmp.path().join("weave");
        let beside = tmp.path().join("beside");
        for dir in [weave.join("github/app"), beside.clone()] {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("held"), "held").unwrap();
        }
        std::fs::write(weave.join("own"), "the weave's").unwrap();

        let reached = [weave.join("github/app/../../../beside")];
        let scratch = ScratchRoot::of(&weave, &["own"], &[], &reached).unwrap();
        let (base, root) = (scratch.base.clone(), scratch.root().to_owned());
        assert!(!root.join("own").exists());
        scratch.put("own", b"the tool's").unwrap();
        for name in ["github/app/held", "../beside/held"] {
            assert_eq!(
                std::fs::read_to_string(root.join(name)).unwrap(),
                "held",
                "{name}"
            );
        }
        scratch
            .put_beneath_links(Path::new("github/app/held"), b"given")
            .unwrap();
        assert_eq!(
            std::fs::read(root.join("github/app/held")).unwrap(),
            b"given"
        );
        drop(scratch);

        assert!(!base.exists());
        for (path, text) in [
            (weave.join("github/app/held"), "held"),
            (beside.join("held"), "held"),
            (weave.join("own"), "the weave's"),
        ] {
            assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        }
    }
}
