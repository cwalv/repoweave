//! The git presentation layer: everything that exists only so a member
//! reads, to somebody using git in it, as a repository jj never touched.

pub(super) mod config;
pub(super) mod converting;
pub(super) mod dotjj;
pub(super) mod encoding;
pub(super) mod filters;
pub(super) mod head;
pub(super) mod hooks;
pub(super) mod index;
pub(super) mod merges;
#[cfg_attr(not(test), expect(dead_code, reason = "no verb asks yet"))]
pub(super) mod second_opinion;
pub(super) mod sparse;
pub(super) mod status;
pub(super) mod stops;
pub(super) mod unsupported;
