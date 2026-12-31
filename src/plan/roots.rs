//! A root that goes with the last of what is in it. That is no change of its own:
//! each that takes something away in it has the folders above go along, the root the
//! last of them, as far as nothing is left in them.

use super::snapshot::place_of;
use super::Change;
use std::path::{Path, PathBuf};

/// Every place in the weave's folders that `change` leaves or comes to.
fn places<C>(change: &Change<C>) -> Vec<PathBuf> {
    match change {
        Change::Ref(it) => vec![it.at.store().0.clone()],
        Change::File(it) => vec![it.sides.at.path()],
        Change::Checkout(it) => vec![it.at.0.clone()],
        Change::Part(it) => vec![it.sides.at.file()],
        Change::Clone(it) => it.places().map(Path::to_path_buf).collect(),
        Change::Linked(it) => vec![it.sides.at.0.clone()],
        Change::Bits(it) => vec![it.sides.at.0.clone()],
        Change::Record(it) => vec![it.at.0.clone()],
    }
}

/// The folders that go along with `change`, where that takes something away.
fn takes_along<C>(change: &mut Change<C>) -> Option<&mut Vec<PathBuf>> {
    match change {
        Change::File(it) if it.sides.to.is_none() => Some(&mut it.makes),
        Change::Clone(it) if it.is_taken_away() => Some(&mut it.makes),
        Change::Linked(it) if it.is_taken_away() => Some(&mut it.makes),
        Change::Record(it) => Some(&mut it.makes),
        _ => None,
    }
}

impl<C> Change<C> {
    /// The root that was to go along with what this took away.
    pub(crate) fn root_that_goes(&self) -> Option<&Path> {
        let (along, came) = match self {
            Self::File(it) if it.sides.to.is_none() => (&it.makes, it.folders),
            Self::Clone(it) if it.is_taken_away() => (&it.makes, it.folders),
            Self::Linked(it) if it.is_taken_away() => (&it.makes, it.folders),
            Self::Record(it) => (&it.makes, None),
            _ => return None,
        };
        // Of a made one that is taken back those that came with it go, and no root.
        let root = along.first().filter(|_| came.is_none());
        root.map(PathBuf::as_path)
    }
}

/// Have the root in the folder `root` go with what `changes` take away in it, or say
/// why it can't.
pub(super) fn goes_along<C>(root: &Path, changes: &mut [Change<C>]) -> Result<(), String> {
    let said = root.display();
    let disk = |at: &Path| match crate::liveness::identity_at(at) {
        Ok(it) => Ok(it.map(|(disk, _)| disk)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e:#}", at.display())),
    };
    let above = root
        .parent()
        .ok_or_else(|| format!("nothing is above {said}"))?;
    let own_disk = disk(root)?;
    if own_disk.is_some() && own_disk != disk(above)? {
        return Err(format!(
            "{said} is on another disk than the folder it's in, and none of it can be put aside there"
        ));
    }
    let mut takes_any = false;
    for change in changes {
        // A link in it is in it, wherever that leads.
        let mut places = places(change).into_iter().map(|at| place_of(&at));
        let Some(at) = places.find(|at| at.strip_prefix(root).is_ok()) else {
            continue;
        };
        let above = at.ancestors().skip(1);
        let mut above: Vec<PathBuf> = above
            .take_while(|at| at.strip_prefix(root).is_ok())
            .map(Path::to_path_buf)
            .collect();
        above.reverse();
        let thing = change.thing();
        match takes_along(change) {
            Some(along) => *along = above,
            None => {
                return Err(format!(
                    "{thing} can't be changed in one go with {said}, which goes with all in it"
                ))
            }
        }
        takes_any = true;
    }
    match takes_any {
        true => Ok(()),
        false => Err(format!("{said} goes only with something in it that does")),
    }
}
