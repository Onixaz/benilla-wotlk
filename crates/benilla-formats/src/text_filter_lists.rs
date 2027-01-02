//! `ChatProfanity.dbc` and `SpamMessages.dbc`, the lists behind `profanityFilter` and `spamFilter`:
//! an id and a plain-string pattern, and for the profanity table the locale its row is for. The
//! reference compiles its rows once at startup and skips one that fails, which no shipped row does;
//! `benilla_app::ui_host::text_filter` compiles and applies them.

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::chain::Chain;
use crate::dbc::{parse, str_at, u32_at};

const CHAT_PROFANITY: &str = "DBFilesClient\\ChatProfanity.dbc";
const SPAM_MESSAGES: &str = "DBFilesClient\\SpamMessages.dbc";

/// One row: its id, which a failed compile names as the reference's error does, and its raw
/// PCRE pattern.
#[derive(Clone, Debug)]
pub struct FilterPattern {
    pub id: u32,
    pub pattern: String,
}

/// The locale column of a `ChatProfanity` row that every client keeps (`0x7e2468`).
const ANY_LOCALE: u32 = u32::MAX;

/// `ID` and `Pattern`, then any trailing columns of a `fields`-wide row.
fn schema(name: &str, fields: usize) -> Schema {
    let mut s = Schema::new(name);
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new("Pattern", FieldType::String));
    for i in 2..fields {
        s.add_field(SchemaField::new(format!("Column{i}"), FieldType::UInt32));
    }
    s.set_key_field("ID");
    s
}

pub(crate) fn chat_profanity_schema() -> Schema {
    schema(
        "ChatProfanity",
        crate::dbc_layout::LAYOUTS.chat_profanity.fields,
    )
}

/// `SpamMessages.dbc`: two fields.
pub(crate) fn spam_messages_schema() -> Schema {
    schema("SpamMessages", 2)
}

/// A table's patterns, all of them or, with a `locale`, that locale's.
fn load(
    chain: &mut Chain,
    path: &str,
    schema: Schema,
    locale: Option<usize>,
) -> Result<Vec<FilterPattern>> {
    let name = schema.name.clone();
    let bytes = chain
        .read_file(path)
        .with_context(|| format!("reading {name}.dbc"))?;
    let rs = parse(&bytes, schema, &name)?;
    let mut out = Vec::with_capacity(rs.records().len());
    for r in rs.records() {
        // File order is the list order, which masking depends on: patterns apply in list order,
        // not text order. Never sort.
        let (Some(id), Some(pattern)) = (u32_at(r, 0), str_at(&rs, r, 1)) else {
            continue;
        };
        if pattern.is_empty() {
            continue;
        }
        // The third column names the locale a row is for (`0x7e2460`-`0x7e246b`).
        if let Some(locale) = locale {
            let row = u32_at(r, 2).unwrap_or(ANY_LOCALE);
            if row != ANY_LOCALE && row as usize != locale {
                continue;
            }
        }
        out.push(FilterPattern { id, pattern });
    }
    Ok(out)
}

/// `ChatProfanity.dbc`, the masker's list for a client of `locale` (a DBC string slot), in file
/// order. The reference builds one list for each of the nine and masks with the running client's
/// (`0x50a501`).
pub fn load_chat_profanity(chain: &mut Chain, locale: usize) -> Result<Vec<FilterPattern>> {
    load(chain, CHAT_PROFANITY, chat_profanity_schema(), Some(locale))
}

/// `SpamMessages.dbc`, the spam predicate's list, in file order. The reference then scans a second
/// list the server can push (SMSG `0x332`); vmangos never sends one.
pub fn load_spam_messages(chain: &mut Chain) -> Result<Vec<FilterPattern>> {
    load(chain, SPAM_MESSAGES, spam_messages_schema(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each client's own rows and the eight every client keeps, off the patched archives.
    #[test]
    fn a_client_keeps_its_own_languages_words_and_the_shared_ones() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let mut words = |locale| -> Vec<String> {
            let rows = load_chat_profanity(&mut chain, locale).expect("load ChatProfanity");
            rows.into_iter().map(|p| p.pattern).collect()
        };

        let en_us = words(0);
        assert_eq!(en_us.len(), 305, "297 for enUS, 8 for every client");
        assert!(en_us.iter().any(|p| p == r"\<twat\>"));
        let gm = r"\<gm\>";
        assert!(!en_us.iter().any(|p| p == gm), "zhCN's word, not enUS's");
        assert!(words(4).iter().any(|p| p == gm));

        // The table's 5222 rows: 5214 for one client each, 8 for all nine.
        let kept: usize = (0..9).map(|locale| words(locale).len()).sum();
        assert_eq!(kept, 5214 + 8 * 9);

        let spam = load_spam_messages(&mut chain).expect("load SpamMessages");
        assert_eq!(spam.len(), 133);
    }
}
