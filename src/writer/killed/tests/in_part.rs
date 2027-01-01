//! A checkout that leaves files out, of a clone that lacks their texts.

#[cfg(test)]
pub(super) mod tests {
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

    /// What brings the member, for which its texts are fetched first.
    pub(in super::super) fn fetches(weave: &Weave, writer: &Writer<'_>, typed: &Typed) -> Went {
        let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            weave.sample(&[Kind::Checkout], &mut draft);
            Ok(Planned::Plan(draft))
        };
        let went = writer.write_planned(&planner, typed);
        Went {
            before: went.before,
            left: went.left,
            goes_on: went.goes_on,
            this: went.this.map(|planned| match planned {
                Planned::Plan(ended) => ended,
                other => panic!("{other:?}"),
            }),
        }
    }

    #[test]
    fn a_checkout_whose_texts_are_fetched_first_killed_anywhere_ends_on_one_side() {
        in_files(|template| {
            let member = template.member().0;
            let whole = template.dir.with_file_name("whole");
            let to = whole.to_str().unwrap();
            git(&member, &["clone", "-q", "--mirror", ".", to]);
            git(&whole, &["config", "uploadpack.allowFilter", "true"]);
            git(&whole, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
            git(&member, &["config", "remote.o.url", to]);
            git(&member, &["config", "remote.o.promisor", "true"]);
            let after = template.commit("a", "after");
            let lost = git(&member, &["rev-parse", &format!("{after}:changes")]);
            let lost = Path::new(&lost[..2]).join(&lost[2..]);
            let objects = template.store("a").0.join("objects");
            std::fs::remove_file(objects.join(lost)).unwrap();
            let name = name_of(&[Kind::Checkout]);
            assert_eq!(plan_named(template, &name).to_get().len(), 1);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, &name, dies);
                assert!(stopped > 7, "{stopped} effects");
            }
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
