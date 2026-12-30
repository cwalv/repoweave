//! The power that goes after every effect, which takes each text that isn't on the
//! disk by then along.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::flushes::tests::{ends_on_one_side, Cut};

    #[test]
    fn whatever_was_not_on_the_disk_a_power_cut_leaves_all_on_one_side() {
        in_files(|template| {
            let effects = RefCell::new(Vec::new());
            let dir = crate::tempdir().unwrap();
            let weave = template.copied(&dir.path().join("weave"));
            let sees = Before(|what: &str| effects.borrow_mut().push(what.to_owned()));
            let whole = weave.plan_of_all(Kind::ALL);
            let went = weave.watched(&sees).write(&whole, &weave.typed("write"));
            assert!(went.this.is_ok(), "{went:?}");
            let nth = |what: &str| effects.borrow().iter().position(|it| it == what).unwrap();
            let from_a_lock_to_the_entry = nth("write the entry") - nth("lock git's file");

            let mut left_locked = 0;
            for n in 1.. {
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let plan = weave.plan_of_all(Kind::ALL);
                match ends_on_one_side(&weave, &plan, Cut::AfterEffect(n), &[]) {
                    Some(removed) => left_locked += usize::from(removed > 0),
                    None => {
                        assert_eq!(n, effects.borrow().len() + 1);
                        assert_eq!(left_locked, from_a_lock_to_the_entry);
                        return;
                    }
                }
            }
        });
    }
}
