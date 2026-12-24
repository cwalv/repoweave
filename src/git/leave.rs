//! Leaving a repository on the git engine, which keeps no store of its own
//! beside git's.

use super::{GitVcs, RwvRef, VcsError};
use crate::vcs::{
    refuse_interrupted, Backup, CommitId, LeaveBlock, LeaveHeld, LeaveJudged, Leaving, Stays,
    Unclaimed, Vcs as _,
};
use anyhow::Context as _;
use std::path::{Path, PathBuf};

/// A ref of rwv's, and the commits that the one it names stands on.
struct Own {
    held: Unclaimed,
    parents: Vec<String>,
}

fn own_refs(home: &Path) -> Result<Vec<Own>, VcsError> {
    let format = "--format=%(refname) %(objectname) %(parent)";
    let below = format!("{}/", super::rwv_ref::ROOT);
    let said = GitVcs::run(["for-each-ref", format, &below], home)?;
    let own = |line: &str| {
        let mut words = line.split(' ').map(str::to_owned);
        let (spelled, tip) = (words.next()?, words.next()?);
        Some(Own {
            held: Unclaimed {
                spelled,
                tip: CommitId::parse(&tip).ok(),
                earlier: false,
            },
            parents: words.filter(|word| !word.is_empty()).collect(),
        })
    };
    Ok(said.lines().filter_map(own).collect())
}

fn is_of(namespace: RwvRef, own: &Own) -> bool {
    own.held.spelled.starts_with(&namespace.prefix())
}

/// Whether some commit of `commits` is reached by no ref but the log's own.
fn has_a_last_copy(home: &Path, commits: &[String]) -> Result<bool, VcsError> {
    if commits.is_empty() {
        return Ok(false);
    }
    let log = format!("--exclude={}*", RwvRef::Log.prefix());
    let mut args = vec!["rev-list", "--max-count=1"];
    args.extend(commits.iter().map(String::as_str));
    args.extend(["--not", &log, "--all"]);
    Ok(!GitVcs::run(args, home)?.trim().is_empty())
}

impl Leaving for GitVcs {
    fn judge(&self, home: &Path) -> Result<LeaveJudged, VcsError> {
        let mut judged = LeaveJudged::default();
        let inside = home.join(".jj").join("repo").join("store").join("git");
        if !home.join(".git").exists() && inside.join("HEAD").exists() {
            judged
                .blocks
                .push(LeaveBlock::RepositoryInside { at: inside });
            return Ok(judged);
        }
        let opened = self.open(home)?;
        let view = opened.store().view()?;
        if !opened.is_store_home() {
            let lives = view.home().unwrap_or(opened.store().shared_dir());
            judged.blocks.push(LeaveBlock::LinkedElsewhere {
                home: lives.to_path_buf(),
            });
            return Ok(judged);
        }
        for checkout in view.checkouts.iter().filter(|reg| !reg.gone) {
            let at = self.open(&checkout.dir)?;
            let waits = LeaveBlock::waiting(&checkout.dir, at.private_dir()?);
            judged.blocks.extend(waits);
            refuse_interrupted(&checkout.dir, at.view()?)?;
            judged.checkouts.push(checkout.dir.clone());
        }
        Ok(judged)
    }

    fn hold(&self, home: &Path) -> Result<LeaveHeld, VcsError> {
        let mut held = LeaveHeld::default();
        if home.join(".jj").exists() {
            held.stays.push(Stays {
                what: format!("{} and refs/jj", home.join(".jj").display()),
                why: "jj's own; this rwv is built without jj and cannot read what only jj lists"
                    .to_owned(),
            });
        }
        let others = own_refs(home)?.into_iter().filter(|own| {
            let stays_or_goes = [RwvRef::Log, RwvRef::Backup];
            !stays_or_goes.into_iter().any(|one| is_of(one, own))
        });
        let others: Vec<_> = others.map(|own| own.held.spelled).collect();
        held.stays.extend(Stays::kept_for_operations(&others));
        Ok(held)
    }

    fn release(&self, home: &Path, _held: &LeaveHeld) -> Result<(), VcsError> {
        let store = self.open_store(home)?;
        for Own { held, parents } in own_refs(home)? {
            if !held.spelled.starts_with(&RwvRef::Log.prefix()) {
                continue;
            }
            match &held.tip {
                Some(tip) if !has_a_last_copy(home, &parents)? => {
                    Self::run(["update-ref", "-d", &held.spelled, tip.as_str()], home)?;
                }
                _ => drop(store.drop_unclaimed(&held)?),
            }
        }
        Ok(())
    }

    fn remove(&self, _home: &Path) -> Result<Vec<PathBuf>, VcsError> {
        Ok(Vec::new())
    }

    fn remove_log(&self, primary: &Path) -> anyhow::Result<bool> {
        let log = primary.join(".rwv").join("log");
        match std::fs::remove_dir_all(&log) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", log.display()))
            }
            _ => Ok(true),
        }
    }

    fn restore_points(&self, home: &Path) -> Result<Vec<Backup>, VcsError> {
        Ok(self.open_store(home)?.view()?.kept.backups.clone())
    }

    fn drop_setting(&self, home: &Path, key: &str, value: &str) -> Result<Vec<String>, VcsError> {
        let of_key =
            |args: &[&str]| Self::run_or_absent(args.to_vec(), home, super::Absent::ConfigKey);
        let held = |said: Option<String>| -> Vec<String> {
            said.map(|said| said.split_terminator('\0').map(str::to_owned).collect())
                .unwrap_or_default()
        };
        let read = ["config", "--local", "--null", "--get-all", key];
        if held(of_key(&read)?).iter().any(|one| one == value) {
            Self::run(
                [
                    "config",
                    "--local",
                    "--fixed-value",
                    "--unset-all",
                    key,
                    value,
                ],
                home,
            )?;
        }
        Ok(held(of_key(&read)?))
    }
}
