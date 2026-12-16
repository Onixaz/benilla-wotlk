//! The running client's locale as the script layer reads it, set once at boot (`0xc5de9c`).

use std::cmp::Ordering;
use std::sync::OnceLock;

/// The locales a string slot indexes (`0xad2fe0`).
const NAMES: [&str; 9] = [
    "enUS", "koKR", "frFR", "deDE", "zhCN", "zhTW", "esES", "esMX", "ruRU",
];

struct Running {
    index: usize,
    existing: Vec<&'static str>,
}

static RUNNING: OnceLock<Running> = OnceLock::new();

#[cfg(any(test, feature = "fixtures"))]
std::thread_local! {
    static TEST_LOCALE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Record the running locale's string slot and the installed locales; a later call changes nothing.
pub fn set(index: usize, existing: &[&'static str]) {
    let _ = RUNNING.set(Running {
        index: index.min(NAMES.len() - 1),
        existing: existing.to_vec(),
    });
}

/// The running locale's string slot, 0 (enUS) until [`set`].
pub fn index() -> usize {
    #[cfg(any(test, feature = "fixtures"))]
    if let Some(i) = TEST_LOCALE.with(|c| c.get()) {
        return i;
    }
    RUNNING.get().map_or(0, |r| r.index)
}

/// Run `f` with the current thread reading locale slot `locale`.
#[cfg(any(test, feature = "fixtures"))]
pub fn with_test_locale<R>(locale: usize, f: impl FnOnce() -> R) -> R {
    struct Guard(Option<usize>);
    impl Drop for Guard {
        fn drop(&mut self) {
            TEST_LOCALE.with(|c| c.set(self.0));
        }
    }
    let prev = TEST_LOCALE.with(|c| c.replace(Some(locale.min(NAMES.len() - 1))));
    let _guard = Guard(prev);
    f()
}

/// The classes' and races' names under a locale other than enUS.
type IdNames = Vec<(u32, String)>;

static UNIT_NAMES: OnceLock<(IdNames, IdNames)> = OnceLock::new();

/// Record the classes' and races' names by id; a later call changes nothing.
pub fn set_names(classes: &[(u32, String)], races: &[(u32, String)]) {
    let _ = UNIT_NAMES.set((classes.to_vec(), races.to_vec()));
}

/// The running locale's name of a class, `None` under enUS.
pub(crate) fn class_name(id: u32) -> Option<&'static str> {
    let (classes, _) = UNIT_NAMES.get()?;
    classes
        .iter()
        .find(|(c, _)| *c == id)
        .map(|(_, n)| n.as_str())
}

/// The running locale's name of a race, `None` under enUS.
pub(crate) fn race_name(id: u32) -> Option<&'static str> {
    let (_, races) = UNIT_NAMES.get()?;
    races
        .iter()
        .find(|(c, _)| *c == id)
        .map(|(_, n)| n.as_str())
}

/// `GetLocale()`'s answer (`0x4dbfd0`), enUS for an enGB client.
pub fn script_name() -> &'static str {
    NAMES[index()]
}

/// The installed locales, as `GetExistingLocales()` returns them (`0x511c80`).
pub fn existing() -> &'static [&'static str] {
    RUNNING.get().map_or(&["enUS"], |r| r.existing.as_slice())
}

/// A `.toc` directive's key under the running locale: `Title-esES` is `Title` on an esES client and
/// nothing on another, and a suffix that names no locale stays part of the key (`0x5f85d0`).
pub(crate) fn toc_key(key: &str) -> Option<&str> {
    toc_key_for(key, index())
}

fn toc_key_for(key: &str, running: usize) -> Option<&str> {
    let Some((name, suffix)) = key.rsplit_once('-') else {
        return Some(key);
    };
    match NAMES
        .iter()
        .position(|l| suffix.len() == 4 && l.eq_ignore_ascii_case(suffix))
    {
        Some(i) if i == running => Some(name.trim_end()),
        Some(_) => None,
        None => Some(key),
    }
}

/// Case-insensitive UTF-8 comparison (`0x76ea40`, per-character upper fold `0x76e8d0`).
pub fn cmp_utf8_i(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars();
    let mut ib = b.chars();
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) => {
                let ua = cmp_upper(ca);
                let ub = cmp_upper(cb);
                if ua != ub {
                    return ua.cmp(&ub);
                }
            }
        }
    }
}

/// One character's uppercase fold as `0x76e8d0` computes it.
fn cmp_upper(c: char) -> u32 {
    let mut cp = c as u32;
    if cp > 0xffff {
        cp = 0xfffd;
    }
    match cp {
        0x61..=0x7a | 0xe0..=0xfe => cp - 0x20,
        0x153 => 0x152,
        0x401 | 0x451 => 0x415,
        0x410..=0x415 => cp - 1,
        0x430..=0x435 => cp - 0x21,
        0x436..=0x44f => cp - 0x20,
        _ => cp,
    }
}

/// One UTF-16 code unit's lowercase fold (`0x7e1180`).
fn to_lower_u16(c: u16) -> u16 {
    if c.wrapping_sub(0x41) <= 25 || c.wrapping_sub(0xc0) <= 30 || c.wrapping_sub(0x410) <= 31 {
        c + 0x20
    } else if c == 0x152 {
        0x153
    } else if c == 0x401 {
        0x451
    } else {
        c
    }
}

/// Case and accent fold for the running locale (`0x7e11d0`).
pub fn fold_case_accent(text: &str) -> String {
    fold_case_accent_for(text, index())
}

/// Case and accent fold for locale slot `locale` (`0x7e11d0`).
pub fn fold_case_accent_for(text: &str, locale: usize) -> String {
    if !matches!(locale, 0 | 2 | 3 | 6 | 7 | 8) {
        return text.to_string();
    }
    let mut out: Vec<u16> = Vec::with_capacity(text.len());
    for unit in text.encode_utf16().take(512) {
        let c = to_lower_u16(unit);
        match locale {
            0 => out.push(c),
            2 => match c {
                0xe0 | 0xe2 | 0xe4 => out.push(b'a' as u16),
                0xe6 => {
                    out.push(b'a' as u16);
                    out.push(b'e' as u16);
                }
                0xe7 => out.push(b'c' as u16),
                0xe8..=0xeb => out.push(b'e' as u16),
                0xee | 0xef => out.push(b'i' as u16),
                0xf2..=0xf4 | 0xf6 => out.push(b'o' as u16),
                0x153 => {
                    out.push(b'o' as u16);
                    out.push(b'e' as u16);
                }
                0xf9..=0xfc => out.push(b'u' as u16),
                _ => out.push(c),
            },
            3 => {
                if c == 0xdf {
                    out.push(b's' as u16);
                    out.push(b's' as u16);
                } else {
                    out.push(c);
                }
            }
            6 | 7 => match c {
                0xe1 => out.push(b'a' as u16),
                0xe9 => out.push(b'e' as u16),
                0xed => out.push(b'i' as u16),
                0xf3 => out.push(b'o' as u16),
                0xfa | 0xfc => out.push(b'u' as u16),
                0xf1 => out.push(b'n' as u16),
                _ => out.push(c),
            },
            8 => out.push(if c == 0x451 { 0x435 } else { c }),
            _ => unreachable!(),
        }
    }
    if out.len() > 512 {
        out.truncate(512);
    }
    String::from_utf16_lossy(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locale_suffixed_toc_key_is_kept_only_under_that_locale() {
        assert_eq!(toc_key_for("Title", 6), Some("Title"));
        assert_eq!(toc_key_for("Title-esES", 6), Some("Title"));
        assert_eq!(toc_key_for("Notes-ESES", 6), Some("Notes"));
        assert_eq!(toc_key_for("Title-deDE", 6), None);
        assert_eq!(toc_key_for("Title-esES", 0), None);
        assert_eq!(toc_key_for("X-Website", 6), Some("X-Website"));
        assert_eq!(toc_key_for("Title-frFR", 2), Some("Title"));
    }

    #[test]
    fn cmp_utf8_i_folds_case_over_latin_and_cyrillic() {
        assert_eq!(cmp_utf8_i("Epee", "epee"), Ordering::Equal);
        assert_eq!(cmp_utf8_i("ÉPÉE", "épée"), Ordering::Equal);
        assert_eq!(cmp_utf8_i("Œuf", "œuf"), Ordering::Equal);
        assert_eq!(cmp_utf8_i("Ёж", "ёж"), Ordering::Equal);
        assert_eq!(cmp_utf8_i("АБВ", "абв"), Ordering::Equal);
        assert_ne!(cmp_utf8_i("Épée", "epee"), Ordering::Equal);
    }

    #[test]
    fn fold_case_accent_matches_each_locale() {
        assert_eq!(fold_case_accent_for("Épée", 0), "épée");
        assert_eq!(fold_case_accent_for("Épée", 2), "epee");
        assert_eq!(
            fold_case_accent_for("Cœur d'Æther Ça", 2),
            "coeur d'aether ca"
        );
        assert_eq!(fold_case_accent_for("Große", 3), "grosse");
        assert_eq!(
            fold_case_accent_for("Poción Española", 6),
            "pocion espanola"
        );
        assert_eq!(
            fold_case_accent_for("Poción Española", 7),
            "pocion espanola"
        );
        assert_eq!(fold_case_accent_for("Ёлка", 8), "елка");
        assert_eq!(fold_case_accent_for("AbC", 1), "AbC");
        assert_eq!(fold_case_accent_for("AbC", 4), "AbC");
        assert_eq!(fold_case_accent_for("AbC", 5), "AbC");
    }
}
