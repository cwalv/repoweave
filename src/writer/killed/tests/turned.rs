//! A name that is a file on one side of a checkout's change and a folder on the
//! other.

#[cfg(test)]
mod tests {
    use super::super::*;

    const SIDES: [[(&str, &str); 2]; 2] = [
        [("both", "a file"), ("turns/deep/it", "in a folder")],
        [("both/it", "in a folder"), ("turns", "a file")],
    ];

    #[test]
    fn a_file_and_a_folder_that_change_places_killed_anywhere_end_on_one_side() {
        in_files(|template| {
            let b = template.dir.join("b");
            for (files, name) in SIDES.iter().zip(["straight", TURNED]) {
                git(&b, &["rm", "-r", "-q", "."]);
                for (path, text) in files {
                    let path = b.join(path);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, text).unwrap();
                }
                git(&b, &["add", "."]);
                git(&b, &["commit", "-q", "-m", name]);
                git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            }
            git(&b, &["reset", "-q", "--hard", "refs/x/straight"]);
            let listed = [
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/x",
            ];
            std::fs::write(template.dir.join("b-commits"), git(&b, &listed)).unwrap();
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, TURNED, dies);
                assert!(stopped > 20, "{stopped} effects");
            }
        });
    }
}
