//! `StringLookups.dbc`: path strings the client looks up by a fixed row id (`0x634910`). Build
//! 12340 reads one row, the folder every item and mail package icon is joined to.

use anyhow::{Context, Result};
use benilla_dbc::Schema;

use crate::dbc::{id_name_schema, parse, str_at, u32_at};
use crate::Chain;

const STRING_LOOKUPS: &str = "DBFilesClient\\StringLookups.dbc";

/// The row holding the inventory icon folder.
const INVENTORY_ICON_FOLDER: u32 = 3;

/// `ID`, `String`.
pub(crate) fn schema() -> Schema {
    id_name_schema("StringLookups", 1, 2)
}

/// The inventory icon folder, joined to an icon's basename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IconFolder(pub(crate) String);

impl IconFolder {
    /// `icon` in the folder, a separator between them unless the folder is empty (`0x5a85e0`).
    pub(crate) fn join(&self, icon: &str) -> String {
        let separator = if self.0.is_empty() { "" } else { "\\" };
        format!("{}{separator}{icon}", self.0)
    }
}

/// The inventory icon folder off the patch chain. A missing row is an error, since the reference
/// reads the string with no check; an empty one is the empty folder.
pub(crate) fn load_icon_folder(chain: &mut Chain) -> Result<IconFolder> {
    let bytes = chain
        .read_file(STRING_LOOKUPS)
        .with_context(|| format!("reading {STRING_LOOKUPS}"))?;
    let rs = parse(&bytes, schema(), "StringLookups")?;
    rs.records()
        .iter()
        .find(|r| u32_at(r, 0) == Some(INVENTORY_ICON_FOLDER))
        .map(|r| IconFolder(str_at(&rs, r, 1).unwrap_or_default()))
        .with_context(|| format!("{STRING_LOOKUPS} has no row {INVENTORY_ICON_FOLDER}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_joins_its_folder_with_a_separator_only_when_there_is_one() {
        let folder = IconFolder("Interface\\Icons".into());
        assert_eq!(folder.join("INV_Box_04"), "Interface\\Icons\\INV_Box_04");
        assert_eq!(IconFolder(String::new()).join("INV_Box_04"), "INV_Box_04");
    }

    #[test]
    fn the_shipped_folder_is_the_interface_icons_one() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let folder = load_icon_folder(&mut chain).expect("StringLookups.dbc");
        assert!(
            folder.0.eq_ignore_ascii_case("Interface\\Icons"),
            "{folder:?}"
        );
    }
}
