#[path = "../common/mod.rs"]
mod common;

mod abort_after_a_cut_cleanup_test;
mod abort_beside_running_verb_test;
mod abort_either_workspace_test;
mod abort_hardening_test;
mod abort_project_resolution_test;
mod advisory_op_check_test;
mod arrived_drift_consent_scope_test;
mod backup_restore_test;
mod backup_verb_test;
mod cherry_pick_starting_state_test;
mod commit_without_identity_test;
mod common_paths_test;
#[cfg(unix)]
mod converted_files_test;
mod crash_matrix_test;
mod default_branch_divergence_test;
mod deletion_rule_test;
mod derived_content_adoption_test;
mod derived_content_policy_test;
mod e2e_op_state_test;
mod e2e_sync_abort_test;
mod e2e_sync_lock_replay_test;
mod e2e_two_workweaves_test;
mod engine_choice_test;
mod fetch_test;
mod files_beside_a_settled_stop_test;
mod generated_file_tracked_by_target_test;
mod hidden_edit_at_an_abort_test;
#[cfg(feature = "jj-engine")]
mod ignored_in_the_way_test;
#[cfg(feature = "jj-engine")]
mod jj_commit_on_no_branch_test;
#[cfg(all(feature = "jj-engine", feature = "test-pause"))]
mod jj_killed_restore_test;
#[cfg(feature = "jj-engine")]
mod jj_renamed_test;
#[cfg(all(feature = "jj-engine", unix))]
mod jj_signing_test;
#[cfg(not(feature = "jj-engine"))]
mod keyless_recovery_test;
mod land_abort_abandon_test;
mod land_continue_moved_test;
mod land_drift_test;
mod land_envelope_derivation_test;
mod land_ff_advance_decline_chain_test;
mod land_json_test;
mod land_memberless_project_test;
#[cfg(not(feature = "jj-engine"))]
mod land_reports_resume_test;
mod land_test;
mod late_added_member_test;
mod lock_by_name_test;
mod lock_commit_whole_file_test;
mod lock_merge_driver_test;
mod lock_test;
mod lock_writers_test;
mod log_test;
mod member_in_an_operation_test;
mod newer_lock_history_test;
mod newer_lock_test;
mod one_sided_conflict_test;
mod phase_reentry_test;
mod pin_test;
mod plain_path_member_url_test;
mod protection_test;
mod pull_test;
mod push_contact_test;
mod push_json_test;
mod push_repair_test;
mod push_test;
mod relock_commit_refusal_test;
mod repin_record_test;
mod resume_project_binding_test;
mod status_of_a_moved_checkout_test;
mod surfaced_source_edit_test;
mod sync_carry_test;
mod sync_dirt_scan_test;
mod sync_json_test;
mod sync_owned_state_test;
mod sync_prune_direction_test;
mod sync_starting_state_test;
mod unmatched_selector_test;
mod unreadable_status_repair_test;
mod unreadable_status_take_in_test;
mod update_remote_branch_model_test;
mod update_remote_commit_order_test;
mod update_remote_json_test;
mod update_remote_test;
mod update_test;
mod verbs_during_an_operation_test;
