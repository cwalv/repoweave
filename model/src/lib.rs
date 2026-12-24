//! A bounded exhaustive model of rwv's bracketed checkout writes: their
//! steps, the kills between and inside them, `recover`, and the walk-away.
//! The binary explores it; the repoweave suite links the step tables to the
//! code.

pub mod adopt;
pub mod birth;
pub mod bracket;
pub mod carry;
pub mod checkouts;
pub mod claim;
pub mod clear;
pub mod content;
pub mod explore;
pub mod hold;
pub mod housekeep;
pub mod integrate;
pub mod linked;
pub mod member_move;
pub mod migrate;
pub mod one_run;
pub mod partial_abort;
pub mod recovers;
pub mod restore;
pub mod seats;
pub mod tables;
pub mod threaded;
pub mod trash;
pub mod update;
pub mod workweave_delete;
