//! What a VCS made, without asking, of a file one side renamed where the other
//! side did more than change it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The two sides of an integration: the work of the branch it ran on, and what
/// it took in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum IntegratedSide {
    Here,
    Incoming,
}

impl IntegratedSide {
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Here => Self::Incoming,
            Self::Incoming => Self::Here,
        }
    }
}

/// A file that stands in the result where a person may not look for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Renamed {
    /// Each side gave the file at `path` another name; both stand.
    TwoWays {
        path: String,
        here: String,
        incoming: String,
    },
    /// One side deleted the file at `path`, the other renamed it to `to`,
    /// where it stands.
    Deleted {
        path: String,
        to: String,
        deleted: IntegratedSide,
    },
    /// The file at `path` was added below `dir`, which the other side moved to
    /// `moved_to`; it stands at `path`.
    LeftBehind {
        path: String,
        dir: String,
        moved_to: String,
        moved: IntegratedSide,
    },
}

impl Renamed {
    /// The same with the two sides exchanged.
    pub(crate) fn turned(self) -> Self {
        match self {
            Self::TwoWays {
                path,
                here,
                incoming,
            } => Self::TwoWays {
                path,
                here: incoming,
                incoming: here,
            },
            Self::Deleted { path, to, deleted } => Self::Deleted {
                path,
                to,
                deleted: deleted.other(),
            },
            Self::LeftBehind {
                path,
                dir,
                moved_to,
                moved,
            } => Self::LeftBehind {
                path,
                dir,
                moved_to,
                moved: moved.other(),
            },
        }
    }

    /// The paths it says are there.
    #[cfg(feature = "jj-engine")]
    pub(crate) fn stands(&self) -> Vec<&str> {
        match self {
            Self::TwoWays { here, incoming, .. } => vec![here, incoming],
            Self::Deleted { to, .. } => vec![to],
            Self::LeftBehind { path, .. } => vec![path],
        }
    }
}

/// A [`Renamed`] with the line that tells it, `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RenamedOutput {
    /// Each side gave the file at `path` another name; both stand.
    TwoWays {
        path: String,
        here: String,
        incoming: String,
        message: String,
    },
    /// One side deleted the file at `path`, the other renamed it to `to`,
    /// where it stands.
    Deleted {
        path: String,
        to: String,
        deleted: IntegratedSide,
        message: String,
    },
    /// The file at `path` was added below `dir`, which the other side moved to
    /// `moved_to`; it stands at `path`.
    LeftBehind {
        path: String,
        dir: String,
        moved_to: String,
        moved: IntegratedSide,
        message: String,
    },
}

impl RenamedOutput {
    pub fn message(&self) -> &str {
        match self {
            Self::TwoWays { message, .. }
            | Self::Deleted { message, .. }
            | Self::LeftBehind { message, .. } => message,
        }
    }
}

/// Each of `files` told, with where each side's work is: "here", "in main".
pub fn told(files: Vec<Renamed>, at_here: &str, at_incoming: &str) -> Vec<RenamedOutput> {
    let at = |side| match side {
        IntegratedSide::Here => at_here,
        IntegratedSide::Incoming => at_incoming,
    };
    let output = |file| match file {
        Renamed::TwoWays {
            path,
            here,
            incoming,
        } => RenamedOutput::TwoWays {
            message: format!(
                "{path} was renamed to {here} {at_here} and to {incoming} {at_incoming}; both are \
                 there"
            ),
            path,
            here,
            incoming,
        },
        Renamed::Deleted { path, to, deleted } => RenamedOutput::Deleted {
            message: format!(
                "{path} was deleted {} and renamed to {to} {}; {to} is there",
                at(deleted),
                at(deleted.other()),
            ),
            path,
            to,
            deleted,
        },
        Renamed::LeftBehind {
            path,
            dir,
            moved_to,
            moved,
        } => RenamedOutput::LeftBehind {
            message: format!(
                "{path} was added {}, and {dir} was moved to {moved_to} {}; {path} is still in \
                 {dir}",
                at(moved.other()),
                at(moved),
            ),
            path,
            dir,
            moved_to,
            moved,
        },
    };
    files.into_iter().map(output).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_says_what_stands_and_what_each_side_did() {
        let own = str::to_owned;
        let files = vec![
            Renamed::TwoWays {
                path: own("util.rs"),
                here: own("a.rs"),
                incoming: own("b.rs"),
            },
            Renamed::Deleted {
                path: own("old.rs"),
                to: own("new.rs"),
                deleted: IntegratedSide::Incoming,
            },
            Renamed::LeftBehind {
                path: own("d/new.rs"),
                dir: own("d"),
                moved_to: own("e"),
                moved: IntegratedSide::Incoming,
            },
        ];
        let lines = |files: Vec<Renamed>| -> Vec<String> {
            let told = told(files, "here", "in main");
            told.iter().map(|file| file.message().to_owned()).collect()
        };
        assert_eq!(
            lines(files.clone()),
            [
                "util.rs was renamed to a.rs here and to b.rs in main; both are there",
                "old.rs was deleted in main and renamed to new.rs here; new.rs is there",
                "d/new.rs was added here, and d was moved to e in main; d/new.rs is still in d",
            ]
        );
        assert_eq!(
            lines(files.into_iter().map(Renamed::turned).collect()),
            [
                "util.rs was renamed to b.rs here and to a.rs in main; both are there",
                "old.rs was deleted here and renamed to new.rs in main; new.rs is there",
                "d/new.rs was added in main, and d was moved to e here; d/new.rs is still in d",
            ]
        );
    }
}
