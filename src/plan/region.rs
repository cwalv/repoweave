//! A region of rwv's in a file a person edits: whole lines, in one stretch or
//! in several, found by what they say wherever they have come to stand.

use super::part::text_at;
use super::Bytes;
use crate::whose::change::RegionAt;
use std::path::Path;

/// Each side has as many stretches as the other, and the first of one takes
/// the place of the first of the other. One that says nothing comes to stand
/// at the end of the file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EitherOf {
    pub(crate) at: RegionAt,
    sides: [Vec<Bytes>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    One,
    Other,
}

impl EitherOf {
    /// The same whichever of the two the region goes from.
    pub(crate) fn new(at: RegionAt, one: Vec<Bytes>, other: Vec<Bytes>) -> Self {
        let mut sides = [one, other];
        sides.sort();
        Self { at, sides }
    }

    /// The side that stands in `file`, `None` where neither does: somebody
    /// changed it.
    pub(super) fn which_in(&self, file: &Path) -> Result<Option<Vec<Bytes>>, String> {
        let text = text_at(file)?.unwrap_or_default();
        let [one, other] = &self.sides;
        if one.len() != other.len() || one.is_empty() {
            return Err("its two sides have no stretches to go with each other".to_owned());
        }
        let mut stands = None;
        for n in 0..one.len() {
            let this = self.stretch_in(&text, n)?;
            if this.is_none() || (n > 0 && this != stands) {
                return Ok(None);
            }
            stands = this;
        }
        Ok(stands.map(|side| match side {
            Side::One => one.clone(),
            Side::Other => other.clone(),
        }))
    }

    /// Where the shorter is part of the longer, it stands in a changed longer
    /// one too. A line of the longer's own tells them apart.
    fn stretch_in(&self, text: &[u8], n: usize) -> Result<Option<Side>, String> {
        let [one, other] = self.sides.each_ref().map(|side| side[n].0.as_slice());
        let (long, short) = match one.len() >= other.len() {
            true => ((one, Side::One), (other, Side::Other)),
            false => ((other, Side::Other), (one, Side::One)),
        };
        if place_in(text, long.0)?.is_some() {
            return Ok(Some(long.1));
        }
        let holds_it = short.0.is_empty() || !places_in(long.0, short.0).is_empty();
        if holds_it && self.has_a_line_of(text, n, long.0, short.0) {
            return Ok(None);
        }
        let stands = short.0.is_empty() || place_in(text, short.0)?.is_some();
        Ok(stands.then_some(short.1))
    }

    fn has_a_line_of(&self, text: &[u8], n: usize, long: &[u8], short: &[u8]) -> bool {
        let sides = self.sides.iter();
        let elsewhere: Vec<_> = sides
            .flat_map(|side| side.iter().enumerate())
            .filter(|(m, _)| *m != n)
            .flat_map(|(_, stretch)| lines(&stretch.0))
            .chain(lines(short))
            .collect();
        let mut own = lines(long).filter(|line| !elsewhere.contains(line));
        own.next()
            .is_some_and(|own| lines(text).any(|line| line == own))
    }
}

/// `text` with each stretch of `goes` as `comes` has it.
pub(crate) fn with_region(text: &[u8], goes: &[Bytes], comes: &[Bytes]) -> Result<Vec<u8>, String> {
    let mut text = text.to_vec();
    for (goes, comes) in goes.iter().zip(comes) {
        let at = match goes.0.is_empty() {
            true => {
                if !text.is_empty() && !text.ends_with(b"\n") {
                    text.push(b'\n');
                }
                text.len()
            }
            false => place_in(&text, &goes.0)?.ok_or("it isn't there any more")?,
        };
        text.splice(at..at + goes.0.len(), comes.0.iter().copied());
    }
    Ok(text)
}

fn lines(of: &[u8]) -> impl Iterator<Item = &[u8]> {
    let lines = of.split(|byte| *byte == b'\n').map(<[u8]>::trim_ascii);
    lines.filter(|line| !line.is_empty())
}

fn place_in(text: &[u8], stretch: &[u8]) -> Result<Option<usize>, String> {
    match places_in(text, stretch).as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        _ => Err("it stands there more than once".to_owned()),
    }
}

/// Where `stretch` stands as whole lines.
fn places_in(text: &[u8], stretch: &[u8]) -> Vec<usize> {
    if stretch.is_empty() {
        return Vec::new();
    }
    let starts = |at: usize| at == 0 || text[at - 1] == b'\n';
    let ends = |at: usize| stretch.ends_with(b"\n") || matches!(text.get(at), None | Some(b'\n'));
    let all = text.windows(stretch.len()).enumerate();
    let here = all.filter(|(at, here)| *here == stretch && starts(*at) && ends(at + stretch.len()));
    here.map(|(at, _)| at).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whose::change::{CheckoutAt, PathAt, Region};

    fn region(sides: [&[&str]; 2]) -> EitherOf {
        let at = RegionAt {
            file: PathAt {
                checkout: CheckoutAt("/weave".into()),
                path: "f".to_owned(),
            },
            region: Region::Managed("cargo".to_owned()),
        };
        let [one, other] = sides.map(of);
        EitherOf::new(at, one, other)
    }

    fn of(side: &[&str]) -> Vec<Bytes> {
        side.iter()
            .map(|text| Bytes(text.as_bytes().to_vec()))
            .collect()
    }

    fn which(region: &EitherOf, text: &str) -> Result<Option<Vec<Bytes>>, String> {
        let dir = crate::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, text).unwrap();
        region.which_in(&file)
    }

    #[test]
    fn a_region_is_at_a_side_only_with_all_of_it_and_wherever_it_stands() {
        let sides: [&[&str]; 2] = [
            &["# rwv\nm = [\n  1\n]\n", "# rwv\np = 1\n# rest\n"],
            &["# rwv\nm = [\n  1\n  2\n]\n", "# rest\n"],
        ];
        let it = region(sides);
        for (n, text) in [
            (
                0,
                "[a]\n# rwv\nm = [\n  1\n]\nx = [\n]\n# rwv\np = 1\n# rest\n",
            ),
            (0, "# rwv\np = 1\n# rest\n\n# rwv\nm = [\n  1\n]\n"),
            (1, "[a]\n# rwv\nm = [\n  1\n  2\n]\nmine = 1\n# rest\n"),
        ] {
            assert_eq!(which(&it, text), Ok(Some(of(sides[n]))), "{text}");
            let came = with_region(text.as_bytes(), &of(sides[n]), &of(sides[1 - n])).unwrap();
            let came = String::from_utf8(came).unwrap();
            assert_eq!(which(&it, &came), Ok(Some(of(sides[1 - n]))), "{came}");
            let back = with_region(came.as_bytes(), &of(sides[1 - n]), &of(sides[n])).unwrap();
            assert_eq!(String::from_utf8(back).unwrap(), text);
        }
        for changed in [
            "# rwv\nm = [\n  1\n  mine\n]\n# rwv\np = 1\n# rest\n",
            "# rwv\nm = [\n  1\n]\n# rwv\np = 2\n# rest\n",
            "# rwv\nm = [\n  1\n]\n# rest\n",
            "",
        ] {
            assert_eq!(which(&it, changed), Ok(None), "{changed}");
        }
    }

    #[test]
    fn a_changed_region_that_was_to_go_is_not_taken_for_one_that_went() {
        for stays in ["", "# a person's\n"] {
            let long = format!("{stays}# rwv\np = 1\nq = 1\n");
            let sides: [&[&str]; 2] = [&[&long], &[stays]];
            let it = region(sides);
            assert_eq!(which(&it, &format!("x\n{long}")), Ok(Some(of(sides[0]))));
            assert_eq!(which(&it, &format!("x\n{stays}")), Ok(Some(of(sides[1]))));
            let changed = format!("x\n{stays}# rwv\np = 1\nq = 2\n");
            assert_eq!(which(&it, &changed), Ok(None));
        }
    }

    #[test]
    fn a_region_that_stands_twice_is_told_and_part_of_a_line_is_none() {
        let it = region([&["m = 1\n"], &["m = 2\n"]]);
        assert!(which(&it, "m = 1\nm = 1\n")
            .unwrap_err()
            .contains("more than once"));
        assert_eq!(which(&it, "am = 1\n"), Ok(None));
        let it = region([&["m = 1"], &["m = 2"]]);
        assert_eq!(which(&it, "m = 11\n"), Ok(None));
        assert_eq!(which(&it, "x\nm = 1"), Ok(Some(of(&["m = 1"]))));
    }
}
