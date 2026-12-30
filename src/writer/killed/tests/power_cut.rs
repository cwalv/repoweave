//! The power that goes after every effect, which takes each text that isn't on the
//! disk by then along.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::flushes::tests::{ends_on_one_side, Cut};

    #[test]
    fn whatever_was_not_on_the_disk_a_power_cut_leaves_all_on_one_side() {
        in_files(|template| {
            for n in 1.. {
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let plan = weave.plan_of_all(Kind::ALL);
                if !ends_on_one_side(&weave, &plan, Cut::AfterEffect(n), &[]) {
                    assert!(n > 50, "{n}");
                    return;
                }
            }
        });
    }
}
