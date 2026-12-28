//! `MailTemplate.dbc`: the subject and body of a mail the server sends as a template id. The list
//! handler takes the subject from it (`0x572177`), `GetInboxText` the body (`0x570bd0`).

use std::collections::HashMap;

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{parse, str_at, u32_at};
use crate::Chain;

const MAIL_TEMPLATE: &str = "DBFilesClient\\MailTemplate.dbc";

const FIELDS: usize = 35;
const SUBJECT: usize = 1;
const BODY: usize = 18;

/// One `MailTemplate.dbc` row, its strings in the client's locale.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailTemplate {
    pub subject: String,
    /// The body with its `$` tokens unexpanded.
    pub body: String,
}

/// `ID`, `Subject` and `Body`, each over sixteen locales and a mask.
pub(crate) fn schema() -> Schema {
    let mut s = Schema::new("MailTemplate");
    for i in 0..FIELDS {
        let (name, ty) = match i {
            0 => ("ID".to_string(), FieldType::UInt32),
            SUBJECT => ("Subject".to_string(), FieldType::String),
            BODY => ("Body".to_string(), FieldType::String),
            _ => (format!("c{i}"), FieldType::UInt32),
        };
        s.add_field(SchemaField::new(name, ty));
    }
    s
}

/// Every mail template off the patch chain, by id.
pub fn load_mail_templates(chain: &mut Chain) -> Result<HashMap<u32, MailTemplate>> {
    let bytes = chain
        .read_file(MAIL_TEMPLATE)
        .with_context(|| format!("reading {MAIL_TEMPLATE}"))?;
    let rs = parse(&bytes, schema(), "MailTemplate")?;
    Ok(rs
        .records()
        .iter()
        .filter_map(|r| {
            let template = MailTemplate {
                subject: str_at(&rs, r, SUBJECT).unwrap_or_default(),
                body: str_at(&rs, r, BODY).unwrap_or_default(),
            };
            Some((u32_at(r, 0)?, template))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_templates_carry_a_subject_and_a_body() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let rows = load_mail_templates(&mut chain).expect("MailTemplate.dbc");
        assert!(
            rows.values()
                .any(|t| !t.subject.is_empty() && t.body.contains('$')),
            "no template of {} has a subject and a token in its body",
            rows.len()
        );
    }
}
