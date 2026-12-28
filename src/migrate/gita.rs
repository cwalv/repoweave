use super::locate::Checkout;
use crate::manifest::Manifest;
use crate::path_spelling::native_relative;
use crate::vcs::Vcs;
use std::collections::BTreeSet;

const REPOS_CSV: &str = "gita/repos.csv";

/// Take away what the integration left in `checkout`, whose `rwv.toml` no
/// longer names it. A `repos.csv` that is tracked, or not as rwv would write
/// it, stays.
pub(super) fn clear(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    checkout: &Checkout,
) -> anyhow::Result<()> {
    let names = [REPOS_CSV, "gita/groups.csv"].map(str::to_owned);
    crate::activate::unsurface_names(&checkout.workspace, &names)?;
    let repos = checkout.dir.join(native_relative(REPOS_CSV));
    let manifest = Manifest::from_path(&checkout.dir.join(Manifest::FILE_NAME));
    let (Ok(stands), Ok(manifest)) = (std::fs::read_to_string(&repos), manifest) else {
        return Ok(());
    };
    let active = manifest
        .iter_entries()
        .filter(|(_, entry)| entry.role.is_active());
    let rows: BTreeSet<String> = active
        .map(|(member, _)| {
            let at = checkout.workspace.join(native_relative(member.as_str()));
            let name = member.as_str().rsplit('/').next().unwrap_or_default();
            format!("{},{name},,", at.display())
        })
        .collect();
    let is_rwvs = stands.lines().map(str::to_owned).collect::<BTreeSet<_>>() == rows;
    if is_rwvs && !views.tracked(vcs, &checkout.dir)?.holds(REPOS_CSV) {
        std::fs::remove_file(&repos)?;
        let _ = std::fs::remove_dir(checkout.dir.join("gita"));
    }
    Ok(())
}
