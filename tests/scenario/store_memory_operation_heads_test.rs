//! A store's remembered answer holds the names of jj's latest operation heads.

use crate::common;

use common::scenario_invariants::snapshot;
use common::scenario_sandbox::{RemoteKind, Repo, Sandbox, Seed, Store};
use common::store_memory;

#[test]
fn a_new_operation_head_with_no_ref_moved_is_asked_again() {
    let sandbox = Sandbox::new(Seed::default());
    let dir = sandbox.store_dir(Repo::Proj, Store::Remote(RemoteKind::Origin));
    snapshot(&sandbox);
    let heads = dir.join(".jj/repo/op_heads/heads");
    std::fs::create_dir_all(&heads).unwrap();
    std::fs::write(heads.join("0123abcd"), "").unwrap();
    let asked = store_memory::asked();

    snapshot(&sandbox);

    assert!(store_memory::asked() > asked);
}
