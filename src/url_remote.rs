//! The url remote of a member: found before a verb fetches into the member's
//! clone, or the remote that is added first.

use crate::diagnosis::{Judged, Report, State};
use crate::plan::{Bytes, Commit, Draft};
use crate::registry::{without_secret, CloneUrl};
use crate::vcs::{AbsentRemote, RemoteHandle, RemoteNameTaken, UrlRemote, Vcs, VcsError};
use crate::whose::change::{ConfigAt, StoreAt};
use std::fmt;
use std::path::Path;

/// What a verb finds when it looks for a member's url remote.
pub(crate) enum Found {
    Present(RemoteHandle),
    Missing(AbsentRemote),
    Taken(Judged),
}

/// A member's url remote as a verb that fetches into the member's clone will
/// use it: the remote, and the one still to add before the fetch.
#[derive(Debug, Clone)]
pub(crate) struct Planned {
    pub(crate) remote: RemoteHandle,
    pub(crate) add: Option<AbsentRemote>,
}

impl Found {
    /// The plan this finding leaves, or the line judging the name taken.
    pub(crate) fn plan(self) -> Result<Planned, Box<Judged>> {
        match self {
            Found::Present(remote) => Ok(Planned { remote, add: None }),
            Found::Missing(absent) => Ok(Planned {
                remote: absent.remote().clone(),
                add: Some(absent),
            }),
            Found::Taken(judged) => Err(Box::new(judged)),
        }
    }

    /// The plan this finding leaves, where a taken name refuses at once.
    pub(crate) fn plan_or_refuse(self) -> anyhow::Result<Planned> {
        self.plan().map_err(|judged| {
            let mut report = Report::default();
            report.add(*judged);
            let refused = report.into_result();
            refused.expect_err("a report holding a line refuses")
        })
    }
}

impl AbsentRemote {
    /// Have `draft` add it to `store`, with all branches of it copied by a fetch.
    pub(crate) fn is_added(&self, draft: &mut Draft<Commit>, store: &StoreAt) {
        let name = self.remote().name();
        let copies = format!("+refs/heads/*:refs/remotes/{name}/*");
        for (key, value) in [("url", self.url().as_str()), ("fetch", &copies)] {
            let at = ConfigAt {
                store: store.clone(),
                key: format!("remote.{name}.{key}"),
            };
            draft.sets(at, vec![Bytes(value.as_bytes().to_vec())]);
        }
    }
}

/// The remote of the clone at `dir` that has `url`, judged and not yet added.
pub(crate) fn find(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    verb: &'static str,
    dir: &Path,
    url: &CloneUrl,
) -> Result<Found, VcsError> {
    Ok(match of(vcs, views, dir, url)? {
        UrlRemote::Present(remote) => Found::Present(remote),
        UrlRemote::Absent(absent) => Found::Missing(absent),
        UrlRemote::NameTaken(taken) => Found::Taken(judge_taken(vcs, repo, verb, dir, &taken)),
    })
}

/// The remote of the clone at `dir` that has `url`, as `views` holds it.
pub(crate) fn of(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    url: &CloneUrl,
) -> Result<UrlRemote, VcsError> {
    let seen = views.store(vcs, dir)?;
    Ok(views.store_handle(vcs, dir)?.url_remote(&seen, url))
}

/// `taken`, judged as a name held by another url.
pub(crate) fn judge_taken(
    vcs: &dyn Vcs,
    repo: impl fmt::Display,
    verb: &'static str,
    dir: &Path,
    taken: &RemoteNameTaken,
) -> Judged {
    let wanted = without_secret(taken.wanted.as_str());
    State::NameTaken
        .of(repo)
        .subject(format!("remote {}", taken.remote))
        .listing([format!(
            "{} holds {}, not {wanted}",
            taken.remote,
            without_secret(&taken.holds)
        )])
        .checkout(dir)
        .bind("<url>", &wanted)
        .by_verb(verb)
        .judge(vcs)
}

/// The remote of the clone at `dir` that has `url`, added when it is missing;
/// a name held by another url refuses.
pub(crate) fn ensure(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    verb: &'static str,
    dir: &Path,
    url: &CloneUrl,
) -> anyhow::Result<RemoteHandle> {
    let found = find(vcs, views, repo, verb, dir, url)?.plan_or_refuse()?;
    match found.add {
        None => Ok(found.remote),
        Some(absent) => Ok(views.store_write(vcs, dir, |store, _| store.add_remote(&absent))?),
    }
}

/// The remote of the clone at `dir` that has the member's `url`, when there is
/// one: what a verb that adds nothing finds, and the last step of the order a
/// branch's push target is found in.
pub(crate) fn present(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    url: &crate::manifest::RepoUrl,
) -> Result<Option<RemoteHandle>, VcsError> {
    let Ok(info) = crate::registry::resolve_to_clone_info(url) else {
        return Ok(None);
    };
    Ok(match of(vcs, views, dir, &info.url)? {
        UrlRemote::Present(remote) => Some(remote),
        UrlRemote::Absent(_) | UrlRemote::NameTaken(_) => None,
    })
}
