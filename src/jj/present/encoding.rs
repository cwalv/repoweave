//! The UTF-16 and UTF-32 families of git's `working-tree-encoding`. gix writes
//! UTF-8 for a UTF-16 one, knows no UTF-32 or `-BOM` name, and reads the
//! big-endian files git writes on macOS as little-endian.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::jj) struct Utf {
    wide: bool,
    big: bool,
    bom: Bom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bom {
    Required,
    Written,
    Forbidden,
}

/// The byte order iconv gives a name that states none: glibc takes the
/// host's, every other iconv git is built with takes big-endian.
const UNSTATED_IS_BIG: bool = cfg!(any(not(target_env = "gnu"), target_endian = "big"));

impl Utf {
    pub(in crate::jj) fn named(name: &str) -> Option<Self> {
        let name = name.to_ascii_uppercase();
        let rest = name.strip_prefix("UTF")?;
        let rest = rest.strip_prefix('-').unwrap_or(rest);
        let (wide, order) = match rest.split_at_checked(2)? {
            ("16", order) => (false, order),
            ("32", order) => (true, order),
            _ => return None,
        };
        let (big, bom) = match order {
            "" => (UNSTATED_IS_BIG, Bom::Required),
            "LE" => (false, Bom::Forbidden),
            "BE" => (true, Bom::Forbidden),
            "LE-BOM" if !wide => (false, Bom::Written),
            "BE-BOM" if !wide => (true, Bom::Written),
            _ => return None,
        };
        Some(Self { wide, big, bom })
    }

    fn unit(self) -> usize {
        match self.wide {
            true => 4,
            false => 2,
        }
    }

    fn units(self, bytes: &[u8], big: bool) -> Vec<u32> {
        bytes
            .chunks(self.unit())
            .map(|unit| {
                let fold = |sum: u32, byte: &u8| sum << 8 | u32::from(*byte);
                match big {
                    true => unit.iter().fold(0, fold),
                    false => unit.iter().rev().fold(0, fold),
                }
            })
            .collect()
    }

    /// `bytes` as UTF-8, or `None` where git refuses them too.
    pub(in crate::jj) fn decode(self, bytes: &[u8]) -> Option<String> {
        const MARK: u32 = 0xFEFF;
        if !bytes.len().is_multiple_of(self.unit()) {
            return None;
        }
        if bytes.is_empty() {
            return Some(String::new());
        }
        let marked = [true, false]
            .into_iter()
            .find(|big| self.units(&bytes[..self.unit()], *big) == [MARK]);
        let units = match (marked, self.bom) {
            (Some(_), Bom::Forbidden) | (None, Bom::Required) => return None,
            (Some(big), _) => self.units(&bytes[self.unit()..], big),
            (None, _) => self.units(bytes, self.big),
        };
        match self.wide {
            true => units.into_iter().map(char::from_u32).collect(),
            false => char::decode_utf16(units.into_iter().map(|unit| unit as u16))
                .collect::<Result<_, _>>()
                .ok(),
        }
    }

    pub(in crate::jj) fn encode(self, text: &str) -> Vec<u8> {
        if text.is_empty() {
            return Vec::new();
        }
        let mark = (self.bom != Bom::Forbidden).then_some('\u{FEFF}');
        let mut out = Vec::new();
        for c in mark.into_iter().chain(text.chars()) {
            match (self.wide, self.big) {
                (true, true) => out.extend(u32::from(c).to_be_bytes()),
                (true, false) => out.extend(u32::from(c).to_le_bytes()),
                (false, big) => {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        out.extend(match big {
                            true => unit.to_be_bytes(),
                            false => unit.to_le_bytes(),
                        });
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_encoding_reads_back_what_it_writes_and_refuses_what_git_refuses() {
        let text = "hé \u{D8}\u{1F600}\n";
        for name in [
            "UTF-16",
            "utf16",
            "UTF-16LE",
            "UTF-16BE",
            "UTF-16LE-BOM",
            "UTF-16BE-BOM",
            "UTF-32",
            "UTF-32LE",
            "UTF-32BE",
        ] {
            let utf = Utf::named(name).unwrap();
            assert_eq!(
                utf.decode(&utf.encode(text)).as_deref(),
                Some(text),
                "{name}"
            );
            assert_eq!(utf.encode(""), b"", "{name}");
        }
        let utf16 = Utf::named("UTF-16").unwrap();
        assert_eq!(utf16.decode(b"\xFE\xFF\0a").as_deref(), Some("a"));
        assert_eq!(utf16.decode(b"\xFF\xFEa\0").as_deref(), Some("a"));
        assert_eq!(utf16.decode(b"\0a"), None);
        assert_eq!(utf16.decode(b"\xFE\xFF\0"), None);
        assert_eq!(utf16.decode(b"\xFE\xFF\xD8\0"), None);
        let le = Utf::named("UTF-16LE").unwrap();
        assert_eq!(le.decode(b"\xFF\xFEa\0"), None);
        for other in ["UTF-8", "latin1", "UTF-16X", "UTF-1", "UTF-é"] {
            assert_eq!(Utf::named(other), None, "{other}");
        }
    }
}
