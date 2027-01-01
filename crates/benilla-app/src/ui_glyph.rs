//! The glyphs: `GlyphProperties.dbc` and `GlyphSlot.dbc`, which the glyph verbs read at the call
//! with the player's glyph fields and the targeting cast's glyph effects; and the field watches'
//! events. 12340 registers the glyph watch (`0x6daa80`) on `PLAYER_FIELD_GLYPHS_1..6` and the
//! enabled-mask watch (`0x6dab80`) on `PLAYER_GLYPHS_ENABLED` (`0x6e58ea`, `0x6e591b`); each is
//! called from the values handler with the old value while the field already holds the new, and a
//! create block notifies nothing.

#[cfg(test)]
use benilla_ui::frames::glyph::{glyph_view, slot_view};
use bevy::prelude::*;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::{GlyphCatalog, SPELL_EFFECT_APPLY_GLYPH};

use benilla_ui::script::GlyphTargeting;

use crate::spell::targeting::{SpellTargeting, TargetingWants};

/// The glyph tables, absent when the client data failed to load.
#[derive(Resource)]
pub(crate) struct Glyphs {
    pub(crate) catalog: GlyphCatalog,
}

pub(crate) struct UiGlyphPlugin;

impl Plugin for UiGlyphPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, load_glyphs.after(AssetSet::Open));
    }
}

fn load_glyphs(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_glyph_catalog(&mut chain)
    };
    match loaded {
        Ok(catalog) => {
            info!("ui_glyph: {} glyph(s) in the catalog", catalog.len());
            commands.insert_resource(Glyphs { catalog });
        }
        Err(e) => warn!("ui_glyph: GlyphProperties.dbc failed to load — no glyphs: {e:#}"),
    }
}

/// Both tables whole, as a test view lends them.
#[cfg(test)]
pub(crate) fn catalog_view(
    catalog: &GlyphCatalog,
    spells: &benilla_formats::SpellCatalog,
) -> benilla_ui::script::GlyphCatalogView {
    benilla_ui::script::GlyphCatalogView {
        glyphs: catalog
            .glyphs()
            .filter_map(|g| Some((g.id, glyph_view(catalog, Some(spells), g.id)?)))
            .collect(),
        slots: catalog
            .slots()
            .filter_map(|s| Some((s.id, slot_view(catalog, s.id)?)))
            .collect(),
    }
}

/// The targeting cast's effect-74 glyphs (`0x5b74ab`), `None` without a cast or its `Spell.dbc` row.
pub(crate) fn targeting_of(
    targeting: &SpellTargeting,
    spells: &benilla_formats::SpellCatalog,
) -> Option<GlyphTargeting> {
    let def = spells.get(targeting.spell()?)?;
    let mut glyphs = [None; 3];
    for (slot, (&effect, &misc)) in glyphs
        .iter_mut()
        .zip(def.effects.iter().zip(&def.effect_misc_value))
    {
        *slot = (effect == SPELL_EFFECT_APPLY_GLYPH).then_some(misc as u32);
    }
    Some(GlyphTargeting {
        glyphs,
        wants_socket: targeting.wants(TargetingWants::Glyph),
    })
}
