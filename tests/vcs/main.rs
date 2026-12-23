#[path = "../common/mod.rs"]
mod common;

mod branch_model_lifecycle_test;
mod branch_model_test;
mod clone_default_remote_name_test;
mod disk_scan_names_test;
mod git_stdout_fidelity_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_log_test;
#[cfg(feature = "jj-engine")]
mod jj_moved_checkout_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_undo_test;
#[cfg(feature = "jj-engine")]
mod jj_unopened_checkout_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_write_race_test;
mod porcelain_columns_test;
mod remote_roles_test;
mod settle_record_test;
mod shared_file_conformance_test;
mod snapshot_reads_test;
mod vcs_errors_claims_test;
mod vcs_io_cause_arrival_test;
mod vcs_test;
mod vcs_tool_floor_test;
mod views_reads_test;
