//! The `$`-token expansion of server-authored NPC text (gossip, questgiver panels, the quest log),
//! which the client does, not the server; every feed that pushes NPC text into the VM runs it, as
//! the reference routes its fourteen call sites through one expander.
//!
//! - The accepted set is `A B C E G N R T W` in either case; anything else re-emits the `$` and
//!   leaves the letter as text.
//! - A decimal prefix is consumed ahead of every token, but only `W` and `E` read it.
//! - Case is the output switch: `$r` is `$R` through `_strlwr`, and likewise `$c` and `$t`.
//!
//! Spell descriptions use a separate expander in the reference, as here
//! ([`benilla_formats::substitute`]).

use bevy::prelude::*;

use crate::units::names::NameCache;
use benilla_session::net::{Guid, NetCommands, ObjectStore, SelfPlayer};

/// What a `$`-macro's person tokens read (`0x579590`): the self player, the speaker at the
/// reference's chat sites, or a chat line's receiver.
pub(crate) struct Subject {
    /// The receiver's name as the chat add hands it over, sent or read off its record; only that
    /// caller passes one, and `$N` takes it first.
    pub sent_name: Option<String>,
    /// The unit in view under the guid, else the player name record; `None` with neither.
    pub found: Option<Found>,
}

pub(crate) enum Found {
    /// A player, in view or off its record.
    Player {
        name: String,
        /// `(race, class, gender)`, from `UNIT_FIELD_BYTES_0` or the record; `None` for a name
        /// learned without them.
        traits: Option<(u8, u8, u8)>,
    },
    /// A unit in view that is no player: `$R` and `$C` write its name (`0x72aa93`, `0x72aad3`).
    Creature { name: String, gender: u8 },
}

impl Subject {
    /// A player with no sent name, as every caller but the chat add passes.
    pub(crate) fn player(name: String, traits: (u8, u8, u8)) -> Self {
        Self {
            sent_name: None,
            found: Some(Found::Player {
                name,
                traits: Some(traits),
            }),
        }
    }

    /// The sent name, else the unit's or record's (`0x579007`).
    pub(crate) fn name(&self) -> Option<&str> {
        self.sent_name
            .as_deref()
            .or_else(|| match self.found.as_ref()? {
                Found::Player { name, .. } | Found::Creature { name, .. } => Some(name),
            })
    }

    /// `$G` and `$T` take the first arm on 0, the second on anything else.
    fn gender(&self) -> Option<u8> {
        match self.found.as_ref()? {
            Found::Player { traits, .. } => traits.map(|t| t.2),
            Found::Creature { gender, .. } => Some(*gender),
        }
    }

    /// What `$R` or `$C` writes, lower-cased for `$r`/`$c` off a player only (`0x579089`,
    /// `0x5790f5`); `None` with no unit or record, or an id with no row (`0x71a523`, `0x71a603`).
    fn race_or_class(&self, token: char) -> Option<String> {
        let (race, class) = match self.found.as_ref()? {
            Found::Creature { name, .. } => return Some(name.clone()),
            Found::Player { traits, .. } => traits.map(|t| (t.0, t.1))?,
        };
        // The reference reads the rows at the client's locale column; we read
        // [`crate::frames::unit`]'s.
        let row = if matches!(token, 'R' | 'r') {
            crate::runtime::locale_names::race_names(race)
        } else {
            crate::runtime::locale_names::class_names(class)
        };
        let (word, _) = row?;
        Some(if token.is_ascii_lowercase() {
            word.to_ascii_lowercase()
        } else {
            word.to_string()
        })
    }
}

/// Everything a `$`-token can read; `states` is the reference's global world-state table.
pub(crate) struct MacroContext<'a> {
    /// `None` is the reference's no-subject case.
    pub subject: Option<&'a Subject>,
    pub states: &'a crate::game_world::world_state::WorldStates,
    /// The link `$A` writes, an achievement chat line's (the hyperlink builder, `0x61bff0`); `None`
    /// writes nothing, as an id the table lacks does.
    pub achievement: Option<&'a str>,
}

/// Expands the macros in `text`. With no subject every person-token re-emits its `$`, so a name
/// not yet known shows `$N` until the feeds re-substitute.
pub(crate) fn substitute(text: &str, ctx: &MacroContext) -> String {
    substitute_checked(text, ctx).0
}

/// [`substitute`] plus the reference's return flag, `true` when no token failed (a person token
/// with nothing to read, or a token outside the set). Panels ignore it; chat keeps the unparsed
/// text on a failure (`0x50a17d`).
pub(crate) fn substitute_checked(text: &str, ctx: &MacroContext) -> (String, bool) {
    let subject = ctx.subject;
    let mut clean = true;
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // An unaccepted `$5X` loses its digits too.
        let mut j = i + 1;
        while chars.get(j).is_some_and(char::is_ascii_digit) {
            j += 1;
        }
        // On a fail the `$` comes back and the letter is copied as text.
        let mut fail = false;
        match chars.get(j).copied() {
            // 3.3.5a's achievement link (`0x578f20`).
            Some('A' | 'a') => {
                out.push_str(ctx.achievement.unwrap_or(""));
                i = j + 1;
            }
            // Exactly one `\n`, no CR.
            Some('B' | 'b') => {
                out.push('\n');
                i = j + 1;
            }
            // The world-state table (`SMSG_INIT_WORLD_STATES`, `SMSG_UPDATE_WORLD_STATE`); `E`
            // reads the negated key; both render `%d`, and a miss prints "0".
            Some(tok @ ('W' | 'w' | 'E' | 'e')) => {
                // A string-to-int over the prefix. No digits reads an uninitialized buffer in the
                // reference; we take key 0, as for an id too wide for a dword.
                let n: u32 = chars[i + 1..j]
                    .iter()
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
                let key = if matches!(tok, 'E' | 'e') {
                    n.wrapping_neg()
                } else {
                    n
                };
                out.push_str(&ctx.states.get(key).to_string());
                i = j + 1;
            }
            Some('N' | 'n') => match subject.and_then(Subject::name) {
                Some(name) => {
                    out.push_str(name);
                    i = j + 1;
                }
                None => fail = true,
            },
            Some(tok @ ('R' | 'r' | 'C' | 'c')) => {
                match subject.and_then(|s| s.race_or_class(tok)) {
                    Some(word) => {
                        out.push_str(&word);
                        i = j + 1;
                    }
                    None => fail = true,
                }
            }
            // `$T` is the PvP rank title, falling back to this gender branch, never lower-cased,
            // when the `PVP_RANK_<rank>_<team>` GlobalString misses. We ship no rank titles, so it
            // always misses.
            Some('G' | 'g' | 'T' | 't') => match subject.and_then(Subject::gender) {
                Some(gender) => {
                    let mut k = j + 1;
                    while chars.get(k) == Some(&' ') {
                        k += 1;
                    }
                    match parse_branch(&chars, k) {
                        Some((first, second, end)) => {
                            out.extend(if gender == 0 { first } else { second });
                            i = end;
                        }
                        // Malformed: the marker and its spaces go, the argument stays as text.
                        None => i = k,
                    }
                }
                None => fail = true,
            },
            // Not in `A B C E G N R T W`, or the string ended on the `$`.
            _ => fail = true,
        }
        if fail {
            out.push('$');
            i = j;
            clean = false;
        }
    }
    (out, clean)
}

/// Parses a `first:second;` branch body: the two arms and the index past the `;`.
fn parse_branch(chars: &[char], start: usize) -> Option<(&[char], &[char], usize)> {
    let colon = (start..chars.len()).find(|&j| chars[j] == ':' || chars[j] == ';')?;
    if chars[colon] != ':' {
        return None;
    }
    let semi = (colon + 1..chars.len()).find(|&j| chars[j] == ';')?;
    Some((
        trim_spaces(&chars[start..colon]),
        trim_spaces(&chars[colon + 1..semi]),
        semi + 1,
    ))
}

/// Trims leading and trailing `' '` only, as the reference's branch copy does.
fn trim_spaces(arm: &[char]) -> &[char] {
    let start = arm.iter().position(|&c| c != ' ').unwrap_or(arm.len());
    let end = arm.iter().rposition(|&c| c != ' ').map_or(start, |p| p + 1);
    &arm[start..end]
}

/// The self player as a macro [`Subject`], once it is streamed and its name is known.
pub(crate) fn player_identity(
    self_q: &Query<(&ObjectStore, &Guid), With<SelfPlayer>>,
    names: &NameCache,
    commands: &NetCommands,
) -> Option<Subject> {
    let (store, guid) = self_q.iter().next()?;
    Some(Subject::player(
        names.resolve(guid.0, commands)?.to_string(),
        (
            store.0.unit_race().unwrap_or(0),
            store.0.unit_class().unwrap_or(0),
            store.0.unit_gender().unwrap_or(0),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::{substitute, substitute_checked, Found, MacroContext, Subject};
    use crate::game_world::world_state::WorldStates;

    /// Race 4, class 5: both real rows.
    fn subject(gender: u8) -> Subject {
        Subject::player("Thrall".into(), (4, 5, gender))
    }

    fn expand(text: &str, subject: Option<&Subject>) -> String {
        substitute(
            text,
            &MacroContext {
                subject,
                states: &WorldStates::default(),
                achievement: None,
            },
        )
    }

    #[test]
    fn the_return_flag_reports_whether_any_token_failed() {
        let s = subject(0);
        let states = WorldStates::default();
        let ctx = |subject| MacroContext {
            subject,
            states: &states,
            achievement: None,
        };

        assert_eq!(
            substitute_checked("plain text", &ctx(None)),
            ("plain text".to_string(), true)
        );
        assert_eq!(
            substitute_checked("hi $N", &ctx(Some(&s))),
            ("hi Thrall".to_string(), true)
        );
        assert_eq!(
            substitute_checked("hi $N", &ctx(None)),
            ("hi $N".to_string(), false)
        );
        // Outside the set: fails even with a subject.
        assert_eq!(
            substitute_checked("hi $X", &ctx(Some(&s))),
            ("hi $X".to_string(), false)
        );
        // One failure anywhere poisons the flag, though the rest still expands.
        assert_eq!(
            substitute_checked("$N and $X", &ctx(Some(&s))),
            ("Thrall and $X".to_string(), false)
        );
    }

    #[test]
    fn name_and_newline() {
        let s = subject(0);
        assert_eq!(expand("Greetings $N", Some(&s)), "Greetings Thrall");
        assert_eq!(expand("Greetings $n", Some(&s)), "Greetings Thrall");
        assert_eq!(expand("Hail,$Bfriend", Some(&s)), "Hail,\nfriend");
    }

    #[test]
    fn race_and_class_follow_the_token_case() {
        let s = subject(0);
        assert_eq!(expand("A $C of $R", Some(&s)), "A Priest of Night Elf");
        assert_eq!(expand("a $c of $r", Some(&s)), "a priest of night elf");
        // 10 is the id 3.3.5a's ChrClasses leaves unused: no row, so the token fails.
        let unknown = Subject::player("Thrall".into(), (4, 10, 0));
        assert_eq!(expand("[$C $R]", Some(&unknown)), "[$C Night Elf]");
    }

    /// `text` and whether every token had something to read, per token.
    fn each_token(subject: &Subject) -> [(String, bool); 9] {
        let states = WorldStates::default();
        let ctx = MacroContext {
            subject: Some(subject),
            states: &states,
            achievement: None,
        };
        [
            "$n", "$N", "$r", "$R", "$c", "$C", "$ga:b;", "$Ga:b;", "$ta:b;",
        ]
        .map(|token| substitute_checked(token, &ctx))
    }

    fn read(words: [&str; 9]) -> [(String, bool); 9] {
        words.map(|w| (w.to_string(), !w.starts_with('$')))
    }

    /// A player in view and one off its record are read alike (`0x579590`).
    #[test]
    fn every_token_reads_a_player_unit_or_record() {
        assert_eq!(
            each_token(&subject(1)),
            read([
                "Thrall",
                "Thrall",
                "night elf",
                "Night Elf",
                "priest",
                "Priest",
                "b",
                "b",
                "b"
            ])
        );
    }

    /// `$R`/`$C` off a unit that is no player are its name, in its own case (`0x72aa93`).
    #[test]
    fn every_token_reads_a_creature_in_view() {
        let kobold = Subject {
            sent_name: None,
            found: Some(Found::Creature {
                name: "Kobold".into(),
                gender: 0,
            }),
        };
        assert_eq!(
            each_token(&kobold),
            read(["Kobold", "Kobold", "Kobold", "Kobold", "Kobold", "Kobold", "a", "a", "a"])
        );
    }

    #[test]
    fn a_sent_name_alone_answers_only_the_name_token() {
        let sent = Subject {
            sent_name: Some("Kobold".into()),
            found: None,
        };
        assert_eq!(
            each_token(&sent),
            read(["Kobold", "Kobold", "$r", "$R", "$c", "$C", "$ga:b;", "$Ga:b;", "$ta:b;"])
        );
    }

    #[test]
    fn with_nothing_to_read_every_token_fails() {
        let nothing = Subject {
            sent_name: None,
            found: None,
        };
        assert_eq!(
            each_token(&nothing),
            read(["$n", "$N", "$r", "$R", "$c", "$C", "$ga:b;", "$Ga:b;", "$ta:b;"])
        );
    }

    /// The sent name comes before the unit's or record's (`0x579007`).
    #[test]
    fn the_sent_name_comes_first_and_a_traitless_record_only_names() {
        let ann = Subject {
            sent_name: Some("Sent".into()),
            found: Some(Found::Player {
                name: "Ann".into(),
                traits: None,
            }),
        };
        assert_eq!(expand("$N $r $Ga:b;", Some(&ann)), "Sent $r $Ga:b;");
    }

    #[test]
    fn gender_branches_on_zero() {
        assert_eq!(
            expand("Well met, $Glad:lass;.", Some(&subject(0))),
            "Well met, lad."
        );
        assert_eq!(
            expand("Well met, $Glad:lass;.", Some(&subject(1))),
            "Well met, lass."
        );
        assert_eq!(expand("$Glad:lass;", Some(&subject(2))), "lass");
        assert_eq!(
            expand("Well met, $G lad : lass ;.", Some(&subject(1))),
            "Well met, lass."
        );
        assert_eq!(expand("$tLad:Lass;", Some(&subject(0))), "Lad");
    }

    #[test]
    fn malformed_branch_drops_the_marker_not_the_text() {
        let s = subject(0);
        assert_eq!(expand("Broken $Gbranch", Some(&s)), "Broken branch");
        assert_eq!(expand("$G male female;", Some(&s)), "male female;");
        assert_eq!(expand("$G male:female", Some(&s)), "male:female");
    }

    #[test]
    fn world_state_tokens_read_an_empty_table() {
        let s = subject(0);
        assert_eq!(expand("$2077w gathered", Some(&s)), "0 gathered");
        assert_eq!(expand("$2077e gathered", Some(&s)), "0 gathered");
        // A bare `$w` is key 0.
        assert_eq!(expand("$w", Some(&s)), "0");
    }

    #[test]
    fn world_state_tokens_render_received_values() {
        let s = subject(0);
        let mut states = WorldStates::default();
        states.write(&[
            (2077, 12),
            (2077u32.wrapping_neg(), 3),
            (2264, -5i32 as u32),
        ]);
        let filled = |text: &str| {
            substitute(
                text,
                &MacroContext {
                    subject: Some(&s),
                    states: &states,
                    achievement: None,
                },
            )
        };
        assert_eq!(filled("$2077w gathered"), "12 gathered");
        assert_eq!(filled("$2077e gathered"), "3 gathered");
        assert_eq!(filled("$2264w"), "-5", "rendered %d, not %u");
        assert_eq!(filled("$9999w"), "0", "an id the zone never sent");
        // `W` and `w` are one token.
        assert_eq!(filled("$2077W"), "12");
    }

    #[test]
    fn unaccepted_tokens_keep_the_dollar() {
        let s = subject(0);
        assert_eq!(expand("A $X here", Some(&s)), "A $X here");
        assert_eq!(expand("A $5X here", Some(&s)), "A $X here");
        assert_eq!(expand("Cost: 5$", Some(&s)), "Cost: 5$");
    }

    #[test]
    fn no_subject_leaves_the_text_literal() {
        assert_eq!(expand("Greetings $N", None), "Greetings $N");
        assert_eq!(expand("$Glad:lass; $C", None), "$Glad:lass; $C");
        assert_eq!(expand("Hail,$Bfriend $w", None), "Hail,\nfriend 0");
    }
}
