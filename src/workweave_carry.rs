//! `rwv workweave set-link` and `set-copy`: write the `[workweave]` lists of
//! paths a new workweave takes from the workspace it is made from, and commit
//! only that change.

use crate::manifest::Manifest;
use crate::member_branch::Loaded;
use crate::workspace::WorkspaceContext;

/// Which `[workweave]` list a write names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carried {
    Link,
    Copy,
}

impl Carried {
    fn key(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Copy => "copy",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Link => "workweave set-link",
            Self::Copy => "workweave set-copy",
        }
    }

    fn read(self, manifest: &Manifest) -> Vec<String> {
        manifest
            .workweave
            .as_ref()
            .map(|config| match self {
                Self::Link => config.link.clone(),
                Self::Copy => config.copy.clone(),
            })
            .unwrap_or_default()
    }

    fn write(self, manifest: &mut Manifest, paths: &[String]) {
        let mut config = manifest.workweave.take().unwrap_or_default();
        match self {
            Self::Link => config.link = paths.to_vec(),
            Self::Copy => config.copy = paths.to_vec(),
        }
        manifest.workweave = (!config.link.is_empty() || !config.copy.is_empty()).then_some(config);
    }
}

fn spelled(paths: &[String]) -> String {
    match paths {
        [] => "none".to_owned(),
        _ => paths.join(", "),
    }
}

/// Execute `rwv workweave set-link|set-copy [<path>...]`: the list becomes
/// exactly `paths`, none clearing it.
///
/// The working `rwv.toml` takes the change beside whatever else it holds, and
/// one commit carries HEAD's file with only this change, so a list a hand edit
/// already wrote is committed by re-running this.
pub fn run(ctx: &WorkspaceContext, carried: Carried, paths: Vec<String>) -> anyhow::Result<()> {
    let verb = carried.verb();
    let views = &crate::views::Views::new();
    let loaded = Loaded::open(views, ctx, verb)?;
    let authored =
        crate::manifest_commit::authored_across(views, ctx, &loaded.project, &[&loaded.manifest]);
    crate::manifest_commit::judge(views, &loaded.project_dir)?;

    let was = carried.read(&loaded.manifest);
    let mut manifest = loaded.manifest.clone();
    carried.write(&mut manifest, &paths);
    crate::add_remove::settle_manifest(
        ctx,
        &loaded.project,
        (was != paths).then_some(&manifest),
        &[],
        crate::activate::ActivateOptions {
            hooks_never_run: true,
            ..Default::default()
        },
    )?;
    let committed_was = crate::manifest_commit::committed_manifest(
        crate::vcs::project_vcs().as_ref(),
        views,
        &loaded.project_dir,
    )?
    .map(|head| carried.read(&head))
    .unwrap_or_default();
    let edit = {
        let paths = paths.clone();
        move |manifest: &mut Manifest| carried.write(manifest, &paths)
    };
    let key = carried.key();
    let committed = crate::manifest_commit::commit(
        views,
        &crate::manifest_commit::MemberCommit {
            project: &loaded.project,
            project_dir: &loaded.project_dir,
            edit_manifest: &edit,
            edit_lock: None,
            authored: &authored,
            message: &format!(
                "{verb} {}\n\n  - workweave: {key} {} -> {}",
                paths.join(" "),
                spelled(&committed_was),
                spelled(&paths)
            ),
            naming: crate::repin::Naming::Unnamed,
        },
    )?;
    if was == paths && !committed {
        eprintln!(
            "rwv {verb}: [workweave] {key} is already {}; nothing to change",
            spelled(&paths)
        );
    } else {
        eprintln!(
            "rwv {verb}: [workweave] {key} {} -> {}",
            spelled(&committed_was),
            spelled(&paths)
        );
    }
    Ok(())
}
