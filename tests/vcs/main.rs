#[path = "../common/mod.rs"]
mod common;

mod branch_model_lifecycle_test;
mod branch_model_test;
mod clone_default_remote_name_test;
mod delete_ends_landing_test;
mod disk_scan_names_test;
mod fetch_moved_tag_test;
mod fetch_unconfirmed_cause_test;
mod git_stdout_fidelity_test;
#[cfg(feature = "jj-engine")]
mod jj_changed_checkout_test;
#[cfg(feature = "jj-engine")]
mod jj_commit_in_conflict_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_commit_past_its_branch_test;
#[cfg(all(feature = "jj-engine", unix))]
mod jj_encoded_file_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_every_verb_test;
#[cfg(feature = "jj-engine")]
mod jj_landed_content_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_landings_at_once_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_log_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_log_unreadable_test;
#[cfg(feature = "jj-engine")]
mod jj_moved_checkout_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_no_file_locks_test;
#[cfg(feature = "jj-engine")]
mod jj_other_versions_test;
#[cfg(feature = "jj-engine")]
mod jj_person_at_home_test;
#[cfg(all(feature = "jj-engine", unix))]
mod jj_restored_repository_test;
#[cfg(feature = "jj-engine")]
mod jj_stop_ended_by_git_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_beside_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_elsewhere_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_killed_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_protections_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_stops_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_upstream_test;
#[cfg(feature = "jj-engine")]
mod jj_unopened_checkout_test;
#[cfg(all(feature = "jj-engine", unix))]
mod jj_unstorable_edit_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_write_race_test;
mod porcelain_columns_test;
mod remote_roles_test;
mod settle_record_test;
mod shared_file_conformance_test;
mod snapshot_reads_test;
#[cfg(not(feature = "jj-engine"))]
mod undo_on_git_test;
mod vcs_errors_claims_test;
mod vcs_io_cause_arrival_test;
mod vcs_test;
mod vcs_tool_floor_test;
mod views_reads_test;
