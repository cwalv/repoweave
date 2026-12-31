//! A checkout that leaves a file out, of a clone that lacks its text.

#[cfg(test)]
mod tests {
    use super::super::*;

    fn in_part(test: impl Fn(&Weave)) {
        in_files(|template| {
            let member = template.member().0;
            let rules = ["set", "--no-cone", "/*", "!/stays"];
            git(&member, &[&["sparse-checkout"], &rules[..]].concat());
            assert!(!member.join("stays").exists());
            let lost = git(&member, &["rev-parse", "HEAD:stays"]);
            let objects = template.store("a").0.join("objects");
            std::fs::remove_file(objects.join(&lost[..2]).join(&lost[2..])).unwrap();
            git(&member, &["config", "remote.o.url", "/nowhere"]);
            git(&member, &["config", "remote.o.promisor", "true"]);
            test(template);
        });
    }

    #[test]
    fn a_checkout_in_part_killed_anywhere_ends_on_one_side() {
        in_part(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, &name_of(&[Kind::Checkout]), dies);
                assert!(stopped > 6, "{stopped} effects");
            }
        });
    }

    #[test]
    fn a_checkout_in_part_goes_back_though_it_is_killed_on_the_way() {
        in_part(|template| {
            stopped_everywhere(template, &name_of(&[Kind::Checkout]));
            for dies in [Dies::Rwv, Dies::GitToo] {
                undone_everywhere(template, &name_of(&[Kind::Checkout]), dies);
            }
        });
    }
}
