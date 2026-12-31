//! A checkout whose files have CRLF on the disk and LF in the store.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::CRLF;

    fn by_a_setting(store: &Path) {
        crate::git::LineEndings::Converted.pin(store);
    }

    fn by_an_attribute(store: &Path) {
        std::fs::create_dir_all(store.join("info")).unwrap();
        std::fs::write(store.join("info/attributes"), "* text eol=crlf\n").unwrap();
    }

    fn with_crlf(test: impl Fn(&Weave)) {
        for converts in [by_a_setting, by_an_attribute] {
            in_files(|template| {
                converts(&template.store("a").0);
                std::fs::write(template.dir.join(CRLF), "").unwrap();
                let member = template.member().0;
                git(&member, &["rm", "-r", "-q", "--cached", "."]);
                git(&member, &["reset", "-q", "--hard"]);
                let text = std::fs::read_to_string(member.join("changes")).unwrap();
                assert_eq!(text, "old\r\n");
                test(template);
            });
        }
    }

    #[test]
    fn a_checkout_with_crlf_killed_anywhere_ends_on_one_side() {
        with_crlf(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, &name_of(&[Kind::Checkout]), dies);
                assert!(stopped > 6, "{stopped} effects");
            }
        });
    }

    #[test]
    fn a_checkout_with_crlf_goes_back_though_it_is_killed_on_the_way() {
        with_crlf(|template| {
            stopped_everywhere(template, &name_of(&[Kind::Checkout]));
            for dies in [Dies::Rwv, Dies::GitToo] {
                undone_everywhere(template, &name_of(&[Kind::Checkout]), dies);
            }
        });
    }
}
