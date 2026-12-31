//! A checkout that leaves files out, of a clone that lacks their texts.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::LEFT_OUT;

    const INSIDE: &str = "0 stays\n1 stays\n0 goes/deep/it\n1 made/deep/it\n";

    /// Once with all that is left out gone from the disk, and once with a file still
    /// there that is to go.
    fn in_part(test: impl Fn(&Weave)) {
        for stands in [false, true] {
            in_files(|template| {
                let member = template.member().0;
                let rules = ["set", "--no-cone", "/*", "!/stays", "!/goes/", "!/made/"];
                let rules = [&["sparse-checkout"], &rules[..]].concat();
                let mut left_out = INSIDE.to_owned();
                match stands {
                    false => drop(git(&member, &rules)),
                    true => {
                        git(&member, &[&rules[..], &["!/changes"]].concat());
                        std::fs::write(member.join("changes"), "old\n").unwrap();
                        left_out += "1 changes\nnext changes\n";
                    }
                }
                assert!(!member.join("stays").exists() && !member.join("goes").exists());
                std::fs::write(template.dir.join(LEFT_OUT), left_out).unwrap();
                let objects = template.store("a").0.join("objects");
                for (of, lost) in [
                    ("before", "stays"),
                    ("before", "goes/deep/it"),
                    ("after", "made/deep/it"),
                ] {
                    let of = template.commit("a", of);
                    let lost = git(&member, &["rev-parse", &format!("{of}:{lost}")]);
                    std::fs::remove_file(objects.join(&lost[..2]).join(&lost[2..])).unwrap();
                }
                git(&member, &["config", "remote.o.url", "/nowhere"]);
                git(&member, &["config", "remote.o.promisor", "true"]);
                test(template);
            });
        }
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
