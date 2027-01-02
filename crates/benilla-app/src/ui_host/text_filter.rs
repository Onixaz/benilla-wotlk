//! The two text filters: the `profanityFilter` masker over `ChatProfanity.dbc` and the
//! `spamFilter` predicate over `SpamMessages.dbc`, both PCRE lists compiled once at startup and
//! never reloaded.
//!
//! The masker self-gates on its switch, so no call site tests the CVar. Each matched byte becomes
//! the next of `!@#$%^&*` (`.rdata`) through a process-global index that is never reset, so the
//! phase carries across matches and messages. Patterns apply in list order, not text order, every
//! occurrence, and the length never changes.
//!
//! The chat add's channel name and line (its own copies of the walk, `0x50a4ad`-`0x50a5d5` and
//! `0x50a732`-`0x50a86b`) are masked, and these pass the masker (`0x509a50`): a readable's text,
//! the drunk slur's words, a joined channel's name, a mail's subject as the inbox arrives
//! (`0x572139`, `0x572189`) and a player mail's body (`0x570c97`), the calendar's titles and
//! description (`0x5bd8da`, `0x5bd913`, `0x5c11bd`) and the dungeon finder's texts (`0x554b9b`,
//! `0x556166`, `0x55645a`). Its memo of masked strings stays empty: no caller asks to store one.
//!
//! The predicate has one call site, in the chat chokepoint; it never edits the text, and a hit
//! drops the line silently. It tests the shipped list, then the server's (`SMSG_EXPECTED_SPAM_RECORDS`),
//! compiled the same way (`0x501d17`).
//!
//! Two PCRE translations are the reference's own behaviour. `\<` and `\>` are the non-directional
//! `\b`: the client's patched escape table (`.rdata`) gives all three the code -4. CASELESS folds
//! ASCII only (the fold table is the identity over `0x80..=0xff`), so the pattern literals and the
//! subject are ASCII-lowercased and matched case-sensitively, which keeps every offset. The shipped
//! patterns use no backreferences or lookaround.

use bevy::prelude::*;
use regex::{Regex, RegexSet};

use benilla_formats::FilterPattern;

/// `.rdata`: the eight mask bytes, in order.
const MASK_TOKENS: &[u8; 8] = b"!@#$%^&*";

/// One compiled list: the set for the cheap pass beside the expressions, in list order.
struct PatternList {
    set: RegexSet,
    each: Vec<Regex>,
}

impl PatternList {
    /// Compile a list, skipping and naming a row that fails, as the reference does.
    fn compile(rows: &[FilterPattern], list: &str) -> Self {
        let mut patterns = Vec::with_capacity(rows.len());
        let mut each = Vec::with_capacity(rows.len());
        for row in rows {
            let translated = translate(&row.pattern);
            match Regex::new(&translated) {
                Ok(re) => {
                    patterns.push(translated);
                    each.push(re);
                }
                Err(e) => warn!(
                    "skipping {list} expression {:?} (record ID {}): {e}",
                    row.pattern, row.id
                ),
            }
        }
        // Built from the strings that compiled, so it agrees with `each`.
        let set = RegexSet::new(&patterns).unwrap_or_else(|e| {
            error!("{list}: the pattern set would not build ({e}) — the filter is off");
            RegexSet::empty()
        });
        PatternList { set, each }
    }

    fn empty() -> Self {
        PatternList {
            set: RegexSet::empty(),
            each: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.each.len()
    }
}

/// Translate one shipped PCRE pattern to `regex`: `\<`/`\>` become `\b`, other escapes stay
/// verbatim (never lowercased: `\S` is not `\s`), and literal ASCII is lowercased.
fn translate(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        match chars.next() {
            // The patched escape table: both are `\b`.
            Some('<' | '>') => out.push_str("\\b"),
            // No `PCRE_EXTRA` among `regcomp`'s options (`0x83df20`), so a letter PCRE 4.1 gives no
            // meaning is the letter itself: the shipped `<\haschisch\>` reads `\h` as `h`.
            Some(next) if next.is_ascii_alphabetic() && !PCRE_LETTER_ESCAPES.contains(next) => {
                out.push(next.to_ascii_lowercase());
            }
            Some(next) => {
                out.push('\\');
                out.push(next);
            }
            // A trailing backslash is a compile error in PCRE too.
            None => out.push('\\'),
        }
    }
    escape_literal_braces(&out)
}

/// The letters PCRE 4.1's escape table and `check_escape` give a meaning.
const PCRE_LETTER_ESCAPES: &str = "AbBdDefnrsStwWzZGacxCEQ";

/// PCRE reads a `{` that does not open `{n}`, `{n,}` or `{n,m}` as a literal (`is_counted_repeat`),
/// as the shipped `{性}交` has it; `regex` refuses one, so it is escaped, its `}` with it.
fn escape_literal_braces(pattern: &str) -> String {
    let counted = |rest: &str| -> Option<usize> {
        let body = rest.strip_prefix('{')?;
        let end = body.find('}')?;
        let inner = &body[..end];
        let (lo, hi) = inner.split_once(',').unwrap_or((inner, ""));
        let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        (digits(lo) && (hi.is_empty() || digits(hi))).then_some(end + 2)
    };
    let mut out = String::with_capacity(pattern.len() + 4);
    let mut i = 0;
    let mut escaped = false;
    while i < pattern.len() {
        let c = pattern[i..].chars().next().expect("in bounds");
        if escaped {
            escaped = false;
            out.push(c);
        } else if c == '\\' {
            escaped = true;
            out.push(c);
        } else if c == '{' {
            if let Some(len) = counted(&pattern[i..]) {
                out.push_str(&pattern[i..i + len]);
                i += len;
                continue;
            }
            out.push_str("\\{");
        } else if c == '}' {
            out.push_str("\\}");
        } else {
            out.push(c);
        }
        i += c.len_utf8();
    }
    out
}

/// The reference's ASCII-only `CASELESS` fold, byte-aligned with the original.
fn ascii_lower(text: &str) -> String {
    let mut s = text.to_owned();
    s.make_ascii_lowercase();
    s
}

/// The two switches mirrored off their CVars: the reference's `profanityFilter` and `spamFilter`
/// globals, both registered `"1"`.
#[derive(Resource, Debug, Clone, Copy)]
pub(crate) struct TextFilterSwitches {
    /// `profanityFilter`, the masker's self-gate.
    pub(crate) profanity: bool,
    /// `spamFilter`; its options row ("Disable Spam Filter") is inverted.
    pub(crate) spam: bool,
}

impl Default for TextFilterSwitches {
    fn default() -> Self {
        TextFilterSwitches {
            profanity: true,
            spam: true,
        }
    }
}

/// The add's types the mask arm takes, its table walked 18 entries deep (`0x50a621`-
/// `0x50a62f`), in 3.3.5a numbering: the player-authored types and the system line; any other type,
/// a monster's yell included, is never masked.
pub(crate) const PROFANITY_MASKED_CHAT_TYPES: &[u8] = {
    use benilla_protocol::messages::wotlk_chat_type as w;
    &[
        w::SAY,
        w::PARTY,
        w::PARTY_LEADER,
        w::RAID,
        w::RAID_LEADER,
        w::GUILD,
        w::OFFICER,
        w::YELL,
        w::WHISPER,
        w::WHISPER_INFORM,
        w::EMOTE,
        w::CHANNEL,
        w::AFK,
        w::DND,
        w::RAID_WARNING,
        w::BATTLEGROUND,
        w::BATTLEGROUND_LEADER,
        w::SYSTEM,
    ]
};

/// The compiled lists and the rotating mask index.
#[derive(Resource)]
pub(crate) struct TextFilter {
    profanity: PatternList,
    spam: PatternList,
    /// The server's spam patterns, each packet replacing the last (`0x501c70`).
    server_spam: PatternList,
    /// Zero-initialized, advanced mod 8, never reset.
    mask_index: usize,
}

impl Default for TextFilter {
    /// No lists, without client data: both filters pass everything.
    fn default() -> Self {
        TextFilter {
            profanity: PatternList::empty(),
            spam: PatternList::empty(),
            server_spam: PatternList::empty(),
            mask_index: 0,
        }
    }
}

impl TextFilter {
    pub(crate) fn new(profanity: &[FilterPattern], spam: &[FilterPattern]) -> Self {
        TextFilter {
            profanity: PatternList::compile(profanity, "chat profanity filter"),
            spam: PatternList::compile(spam, "chat spam filter"),
            server_spam: PatternList::empty(),
            mask_index: 0,
        }
    }

    /// Replace the server's spam list; a row that will not compile is skipped (`0x501d21`) and an
    /// empty list clears it.
    pub(crate) fn set_server_spam(&mut self, patterns: &[String]) {
        let rows: Vec<FilterPattern> = patterns
            .iter()
            .enumerate()
            .map(|(i, pattern)| FilterPattern {
                id: i as u32,
                pattern: pattern.clone(),
            })
            .collect();
        self.server_spam = PatternList::compile(&rows, "server spam filter");
    }

    pub(crate) fn profanity_len(&self) -> usize {
        self.profanity.len()
    }

    pub(crate) fn spam_len(&self) -> usize {
        self.spam.len()
    }

    /// Whether the text matches the shipped spam list or the server's (`0x509cc9`, `0x509d37`).
    /// `enabled` is `spamFilter`, which the reference tests at the call site.
    pub(crate) fn is_spam(&self, enabled: bool, text: &str) -> bool {
        if !enabled || text.is_empty() || self.spam.len() + self.server_spam.len() == 0 {
            return false;
        }
        let subject = ascii_lower(text);
        self.spam.set.is_match(&subject) || self.server_spam.set.is_match(&subject)
    }

    /// The masker (`0x509a50`): mask in place, return whether anything matched. `enabled` is
    /// `profanityFilter`, tested here as the reference does (`0x509a5c`).
    pub(crate) fn mask(&mut self, enabled: bool, text: &mut String) -> bool {
        if !enabled || text.is_empty() || self.profanity.len() == 0 {
            return false;
        }
        self.mask_in_place(text)
    }

    /// The byte loop: one pass in list order over the mutating buffer, so an earlier pattern's mask
    /// can enable a later match but never the reverse.
    fn mask_in_place(&mut self, text: &mut String) -> bool {
        // The subject is ASCII-lowercased, byte-aligned with `text` and masked in step.
        let mut subject = ascii_lower(text);
        let mut candidates: Vec<usize> = self.profanity.set.matches(&subject).iter().collect();
        let mut any = false;
        let mut i = 0;
        while i < candidates.len() {
            let p = candidates[i];
            let mut wrote = false;
            let mut cursor = 0;
            while let Some(m) = self.profanity.each[p].find_at(&subject, cursor) {
                let (start, end) = (m.start(), m.end());
                // A match inside a colour run ends this pattern's walk, so a link's payload and
                // name stay whole (`0x509b23`-`0x509b2d`). Deviation (docs/deviations/bugs.md): 12340
                // looks for a later match's colour run at the wrong place in the line.
                if in_colour_run(&text.as_bytes()[..start]) {
                    break;
                }
                any = true;
                if start == end {
                    // The reference spins on an empty match; this stops instead. No shipped row
                    // can match empty (tested below).
                    break;
                }
                // One token per byte of the span, as the reference's loop writes; a match is on
                // char boundaries, so both strings stay valid UTF-8 and aligned.
                let run: String = (start..end)
                    .map(|_| {
                        let token = MASK_TOKENS[self.mask_index] as char;
                        self.mask_index = (self.mask_index + 1) % MASK_TOKENS.len();
                        token
                    })
                    .collect();
                text.replace_range(start..end, &run);
                subject.replace_range(start..end, &run);
                wrote = true;
                cursor = end;
                if cursor >= subject.len() {
                    break;
                }
            }
            if wrote {
                // The buffer moved: re-derive the candidates past this pattern.
                candidates = self
                    .profanity
                    .set
                    .matches(&subject)
                    .iter()
                    .filter(|&c| c > p)
                    .collect();
                i = 0;
            } else {
                i += 1;
            }
        }
        any
    }
}

/// Whether text after `before` is in a colour run (`0x4fcf40`): a `|c` with no `|r` since, either
/// letter in either case, each `|` taking the byte after it along.
fn in_colour_run(before: &[u8]) -> bool {
    let mut inside = false;
    let mut bytes = before.iter();
    while let Some(b) = bytes.next() {
        if *b == b'|' {
            match bytes.next() {
                Some(b'c' | b'C') => inside = true,
                Some(b'r' | b'R') => inside = false,
                _ => {}
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(patterns: &[&str]) -> Vec<FilterPattern> {
        patterns
            .iter()
            .enumerate()
            .map(|(i, p)| FilterPattern {
                id: i as u32 + 1,
                pattern: (*p).to_string(),
            })
            .collect()
    }

    /// `\<` and `\>` are non-directional word boundaries, as the reference's compiler treats them.
    #[test]
    fn the_angle_escapes_are_non_directional_word_boundaries() {
        for spelling in [r"\<twat\>", r"\>twat\<", r"\btwat\b"] {
            let f = TextFilter::new(&list(&[spelling]), &[]);
            let mut hit = "you twat here".to_string();
            let mut miss = "atwatb".to_string();
            let mut copy = f;
            assert!(copy.mask(true, &mut hit), "{spelling} must match [4,8)");
            assert_eq!(hit, "you !@#$ here", "{spelling}");
            assert!(
                !copy.mask(true, &mut miss),
                "{spelling} must not match inside a word"
            );
            assert_eq!(miss, "atwatb");
        }
    }

    /// The two shipped rows `regex` alone refuses compile as PCRE 4.1 reads them: an unknown letter
    /// escape is the letter, and a `{` opening no counted repeat is a brace.
    #[test]
    fn unknown_letter_escapes_and_bare_braces_are_literals_as_in_pcre() {
        assert_eq!(translate(r"<\haschisch\>"), "<haschisch\\b");
        assert_eq!(translate("{性}交"), "\\{性\\}交");
        assert_eq!(translate(r"a{2}b{1,}c{1,3}"), r"a{2}b{1,}c{1,3}");
        assert_eq!(translate(r"x{,3}"), r"x\{,3\}");
        assert_eq!(translate(r"\d\S\{"), r"\d\S\{");
        let f = TextFilter::new(&list(&["{性}交", r"<\haschisch\>"]), &[]);
        let mut copy = f;
        let mut hit = "{性}交".to_string();
        assert!(
            copy.mask(true, &mut hit),
            "the brace row matches its own literal"
        );
        // The row as shipped: a literal `<`, then `haschisch` to a word boundary.
        let mut word = "a <haschisch b".to_string();
        assert!(copy.mask(true, &mut word));
        let mut bare = "a haschisch b".to_string();
        assert!(!copy.mask(true, &mut bare), "no `<`, no match");
    }

    /// A transcript of the reference's masker: in place, length-preserving, caseless, the phase
    /// carrying across calls, and list order giving the later word the earlier mask characters.
    #[test]
    fn the_masker_reproduces_the_oracle_transcript() {
        let mut f = TextFilter::new(&list(&[r"\<fagg[aeiouy]t", r"\<twat\>", "shit"]), &[]);

        let mut line = "you are a twat and a faggot".to_string();
        assert!(f.mask(true, &mut line));
        assert_eq!(line, "you are a &*!@ and a !@#$%^");

        let mut line = "oh shit that hurts".to_string();
        assert!(f.mask(true, &mut line));
        assert_eq!(line, "oh #$%^ that hurts");

        let mut line = "shit shit shit".to_string();
        assert!(f.mask(true, &mut line));
        assert_eq!(line, "&*!@ #$%^ &*!@");

        // Case-insensitive, and unanchored inside a word.
        let mut line = "BULLSHIT".to_string();
        assert!(f.mask(true, &mut line));
        assert_eq!(line, "BULL#$%^");

        let mut line = "hello friend, nice weather".to_string();
        assert!(!f.mask(true, &mut line));
        assert_eq!(line, "hello friend, nice weather");

        assert_eq!(
            f.mask_index, 6,
            "the cycle carries forward, and is never reset"
        );
    }

    /// A coloured link keeps its payload and its name, and the pattern stops there for the line
    /// (`0x509b2d` -> `0x509b8b`); a word ahead of the colour is masked.
    #[test]
    fn a_match_inside_a_colour_run_is_left_alone() {
        let mut f = TextFilter::new(&list(&["shit"]), &[]);
        let link = "|cff9d9d9d|Hitem:1:0|h[Shitake]|h|r";
        let mut line = format!("shit {link} shit");
        assert!(f.mask(true, &mut line));
        assert_eq!(line, format!("!@#$ {link} shit"));
        let mut line = link.to_string();
        assert!(!f.mask(true, &mut line));
        assert_eq!(line, link);
        assert!(!in_colour_run(b"a ||c b"), "an escaped pipe opens nothing");
    }

    /// Deviation: a second match is tested for a colour run where it stands, so a word after a
    /// coloured one is masked; 12340 measures it from the first match's end (`0x509b17`) and stops.
    #[test]
    fn a_second_match_is_tested_where_it_stands() {
        let mut f = TextFilter::new(&list(&["shit"]), &[]);
        let mut line = "shit |cffff0000red|r shit".to_string();
        assert!(f.mask(true, &mut line));
        assert_eq!(line, "!@#$ |cffff0000red|r %^&*");
    }

    /// With `profanityFilter = 0` the text is untouched and the phase does not move.
    #[test]
    fn the_masker_self_gates_and_a_gated_call_does_not_move_the_phase() {
        let mut f = TextFilter::new(&list(&[r"\<twat\>"]), &[]);
        let mut line = "you are a twat".to_string();
        assert!(!f.mask(false, &mut line));
        assert_eq!(line, "you are a twat");
        assert_eq!(f.mask_index, 0);
    }

    /// A multi-byte match is masked byte for byte.
    #[test]
    fn a_non_ascii_match_is_masked_byte_for_byte() {
        let mut f = TextFilter::new(&list(&["傻B"]), &[]);
        let mut line = "说 傻B 了".to_string();
        let before = line.len();
        assert!(f.mask(true, &mut line));
        assert_eq!(line.len(), before, "length-preserving in BYTES");
        assert_eq!(line, "说 !@#$ 了", "3 bytes of 傻 + 1 of B = four tokens");
    }

    /// The predicate never edits, and it is off when the switch is.
    #[test]
    fn the_servers_list_adds_to_the_shipped_one_and_is_replaced_whole() {
        let mut f = TextFilter::new(&[], &list(&["itembay"]));
        assert!(!f.is_spam(true, "cheap GOLD here"));
        // A row that will not compile is skipped, the rest kept.
        f.set_server_spam(&["gold".to_string(), "(".to_string()]);
        assert!(
            f.is_spam(true, "cheap GOLD here"),
            "caseless, as the shipped list"
        );
        assert!(
            f.is_spam(true, "www.itembay.ca"),
            "the shipped list still applies"
        );
        assert!(!f.is_spam(false, "cheap gold"), "behind spamFilter");
        f.set_server_spam(&[]);
        assert!(!f.is_spam(true, "cheap gold"), "an empty list clears it");
    }

    #[test]
    fn the_spam_predicate_is_a_boolean_over_the_untouched_text() {
        let spam = list(&[
            r"(w\s*w\s*w\s*\.)?\s*i\s*t\s*e\s*m\s*b\s*a\s*y\s*(\.\s*c\s*a)",
            r"(w\s*w\s*w\s*\.)?\s*g\s*m\s*w\s*o\s*r\s*k\s*e\s*r\s*(\.\s*c\s*o\s*m\s*)",
        ]);
        let f = TextFilter::new(&[], &spam);
        assert!(f.is_spam(true, "buy gold at www.itembay.ca cheap"));
        assert!(f.is_spam(true, "w w w . i t e m b a y . c a"));
        assert!(f.is_spam(true, "W W W . I T E M B A Y . C A"), "CASELESS");
        assert!(f.is_spam(true, "visit gmworker.com now"));
        assert!(!f.is_spam(true, "hello friend"));
        assert!(
            !f.is_spam(true, "you are a twat"),
            "the two lists are disjoint"
        );
        assert!(
            !f.is_spam(false, "buy gold at www.itembay.ca"),
            "the switch is off"
        );
    }

    /// Every shipped row of every locale compiles (the reference compiles all of them), and none
    /// matches the empty string, which `mask_uncached`'s zero-length break rests on.
    #[test]
    fn every_shipped_pattern_compiles_and_none_matches_empty() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let spam = benilla_formats::load_spam_messages(&mut chain).expect("spam");
        for locale in 0..9 {
            let profanity =
                benilla_formats::load_chat_profanity(&mut chain, locale).expect("profanity");
            let f = TextFilter::new(&profanity, &spam);
            assert_eq!(
                f.profanity_len(),
                profanity.len(),
                "every profanity row of locale {locale} compiled"
            );
            assert_eq!(f.spam_len(), spam.len(), "every spam row compiled");
            for (i, re) in f.profanity.each.iter().enumerate() {
                assert!(
                    !re.is_match(""),
                    "profanity row {i} of locale {locale} matches the empty string: {}",
                    re.as_str()
                );
            }
        }
    }

    /// The transcript's sentences through the real lists.
    #[test]
    fn the_shipped_lists_reproduce_the_oracle_sentences() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let profanity = benilla_formats::load_chat_profanity(&mut chain, 0).expect("profanity");
        let spam = benilla_formats::load_spam_messages(&mut chain).expect("spam");
        let mut f = TextFilter::new(&profanity, &spam);

        let mut line = "you are a twat and a faggot".to_string();
        assert!(f.mask(true, &mut line));
        assert_eq!(
            line, "you are a &*!@ and a !@#$%^",
            "list order beats text order on the real list too"
        );

        let mut clean = "hello friend, nice weather".to_string();
        assert!(!f.mask(true, &mut clean));
        assert_eq!(clean, "hello friend, nice weather");

        // "gm" is a word of the zhCN list alone.
        let mut channel = "General - GM Island".to_string();
        assert!(!f.mask(true, &mut channel));

        assert!(f.is_spam(true, "buy gold at www.itembay.ca"));
        assert!(!f.is_spam(true, "hello friend"));
    }
}

/// The chat chokepoint's view of the two filters, one [`SystemParam`] to keep the chat add under
/// Bevy's sixteen-parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ChatTextFilter<'w> {
    filter: ResMut<'w, TextFilter>,
    switches: Res<'w, TextFilterSwitches>,
}

impl ChatTextFilter<'_> {
    /// Arm 1: whether to drop the line. In the reference's order: not `CHAT_MSG_FILTERED`, no
    /// `"GM"` or `"DEV"` flag, a non-GM viewer, `spamFilter` on, not a system line (`0x50a6a7`),
    /// then the predicate. Every exit, a GM viewer's included, still reaches the mask arm.
    pub(crate) fn should_drop(
        &self,
        add_type: u8,
        flag: &str,
        viewer_is_gm: bool,
        text: &str,
    ) -> bool {
        use benilla_protocol::messages::wotlk_chat_type as w;
        // The add's 3.3.5a type (`0x50a617`): a filtered line skips (`0x50a63a`), as does a `"GM"`
        // or `"DEV"` flag (`0x50a65e`, `0x50a676`), a GM viewer (`0x50a696`) and a system line
        // (`0x50a6a7`).
        let staff = flag == "GM" || flag == "DEV";
        if add_type == w::FILTERED || staff || viewer_is_gm || add_type == w::SYSTEM {
            return false;
        }
        self.filter.is_spam(self.switches.spam, text)
    }

    /// The masker on a copy of `text`: `None` when it changed nothing.
    pub(crate) fn masked(&mut self, text: &str) -> Option<String> {
        let mut copy = text.to_owned();
        self.filter
            .mask(self.switches.profanity, &mut copy)
            .then_some(copy)
    }

    /// Arm 2: mask the line if the add's 3.3.5a type is in the reference's table (`0x50a621`); the
    /// CVar is the masker's own.
    pub(crate) fn mask_chat(&mut self, add_type: u8, text: &mut String) {
        if !PROFANITY_MASKED_CHAT_TYPES.contains(&add_type) {
            return;
        }
        self.filter.mask(self.switches.profanity, text);
    }
}

/// The masker (`0x509a50`) with the lists and the switch `world` holds, on by default.
pub(crate) fn mask_in_world(world: &mut World, text: &mut String) {
    let enabled = world
        .get_resource::<TextFilterSwitches>()
        .is_none_or(|s| s.profanity);
    if let Some(mut filter) = world.get_resource_mut::<TextFilter>() {
        filter.mask(enabled, text);
    }
}

/// Load both lists off the patch chain once, as the reference's startup init does. It must run
/// after `AssetSet::Open`, or the filters are silently empty.
fn load_text_filter_lists(
    mut commands: Commands,
    assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    let Some(assets) = assets else { return };
    // The running client's own words (`0x50a501`).
    let locale = benilla_formats::client_locale().index;
    let (profanity, spam) = {
        use benilla_assets::LockRecover;
        let mut chain = assets.chain.lock_recover();
        (
            benilla_formats::load_chat_profanity(&mut chain, locale),
            benilla_formats::load_spam_messages(&mut chain),
        )
    };
    // A missing list passes everything; name it and carry on.
    let profanity = profanity
        .inspect_err(|e| warn!("chat profanity filter unavailable: {e:#}"))
        .unwrap_or_default();
    let spam = spam
        .inspect_err(|e| warn!("chat spam filter unavailable: {e:#}"))
        .unwrap_or_default();
    let filter = TextFilter::new(&profanity, &spam);
    info!(
        "chat filters: {} profanity expressions, {} spam expressions",
        filter.profanity_len(),
        filter.spam_len()
    );
    commands.insert_resource(filter);
}

pub(crate) struct TextFilterPlugin;

/// `SMSG_EXPECTED_SPAM_RECORDS`: the server's patterns replace the last list.
fn on_expected_spam_records(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut filter: ResMut<TextFilter>,
) {
    if let benilla_protocol::SessionEvent::ExpectedSpamRecords(patterns) = ev {
        info!("chat filters: {} server spam expressions", patterns.len());
        filter.set_server_spam(&patterns);
    }
}

/// The two switches' change callback, as the reference's callbacks mirror the new value, read as an
/// integer, into a global.
pub(crate) fn on_cvar(
    ev: On<crate::runtime::cvars::CvarChanged>,
    mut switches: ResMut<TextFilterSwitches>,
) {
    match ev.key().as_str() {
        "profanityfilter" => switches.profanity = ev.flag(),
        "spamfilter" => switches.spam = ev.flag(),
        _ => {}
    }
}

impl Plugin for TextFilterPlugin {
    fn build(&self, app: &mut App) {
        use crate::net::NetHandlerApp;
        app.add_observer(on_cvar);
        app.net_handler(
            benilla_protocol::SessionEventKind::ExpectedSpamRecords,
            on_expected_spam_records,
        );
        app.init_resource::<TextFilterSwitches>()
            .init_resource::<TextFilter>()
            .add_systems(
                Startup,
                load_text_filter_lists.after(benilla_assets::AssetSet::Open),
            );
    }
}
