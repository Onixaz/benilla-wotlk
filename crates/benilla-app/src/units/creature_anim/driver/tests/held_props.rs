//! A held prop's state kit against the unit's weapons and casts (`SpellVisual` flag 0x8).

use super::*;
use crate::units::creature_anim::sheath::VisualSheath;
use crate::units::creature_anim::spell_visual::held_prop::{gate_held_props, HandProps};
use crate::units::creature_anim::{AnimKitEffects, SpellKitFx};
use benilla_formats::{SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages};
use std::collections::HashMap;

const MUG: u32 = 42533;
const TORCH: u32 = 45275;
/// Its kit names no anim, so it holds no pose over an emote.
const BROOM: u32 = 43158;
const EFFECT: u32 = 417;
const STUN: u16 = 14;

/// A unit under an aura whose state kit puts an item in its left hand, on a row with `flags`.
fn drinker(flags: u32, sheath_byte: u8) -> (App, Entity) {
    let mut app = app();
    aura_kit_messages(&mut app);
    app.init_resource::<HandProps>();
    app.add_systems(Update, gate_held_props.after(drive_animations));
    let row = |state| VisualStages {
        state,
        flags,
        ..Default::default()
    };
    let kit = |id| VisualKit {
        id,
        anim_id: Some(STUN),
        weapon_effects: [None, Some(EFFECT)],
        ..Default::default()
    };
    let still = VisualKit {
        anim_id: None,
        ..kit(3)
    };
    app.insert_resource(crate::units::creature_anim::SpellVisuals(
        SpellVisualCatalog::from_tables_with_paths(
            HashMap::from([(1, row(1)), (2, row(2)), (3, row(3))]),
            HashMap::from([(1, kit(1)), (2, kit(2)), (3, still)]),
            HashMap::from([(EFFECT, "mug.mdx".to_string())]),
        ),
    ));
    let spell = |visual| SpellDisplay {
        visual,
        ..Default::default()
    };
    app.insert_resource(crate::windows::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (MUG, spell(1)),
            (TORCH, spell(2)),
            (BROOM, spell(3)),
        ])),
        ..crate::windows::action::Spells::empty_for_tests()
    });
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    set_byte(&mut app, unit, sheath_byte);
    (app, unit)
}

fn set_byte(app: &mut App, unit: Entity, sheath_byte: u8) {
    use benilla_protocol::field::{FIELD_UNIT_BYTES_2, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH};
    let store = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
        (FIELD_UNIT_HEALTH, 100),
        (FIELD_UNIT_MAXHEALTH, 100),
        (FIELD_UNIT_BYTES_2, u32::from(sheath_byte)),
    ]));
    app.world_mut().entity_mut(unit).insert(store);
}

fn auras(app: &mut App, unit: Entity, spells: &[u32]) {
    crate::units::unit_auras::set_auras_for_test(app.world_mut(), unit, spells);
}

/// Runs `frames` frames and returns each prop's model edges: `true` put up, `false` cleared.
fn edges(app: &mut App, frames: usize) -> Vec<(u32, bool)> {
    let mut seen = Vec::new();
    for _ in 0..frames {
        app.update();
        for fx in app
            .world_mut()
            .resource_mut::<Messages<SpellKitFx>>()
            .drain()
        {
            match fx {
                SpellKitFx::Begin { spell_id, .. } => seen.push((spell_id, true)),
                SpellKitFx::Reap {
                    spell_id,
                    class: crate::units::creature_anim::FxClass::AuraState,
                    ..
                } => seen.push((spell_id, false)),
                _ => {}
            }
        }
    }
    seen
}

fn holds_kit_anim(app: &App, unit: Entity) -> bool {
    app.world()
        .get::<AnimKitEffects>(unit)
        .is_some_and(|e| !e.0.is_empty())
}

#[test]
fn a_drawn_weapon_clears_the_prop_and_stowing_brings_it_back_without_its_anim() {
    let (mut app, unit) = drinker(0x8, 0);
    auras(&mut app, unit, &[MUG]);
    assert_eq!(edges(&mut app, 3), [(MUG, true)]);
    assert!(holds_kit_anim(&app, unit));

    set_byte(&mut app, unit, 1);
    assert_eq!(edges(&mut app, 3), [(MUG, false)]);
    assert!(!holds_kit_anim(&app, unit));

    set_byte(&mut app, unit, 0);
    assert_eq!(edges(&mut app, 3), [(MUG, true)]);
    assert!(!holds_kit_anim(&app, unit), "replayed without its anim");
}

/// The setter commits a stow at the press; the prop waits for the weapon to reach the body.
#[test]
fn the_prop_waits_for_a_stow_to_move_the_weapon() {
    let (mut app, unit) = drinker(0x8, 0);
    auras(&mut app, unit, &[MUG]);
    edges(&mut app, 3);
    set_byte(&mut app, unit, 1);
    edges(&mut app, 3);
    app.world_mut()
        .entity_mut(unit)
        .insert(VisualSheath([1, 0]));
    set_byte(&mut app, unit, 0);
    assert_eq!(edges(&mut app, 3), []);
    app.world_mut().entity_mut(unit).remove::<VisualSheath>();
    assert_eq!(edges(&mut app, 1), [(MUG, true)], "back in the same frame");
}

#[test]
fn a_held_cast_clears_the_prop_and_its_end_brings_it_back() {
    let (mut app, unit) = drinker(0x8, 0);
    auras(&mut app, unit, &[MUG]);
    edges(&mut app, 3);
    starts(
        &mut app,
        unit,
        CastHold {
            anim_id: STUN,
            spell_id: 133,
            ranged: false,
            start_anim: None,
            seq: 1,
            play: Default::default(),
        },
    );
    assert_eq!(edges(&mut app, 3), [(MUG, false)]);
    app.world_mut().entity_mut(unit).remove::<CastHold>();
    assert_eq!(edges(&mut app, 3), [(MUG, true)]);
}

/// The server byte draws a unit that streams in; the kit's own stow does not keep the prop up.
#[test]
fn a_unit_that_comes_into_view_drawn_shows_no_prop_until_it_stows() {
    let (mut app, unit) = drinker(0x8, 1);
    auras(&mut app, unit, &[MUG]);
    let seen = edges(&mut app, 6);
    assert_eq!(seen.last(), Some(&(MUG, false)), "{seen:?}");
    assert_eq!(edges(&mut app, 3), [], "it stays down");
    set_byte(&mut app, unit, 0);
    assert_eq!(edges(&mut app, 3), [(MUG, true)]);
}

/// A prop applied while the weapon is out goes at once, and only the first slot's comes back.
#[test]
fn two_props_clear_together_and_the_first_slot_comes_back() {
    let (mut app, unit) = drinker(0x8, 0);
    auras(&mut app, unit, &[MUG]);
    edges(&mut app, 3);
    let held = |app: &mut App| {
        app.world_mut().entity_mut(unit).insert(CastHold {
            anim_id: STUN,
            spell_id: 133,
            ranged: false,
            start_anim: None,
            seq: 1,
            play: Default::default(),
        });
    };
    held(&mut app);
    assert_eq!(edges(&mut app, 2), [(MUG, false)]);
    auras(&mut app, unit, &[MUG, TORCH]);
    assert_eq!(edges(&mut app, 2), [(TORCH, true), (TORCH, false)]);
    app.world_mut().entity_mut(unit).remove::<CastHold>();
    assert_eq!(edges(&mut app, 3), [(MUG, true)]);
}

#[test]
fn a_row_without_the_flag_keeps_its_prop_drawn_or_casting() {
    let (mut app, unit) = drinker(0, 0);
    auras(&mut app, unit, &[MUG]);
    assert_eq!(edges(&mut app, 3), [(MUG, true)]);
    set_byte(&mut app, unit, 1);
    assert_eq!(edges(&mut app, 3), []);
    set_byte(&mut app, unit, 0);
    assert_eq!(edges(&mut app, 3), []);
}

/// The third condition: a clip whose WeaponFlags stow takes the prop until a reconcile gets
/// through.
#[test]
fn a_stowing_clip_clears_the_prop_until_it_ends() {
    const EMOTE: u16 = 132;
    let (mut app, unit) = drinker(0x8, 0);
    let row = |weapon_flags| benilla_formats::AnimEntry {
        weapon_flags,
        fallback: 0,
        flags: 0,
        behavior: 0,
        tier: 0,
    };
    app.insert_resource(AnimData(benilla_formats::AnimDataCatalog::from_rows([
        (0, row(0)),
        (EMOTE, row(4)),
    ])));
    auras(&mut app, unit, &[BROOM]);
    edges(&mut app, 3);
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: EMOTE,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    assert_eq!(edges(&mut app, 2), [(BROOM, false)]);
    let mut seen = Vec::new();
    for _ in 0..8 {
        advance(&mut app, 2000);
        seen.extend(edges(&mut app, 1));
    }
    assert_eq!(seen, [(BROOM, true)]);
}
