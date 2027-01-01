//! The trainer window's per-service laws: its icon, tooltip subject, group key and the getters'
//! answers the app resolves from `Spell.dbc` and the player.

use benilla_ui::frames::trainer::law::product_item;

use benilla_formats::SpellCatalog;

use crate::items::Items;
use crate::units::entities::ItemDisplays;
use benilla_session::net::NetCommands;

use benilla_ui::frames::trainer::TRAINER_TYPE_TRADESKILL;

/// `GetTrainerServiceIcon` (`0x595150`): at a tradeskill trainer the art of a recipe's product
/// through its `Item.dbc` display, else, with no `Item.dbc` row (`0x595213`), the spell's own icon.
pub(super) fn service_icon(
    wire_spell: u32,
    trainer_type: u32,
    spells: &SpellCatalog,
    icons: Option<&ItemDisplays>,
) -> Option<String> {
    let wire = spells.get(wire_spell)?;
    if trainer_type == TRAINER_TYPE_TRADESKILL {
        let product = product_item(wire_spell, spells)
            .and_then(|p| icons.and_then(|i| Some((i, i.item_dbc.get(&p)?))));
        if let Some((icons, row)) = product {
            return Some(icons.icon(row.display));
        }
    }
    wire.icon.clone()
}

/// `GetTrainerServiceItemLink` (`0x596290`): a tradeskill recipe's cached product.
pub(super) fn service_item_link(
    wire_spell: u32,
    trainer_type: u32,
    spells: &SpellCatalog,
    items: &Items,
    commands: &NetCommands,
) -> Option<String> {
    if trainer_type != TRAINER_TYPE_TRADESKILL {
        return None;
    }
    let product = product_item(wire_spell, spells)?;
    let t = items.template(product, 0, commands)?;
    Some(benilla_ui::frames::items::item_link(
        product, &t.name, t.quality,
    ))
}
