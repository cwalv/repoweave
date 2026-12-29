//! `rwv workweave set-link`, `set-copy` and `set-disposable`: write the
//! `[workweave]` lists, and commit only that change.

use crate::manifest::{Manifest, WorkweaveConfig};
use crate::workspace::WorkspaceContext;

/// Which `[workweave]` list a write names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carried {
    Link,
    Copy,
    Disposable,
}

impl Carried {
    fn key(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Copy => "copy",
            Self::Disposable => "disposable",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Link => "workweave set-link",
            Self::Copy => "workweave set-copy",
            Self::Disposable => "workweave set-disposable",
        }
    }

    fn read(self, manifest: &Manifest) -> Vec<String> {
        manifest
            .workweave
            .as_ref()
            .map(|config| match self {
                Self::Link => config.link.clone(),
                Self::Copy => config.copy.clone(),
                Self::Disposable => config.disposable.clone(),
            })
            .unwrap_or_default()
    }

    fn write(self, manifest: &mut Manifest, paths: &[String]) {
        let mut config = manifest.workweave.take().unwrap_or_default();
        match self {
            Self::Link => config.link = paths.to_vec(),
            Self::Copy => config.copy = paths.to_vec(),
            Self::Disposable => config.disposable = paths.to_vec(),
        }
        manifest.workweave = (config != WorkweaveConfig::default()).then_some(config);
    }
}

fn spelled(paths: &[String]) -> String {
    match paths {
        [] => "none".to_owned(),
        _ => paths.join(", "),
    }
}

/// Execute `rwv workweave set-link|set-copy|set-disposable [<path>...]`: the
/// list becomes exactly `paths`, none clearing it.
///
/// The working `rwv.toml` takes the change beside whatever else it holds, and
/// one commit carries HEAD's file with only this change, so a list a hand edit
/// already wrote is committed by re-running this.
pub fn run(ctx: &WorkspaceContext, carried: Carried, paths: Vec<String>) -> anyhow::Result<()> {
    let (verb, key) = (carried.verb(), carried.key());
    let typed: Vec<&str> = paths.iter().map(String::as_str).collect();
    crate::setter::set(ctx, (verb, &typed), &|declared| {
        let was = carried.read(&declared.file);
        let committed_was = declared.committed.as_ref().map(|head| carried.read(head));
        let committed_was = committed_was.unwrap_or_default();
        let replaced = match was {
            was if was == paths || was == committed_was => String::new(),
            was => format!("; your uncommitted {} is replaced", spelled(&was)),
        };
        let says = if committed_was == paths {
            format!(
                "rwv {verb}: [workweave] {key} is already {}",
                spelled(&paths)
            )
        } else {
            format!(
                "rwv {verb}: [workweave] {key} {} -> {}",
                spelled(&committed_was),
                spelled(&paths)
            )
        };
        let written = paths.clone();
        Ok(crate::setter::Edit {
            says: says + &replaced,
            message: format!(
                "{verb} {}\n\n  - workweave: {key} {} -> {}",
                paths.join(" "),
                spelled(&committed_was),
                spelled(&paths)
            ),
            makes: Box::new(move |manifest| carried.write(manifest, &written)),
            ..Default::default()
        })
    })?;
    Ok(())
}
