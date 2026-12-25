//! jj's stores in a checkout whose own path is long. jj names files there by
//! 128 characters and moves them into place by a call Windows holds to 260 for
//! the whole path, unless the path is spelled verbatim. Those stores alone are
//! given that spelling: what jj writes down of a place, it derives from the
//! paths it is given for the workspace and the repo, which stay plain.

use super::OrFailed;
use crate::path_spelling::{resolve, verbatim_path};
use crate::vcs::VcsError;
use jj_lib::backend::BackendLoadError;
use jj_lib::default_backend_factories::{
    default_backend_factories, default_store_initializers, default_working_copy_factory,
    git_backend_initializer, git_backend_settings,
};
use jj_lib::default_index::DefaultIndexStore;
use jj_lib::file_util::relative_path;
use jj_lib::git_backend::{canonicalize_git_repo_path, GitBackend};
use jj_lib::ref_name::WorkspaceName;
use jj_lib::settings::UserSettings;
use jj_lib::signing_factory::signer_from_settings;
use jj_lib::simple_op_store::SimpleOpStore;
use jj_lib::store_factories::{StoreFactories, StoreInitializers};
use jj_lib::workspace::Workspace;
use pollster::FutureExt as _;
use std::path::Path;

/// Make jj's store in the checkout `home`, over the git store `common_dir`, as
/// jj itself would make it there.
pub(super) fn make_store(
    settings: &UserSettings,
    home: &Path,
    common_dir: &Path,
) -> Result<(), VcsError> {
    let make = format!("make the store in {} jj's too", home.display());
    let top = resolve(home).or_failed(&make)?;
    let git = canonicalize_git_repo_path(common_dir).or_failed(&make)?;
    let backend = git_backend_initializer(|settings, store| {
        let git = match git.strip_prefix(&top) {
            Ok(_) => relative_path(store, &git),
            Err(_) => common_dir.to_owned(),
        };
        GitBackend::init_external(settings, &verbatim_path(store), &git)
    });
    let stores = StoreInitializers {
        backend: &backend,
        op_store: &|_, at, root| Ok(Box::new(SimpleOpStore::init(&verbatim_path(at), root)?)),
        index_store: &|_, at| Ok(Box::new(DefaultIndexStore::init(&verbatim_path(at))?)),
        ..default_store_initializers()
    };
    Workspace::init_with_factories(
        settings,
        home,
        WorkspaceName::DEFAULT,
        &stores,
        signer_from_settings(settings).or_failed(&make)?,
        default_working_copy_factory().as_ref(),
    )
    .block_on()
    .or_failed(&make)?;
    Ok(())
}

pub(super) fn stores() -> StoreFactories {
    let mut stores = default_backend_factories();
    stores.add_backend(
        GitBackend::NAME,
        Box::new(|settings, at| {
            let settings = git_backend_settings(settings).map_err(BackendLoadError::new)?;
            Ok(Box::new(GitBackend::load(&settings, &verbatim_path(at))?))
        }),
    );
    stores.add_op_store(
        SimpleOpStore::NAME,
        Box::new(|_, at, root| Ok(Box::new(SimpleOpStore::load(&verbatim_path(at), root)))),
    );
    stores.add_index_store(
        DefaultIndexStore::NAME,
        Box::new(|_, at| Ok(Box::new(DefaultIndexStore::load(&verbatim_path(at))))),
    );
    stores
}
