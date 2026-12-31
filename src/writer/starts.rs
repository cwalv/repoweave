//! What the VCS is told to begin once the note of it stands. How that ended doesn't say
//! what came of it, for a stop, a refusal and an end in the middle look alike there, so
//! that is judged by what stands in the checkout.

use super::afterwards::Did;
use super::Run;
use crate::vcs::{Looks, Start};

impl Run<'_, '_> {
    pub(super) fn starts(&self, it: &Start) -> Did {
        let files = self.writer.files;
        let read = || files.midst(&it.at, &Looks::ALL);
        let before = match read() {
            Ok(before) => before,
            Err(e) => return Did::Not(format!("{e:#}")),
        };
        if before.on.as_ref() != Some(&it.branch) || before.at.as_ref() != Some(&it.from) {
            let (branch, from) = (&it.branch, it.from.short());
            return Did::Not(format!("the checkout isn't on {branch} at {from} any more"));
        }
        let ran = self
            .effects
            .make("have git begin", |by| files.start(by, it));
        let said = ran.map_or_else(|e| format!("{e:#}"), |()| "git did nothing".to_owned());
        let after = match read() {
            Ok(after) => after,
            Err(e) => return Did::Unknown(format!("{e:#}")),
        };
        let has_begun = match (&after.stop, &after.at) {
            (Some(stop), _) => it.stops_as(stop),
            (None, Some(at)) if after.unresolved.is_empty() => {
                after.on == before.on && files.has_taken_in(it, at).unwrap_or(false)
            }
            (None, _) => false,
        };
        match has_begun {
            true => Did::Done,
            false if after == before => Did::Not(said),
            false => Did::Unknown(format!("git was ended in the middle of it: {said}")),
        }
    }
}
