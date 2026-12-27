//! The chat language scramble (`0x505930`): the server sends foreign speech in plaintext beside a
//! language id, and the client garbles it.
//!
//! The line loses its markup ([`plain_text`], `0x5059bf`), then alternates separator runs and
//! words. Each word is hashed once with the case-folded string hash (`0x505baa`); it is understood
//! when `hash % 300 < skill` (`0x505bc5`), and otherwise the same hash picks a substitute of its
//! byte length from `LanguageWords.dbc` (`0x505cf8`), which takes the source's case letter by
//! letter (`0x4fb410`). The result is a pure function of the word's bytes. The three call sites
//! differ only in [`Garble`]'s flags and cap: chat, the gossip greeting, item text.

use crate::LanguageWords;

/// The string hash's 16-entry mix table, not the 0x500-entry crypt table: a byte mixes as
/// `T[hi] - T[lo]`.
const HASH_TABLE: [u32; 16] = [
    0x486e26ee, 0xdcaa16b3, 0xe1918eef, 0x202dafdb, 0x341c7dc7, 0x1c365303, 0x40ef2d37, 0x65fd5e49,
    0xd6057177, 0x904ece93, 0x1c38024f, 0x98fd323b, 0xe3061ae7, 0xa39b0fa1, 0x9797f25f, 0xe4444563,
];

/// Full fluency: at or above it the line is copied untokenized.
pub const FLUENT_SKILL: u32 = 300;

/// The per-word test's modulus, so a line keeps about `skill / 300` of its words.
const UNDERSTAND_MODULUS: u32 = 300;

/// The bytes of a word copied into the reference's scratch buffer and hashed (`0x505b81`).
const MAX_HASHED_BYTES: usize = 0x400;

/// The line's buffer once its markup is off, its NUL included (`0x5059b2`).
const LINE_BUFFER: usize = 3000;

/// The lookup length's clamp (`0x505c90`), apart from [`MAX_HASHED_BYTES`]: a 45-byte word hashes
/// all 45 bytes and is looked up at length 18.
const MAX_LENGTH_KEY: usize = 0x12;

/// The flags and destination cap takes, one set per call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Garble {
    /// `keepAngle`: pass a `<…>` span through verbatim, brackets included.
    pub keep_angle: bool,
    /// `keepPunct`: copy separators instead of collapsing each run to one space; off for chat, so
    /// `"hello, world."` comes back with a trailing space.
    pub keep_punct: bool,
    /// `dstSize`, the whole destination buffer: output stops at `dst_size - 1` bytes.
    pub dst_size: usize,
}

impl Garble {
    /// Chat (`0x50a47d`-`0x50a48e`).
    pub const CHAT: Self = Self {
        keep_angle: false,
        keep_punct: false,
        dst_size: 3000,
    };

    /// The NPC gossip greeting (then `GOSSIP_SHOW`, `0x58aed3`-`0x58aeea`).
    pub const GOSSIP: Self = Self {
        keep_angle: false,
        keep_punct: true,
        dst_size: 0x800,
    };

    /// Readable item text, letters and books (then `ITEM_TEXT_READY`, `0x58a0cf`-`0x58a0e6`).
    pub const ITEM_TEXT: Self = Self {
        keep_angle: true,
        keep_punct: true,
        dst_size: 0x1f40,
    };
}

/// The zero-seed string hash (`0x76f340` with zero seeds): ASCII-only case fold (`a`-`z` up, `/`
/// to `\`) and a NUL-terminated walk, returning 1 for a zero result.
pub fn sstr_hash(bytes: &[u8]) -> u32 {
    sstr_hash_folded(bytes)
}

/// [`sstr_hash`] over one word's bytes.
fn sstr_hash_folded(bytes: &[u8]) -> u32 {
    let mut s1: u32 = 0x7FED_7FED;
    let mut s2: u32 = 0xEEEE_EEEE;
    for &raw in bytes {
        if raw == 0 {
            break;
        }
        let mut c = raw;
        if c.is_ascii_lowercase() {
            c -= 0x20;
        }
        if c == b'/' {
            c = b'\\';
        }
        let t = s1.wrapping_add(s2);
        s1 = t ^ HASH_TABLE[usize::from(c >> 4)].wrapping_sub(HASH_TABLE[usize::from(c & 0xF)]);
        s2 = s2
            .wrapping_mul(0x21)
            .wrapping_add(u32::from(c))
            .wrapping_add(3)
            .wrapping_add(s1);
    }
    if s1 != 0 {
        s1
    } else {
        1
    }
}

/// The reference's malformed-byte sentinel; above 0xff, so a malformed run stays inside its word.
const MALFORMED: u32 = 0x8000_0000;

/// The reference's UTF-8 decoder (`0x47bd40`), which accepts 1 to 6 byte forms; returns the
/// codepoint and the bytes consumed, one when malformed.
fn decode(bytes: &[u8]) -> (u32, usize) {
    let b0 = bytes[0];
    let (mut cp, n) = match b0 {
        0x00..=0x7f => return (u32::from(b0), 1),
        0xc0..=0xdf => (u32::from(b0 & 0x1f), 2),
        0xe0..=0xef => (u32::from(b0 & 0x0f), 3),
        0xf0..=0xf7 => (u32::from(b0 & 0x07), 4),
        0xf8..=0xfb => (u32::from(b0 & 0x03), 5),
        0xfc..=0xfd => (u32::from(b0 & 0x01), 6),
        _ => return (MALFORMED, 1),
    };
    if bytes.len() < n {
        return (MALFORMED, 1);
    }
    for &cont in &bytes[1..n] {
        if cont & 0xc0 != 0x80 {
            return (MALFORMED, 1);
        }
        cp = (cp << 6) | u32::from(cont & 0x3f);
    }
    (cp, n)
}

/// A Latin-1 letter as the reference classifies one (`0x7e0f30`), which leaves out thorn in both
/// cases (`0xde`, `0xfe`).
fn is_latin1_letter(cp: u32) -> bool {
    matches!(cp, 0x41..=0x5a | 0x61..=0x7a)
        || matches!(cp, 0xc0..=0xdd if cp != 0xd7)
        || cp == 0xdf
        || matches!(cp, 0xe0..=0xff if cp != 0xf7 && cp != 0xfe)
}

/// The word-character predicate (`0x505b24`-`0x505b49`): digits (`0x7e0f10`), the apostrophe and
/// every codepoint above Latin-1 are word characters.
fn is_word_char(cp: u32) -> bool {
    is_latin1_letter(cp) || (0x30..=0x39).contains(&cp) || cp == 0x27 || cp > 0xff
}

/// A line without its markup (`0x7e1680`): `|c` and its eight digits, `|r`, a link's `|H…|h` and
/// closing `|h`, and a `|T…|t` texture drop, and between a link's openers and closer so do its
/// brackets; any other `|` stays with the byte after it. At most `size - 1` bytes, cut on a
/// codepoint.
pub fn plain_text(text: &str, size: usize) -> String {
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len().min(size));
    let mut in_link = false;
    let mut i = 0;
    // Past a `|H` or `|T` run's closing `|` and `close`, or the text's end.
    let past = |from: usize, close: u8| {
        b[from..]
            .windows(2)
            .position(|w| w == [b'|', close])
            .map_or(b.len(), |at| from + at + 2)
    };
    while i < b.len() {
        if b[i] != b'|' {
            if !(in_link && matches!(b[i], b'[' | b']')) {
                out.push(b[i]);
            }
            i += 1;
            continue;
        }
        i += 1;
        match b.get(i) {
            Some(b'c' | b'C') => i += 9,
            Some(b'r') => i += 1,
            Some(b'H') => {
                i = past(i, b'h');
                in_link = true;
            }
            Some(b'h') => {
                i += 1;
                in_link = false;
            }
            Some(b'T') => i = past(i, b't'),
            other => {
                out.push(b'|');
                out.extend(other);
                i += 1;
            }
        }
    }
    // Only a colour run over a multi-byte character can leave a split codepoint.
    let plain = String::from_utf8_lossy(&out);
    truncate_utf8(&plain, size.saturating_sub(1)).to_string()
}

/// `src` as `language` sounds to a listener with `skill` in it; unchanged for language 0
/// (Universal, `0x505951`) or full skill (`0x505998`). The addon, chat-type and GM gates are the
/// caller's. `locale` is the running locale's string slot (`0xc5de9c`).
pub fn garble(
    words: &LanguageWords,
    language: u32,
    skill: u32,
    src: &str,
    mode: Garble,
    locale: usize,
) -> String {
    let cap = mode.dst_size.saturating_sub(1);
    if language == 0 || skill >= FLUENT_SKILL {
        // A plain string copy: untokenized, so separator runs stay as they are.
        return truncate_utf8(src, cap).to_string();
    }
    let Some(pool) = words.pool(language) else {
        // Deviation: a language with no words keeps the line, where the reference drops every
        // word, because a missing pool is a broken install and blank chat would hide it.
        return truncate_utf8(src, cap).to_string();
    };

    let plain = plain_text(src, LINE_BUFFER);
    let bytes = plain.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    // zhCN and zhTW write no spaces, so their words are cut at 2, 3, 4 and 5 characters in turn,
    // each cut with a space ahead of the word (`0x5059c4`-`0x5059dd`, `0x505c60`-`0x505c84`).
    let mut cut = if matches!(locale, 4 | 5) { 2 } else { 0 };
    let mut i = 0;
    while i < bytes.len() {
        // --- separator run ---------------------------------------------------------------
        // Chat collapses each separator run, leading and trailing included, to one space.
        let mut emitted_space = false;
        while i < bytes.len() {
            let (cp, n) = decode(&bytes[i..]);
            if is_word_char(cp) {
                break;
            }
            if mode.keep_angle && cp == 0x3c {
                // Copy the `<…>` span verbatim, opener and closer included, or to end of string.
                let start = i;
                i += n;
                while i < bytes.len() {
                    let (c2, n2) = decode(&bytes[i..]);
                    i += n2;
                    if c2 == 0x3e {
                        break;
                    }
                }
                push(&mut out, &bytes[start..i], cap);
                continue;
            }
            if mode.keep_punct {
                push(&mut out, &bytes[i..i + n], cap);
            } else if !emitted_space {
                push(&mut out, b" ", cap);
                emitted_space = true;
            }
            i += n;
        }
        if i >= bytes.len() {
            break;
        }

        // --- word ------------------------------------------------------------------------
        let word_start = i;
        let mut letters = 0;
        while i < bytes.len() {
            let (cp, n) = decode(&bytes[i..]);
            if !is_word_char(cp) {
                break;
            }
            i += n;
            letters += 1;
            if cut > 0 && letters >= cut {
                push(&mut out, b" ", cap);
                cut = if cut < 5 { cut + 1 } else { 2 };
                break;
            }
        }
        let word = &bytes[word_start..i.min(word_start + MAX_HASHED_BYTES)];
        let hash = sstr_hash_folded(word);

        // The per-word gate: which words survive partial skill is fixed by their bytes.
        if hash % UNDERSTAND_MODULUS < skill {
            push(&mut out, word, cap);
            continue;
        }

        // A miss retries one length shorter; a miss at length 1 drops the word, space and all.
        let mut key = word.len().min(MAX_LENGTH_KEY);
        let substitute = loop {
            if let Some(s) = pool.nth_of_len(key, hash) {
                break Some(s);
            }
            if key <= 1 {
                break None;
            }
            key -= 1;
        };
        let Some(substitute) = substitute else {
            continue;
        };
        stamp_case(&mut out, word, substitute.as_bytes(), cap, locale);
    }
    // Only the reference's own cuts, the hash clamp and the cap, can split a codepoint here.
    String::from_utf8_lossy(&out).into_owned()
}

/// [`garble`] on the chat path.
pub fn garble_chat(
    words: &LanguageWords,
    language: u32,
    skill: u32,
    src: &str,
    locale: usize,
) -> String {
    garble(words, language, skill, src, Garble::CHAT, locale)
}

/// Append, honouring the destination cap (`dstSize - 1` usable bytes).
fn push(out: &mut Vec<u8>, bytes: &[u8], cap: usize) {
    let room = cap.saturating_sub(out.len());
    out.extend_from_slice(&bytes[..room.min(bytes.len())]);
}

/// The substitute in the source's case (`0x4fb410`), one source character to each of its bytes, for
/// the shorter of the two: `hEllO` to `kAzuM`, `été` to three letters. A character that is no
/// lowercase letter raises its byte, a digit and an apostrophe included (`0x7e10f0`). Under koKR,
/// zhCN and zhTW (`0x4fb444`-`0x4fb455`) only an ASCII capital raises one, a source byte to each,
/// and the rest keep the substitute's own case.
fn stamp_case(out: &mut Vec<u8>, source: &[u8], substitute: &[u8], cap: usize, locale: usize) {
    let room = cap.saturating_sub(out.len());
    if matches!(locale, 1 | 4 | 5) {
        out.extend(source.iter().zip(substitute).take(room).map(|(s, &b)| {
            if s.is_ascii_uppercase() {
                b.to_ascii_uppercase()
            } else {
                b
            }
        }));
        return;
    }
    let mut at = 0;
    for &b in substitute.iter().take(room) {
        if at >= source.len() {
            break;
        }
        let (cp, n) = decode(&source[at..]);
        at += n;
        out.push(if is_lower(cp) {
            b.to_ascii_lowercase()
        } else {
            b.to_ascii_uppercase()
        });
    }
}

/// A lowercase letter to the case rule (`0x7e10f0`), read as 16 bits: ASCII, Latin-1 up to thorn
/// and Cyrillic.
fn is_lower(cp: u32) -> bool {
    matches!(cp as u16, 0x61..=0x7a | 0xe0..=0xfe | 0x430..=0x44f | 0x451)
}

/// The verbatim paths' string copy, at most `cap` bytes. Deviation: it stops at a codepoint
/// boundary where the reference's byte copy can split one, because a `&str` must stay UTF-8.
fn truncate_utf8(s: &str, cap: usize) -> &str {
    if s.len() <= cap {
        return s;
    }
    let mut end = cap;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_language_words, Chain};

    /// `(language, skill, input, expected)`: the reference's output, emulated over the shipped
    /// `LanguageWords.dbc`, the case of a digit's and an apostrophe's letter by `0x7e10f0`.
    const GOLDEN: &[(u32, u32, &str, &str)] = &[
        (1, 0, "hello", "kazum"),
        (1, 0, "h", "o"),
        (1, 0, "ab", "ha"),
        (1, 0, "antidisestablishment", "khaz'rogg'ahn"),
        (
            1,
            0,
            "pneumonoultramicroscopicsilicovolcanoconiosis",
            "khaz'rogg'ahn",
        ),
        (
            1,
            0,
            "the cat sat on the mat the cat",
            "mog ruk ogg gi mog gul mog ruk",
        ),
        (1, 0, "hello hello", "kazum kazum"),
        (1, 0, "hello, world.", "kazum magan "),
        (1, 0, "don't", "re'Ka"),
        (1, 0, "abc123", "mogUNA"),
        (1, 0, "12345", "REGAS"),
        (1, 0, "hello    world", "kazum magan"),
        (1, 0, "  hello  ", " kazum "),
        (1, 0, "hello\tworld", "kazum magan"),
        (1, 0, "Hello", "Kazum"),
        (1, 0, "HELLO", "KAZUM"),
        (1, 0, "hEllO", "kAzuM"),
        (1, 0, "Hello There Friend", "Kazum No'ku Raznos"),
        (1, 0, "", ""),
        (1, 0, "!!!", " "),
        (1, 0, "a b c", "g g o"),
        (7, 0, "hello", "majis"),
        (2, 0, "hello", "talah"),
        (33, 0, "hello", "majis"),
        (14, 0, "hello", "atuad"),
        (1, 1, "hello", "kazum"),
        (1, 75, "hello", "kazum"),
        (1, 150, "hello", "hello"),
        (1, 299, "hello", "hello"),
        (1, 300, "hello", "hello"),
        (0, 0, "hello", "hello"),
        (1, 0, "Kek lol Rofl", "Ogg kek Ogar"),
        (1, 0, "Thrall sends his regards", "No'gor zugas kil gul'rok"),
        (7, 0, "For the Alliance!", "Nud ras Landowar "),
        (
            1,
            150,
            "the quick brown fox jumps over the lazy dog",
            "the quick nogah fox re'ka nogu the maka kil",
        ),
    ];

    #[test]
    fn the_reference_golden_vectors() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let words = load_language_words(&mut chain).expect("load");
        for &(lang, skill, input, want) in GOLDEN {
            let got = garble_chat(&words, lang, skill, input, 0);
            assert_eq!(got, want, "lang={lang} skill={skill} input={input:?}");
        }
    }

    #[test]
    fn the_mapping_is_a_pure_function_of_the_words_bytes() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let words = load_language_words(&mut chain).expect("load");
        let first: Vec<String> = GOLDEN
            .iter()
            .map(|&(l, s, i, _)| garble_chat(&words, l, s, i, 0))
            .collect();
        let again: Vec<String> = GOLDEN
            .iter()
            .map(|&(l, s, i, _)| garble_chat(&words, l, s, i, 0))
            .collect();
        assert_eq!(first, again);
        // The same word keeps its substitute in another sentence.
        let alone = garble_chat(&words, 1, 0, "hello", 0);
        assert_eq!(alone, "kazum", "the golden vector still anchors it");
        let in_sentence = garble_chat(&words, 1, 0, "well hello there", 0);
        assert_eq!(in_sentence.split(' ').nth(1), Some(alone.as_str()));
    }

    #[test]
    fn the_hash_folds_case_and_is_seeded_the_storm_way() {
        assert_eq!(sstr_hash_folded(b"hello"), sstr_hash_folded(b"HELLO"));
        assert_eq!(sstr_hash_folded(b"hello"), sstr_hash_folded(b"hEllO"));
        assert_ne!(sstr_hash_folded(b"hello"), sstr_hash_folded(b"world"));
        // The empty string returns the untouched seed.
        assert_eq!(sstr_hash_folded(b""), 0x7FED_7FED);
        // A lowercase forward-slash asset path hashes like the raw model path it came from.
        assert_eq!(
            sstr_hash(b"world/wmo/azeroth/foo.wmo"),
            sstr_hash(b"World\\wmo\\Azeroth\\Foo.wmo")
        );
    }

    #[test]
    fn digits_apostrophes_and_high_codepoints_are_word_characters() {
        assert!(is_word_char(u32::from(b'7')));
        assert!(is_word_char(0x27));
        assert!(is_word_char(0x4e00)); // CJK
        assert!(is_word_char(MALFORMED));
        assert!(!is_word_char(u32::from(b' ')));
        assert!(!is_word_char(u32::from(b'-')));
        assert!(!is_word_char(u32::from(b'.')));
    }

    /// The markup strip's jump table (`0x7e17bc`): `c` and `C`, `H`, `T`, `h` and `r`, every other
    /// `|` kept with its byte, and a link's brackets gone (`0x7e177d`-`0x7e1785`).
    #[test]
    fn the_strip_drops_markup_and_a_links_brackets() {
        let plain = |t: &str| plain_text(t, 3000);
        assert_eq!(plain("hello [there]"), "hello [there]");
        assert_eq!(plain("a||b |x"), "a||b |x");
        assert_eq!(plain("|cffff0000red|r plain"), "red plain");
        assert_eq!(
            plain("look |cffff8000|Hitem:19019:0|h[Thunderfury]|h|r [now]"),
            "look Thunderfury [now]"
        );
        assert_eq!(plain("|TInterface\\Icons\\x:0|t gold |Tcut"), " gold ");
        assert_eq!(plain("cut |cff00"), "cut ");
        assert_eq!(
            plain_text("h\u{e9}llo", 3),
            "h",
            "the cut keeps a codepoint whole"
        );
    }

    /// A link garbles as its name alone, not its colour digits and its payload (`0x5059bf`).
    #[test]
    fn a_links_payload_never_garbles() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let words = load_language_words(&mut chain).expect("load");
        assert_eq!(
            garble_chat(&words, 1, 0, "|cff9d9d9d|Hitem:1:0|h[Hello]|h|r world", 0),
            garble_chat(&words, 1, 0, "Hello world", 0),
        );
    }

    /// `0x4fb410`: a source character to each substitute byte, so an accented word of five bytes
    /// and three letters gives three, and an accented capital raises its letter.
    #[test]
    fn the_case_walks_the_sources_characters() {
        let stamp = |source: &str, locale| {
            let mut out = Vec::new();
            stamp_case(&mut out, source.as_bytes(), b"kazum", 100, locale);
            String::from_utf8(out).unwrap()
        };
        assert_eq!(stamp("\u{e9}t\u{e9}", 0), "kaz");
        assert_eq!(stamp("\u{c9}t\u{e9}", 0), "Kaz");
        assert_eq!(stamp("\u{41f}\u{440}\u{438}", 8), "Kaz", "Cyrillic");
        assert_eq!(stamp("a1'B", 0), "kAZU", "no lowercase letter raises");
        // koKR, zhCN and zhTW: a source byte to each, only an ASCII capital raising.
        assert_eq!(stamp("a1'B", 4), "kazU");
        assert_eq!(stamp("\u{4f60}\u{597d}", 1), "kazum");
    }

    /// `0x505c60`-`0x505c84`: zhCN and zhTW cut words at 2, 3, 4, 5, then 2 characters again, each
    /// cut with a space ahead of its word.
    #[test]
    fn a_chinese_line_is_cut_into_words() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let words = load_language_words(&mut chain).expect("load");
        let line = "\u{4f60}".repeat(16);
        let cuts = |locale| garble_chat(&words, 1, 0, &line, locale).split(' ').count();
        assert_eq!(cuts(0), 1);
        assert_eq!(cuts(4), 6);
        assert_eq!(cuts(5), 6);
    }

    #[test]
    fn the_gossip_and_item_text_flags_change_the_separators_only() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let words = load_language_words(&mut chain).expect("load");
        assert_eq!(
            garble_chat(&words, 1, 0, "hello, world.", 0),
            "kazum magan "
        );
        assert_eq!(
            garble(&words, 1, 0, "hello, world.", Garble::GOSSIP, 0),
            "kazum, magan."
        );
        assert_eq!(
            garble(&words, 1, 0, "hello <Name> world", Garble::ITEM_TEXT, 0),
            "kazum <Name> magan"
        );
        // Without `keep_angle` the name garbles too.
        assert_ne!(
            garble(&words, 1, 0, "hello <Name> world", Garble::GOSSIP, 0),
            "kazum <Name> magan"
        );
    }

    #[test]
    fn the_destination_cap_truncates() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let words = load_language_words(&mut chain).expect("load");
        let tiny = Garble {
            dst_size: 4,
            ..Garble::CHAT
        };
        assert_eq!(garble(&words, 1, 0, "hello hello hello", tiny, 0), "kaz");
        // The verbatim paths honour it too.
        assert_eq!(garble(&words, 0, 0, "hello hello", tiny, 0), "hel");
    }
}
