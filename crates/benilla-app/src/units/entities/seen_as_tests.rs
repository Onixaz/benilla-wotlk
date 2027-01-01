use std::collections::HashMap;

use benilla_formats::{FactionCatalog, FactionTemplate, SpellDisplay};
use benilla_protocol::field::{
    FIELD_OBJECT_ENTRY, FIELD_UNIT_BYTES_0, FIELD_UNIT_DISPLAYID, FIELD_UNIT_FACTIONTEMPLATE,
    FIELD_UNIT_NATIVEDISPLAYID,
};
use benilla_protocol::ObjectFields;
use crossbeam_channel::{Receiver, TryRecvError};

use super::super::live_display::{refresh_live_display, AppliedDisplay, DisplaySwapped};
use super::super::VisualAttached;
use super::*;
use crate::units::names::CreatureRecord;
use benilla_session::net::ClientCommand;

/// The body every unit here shows, and the creature's only display.
const NATIVE: u32 = 49;
const CREATURE: u32 = 15_880;
const ENTRY: u32 = 23_697;
/// The aura's spell and its target impact kit.
const GOGGLES: u32 = 42_156;
const KIT: u32 = 130;
/// Faction templates: ours, and one hostile to us.
const OURS: u32 = 1;
const ENEMY: u32 = 2;

fn goggles(misc_b: i32) -> SpellDisplay {
    SpellDisplay {
        effect_apply_aura: [0, SPELL_AURA_CREATURE_VISION, 0],
        effect_misc_value: [0, ENTRY as i32, 0],
        effect_misc_value_b: [0, misc_b, 0],
        ..SpellDisplay::default()
    }
}

fn factions() -> Factions {
    let template = |faction, group_mask, friend_group_mask, enemy_group_mask| FactionTemplate {
        faction,
        group_mask,
        friend_group_mask,
        enemy_group_mask,
        enemies: [0; 4],
        friends: [0; 4],
    };
    Factions::from_catalog(FactionCatalog::from_rows(
        HashMap::from([
            (OURS, template(1, 3, 2, 12)),
            (ENEMY, template(2, 12, 8, 3)),
        ]),
        HashMap::new(),
    ))
}

fn record(display_id: u32) -> CreatureRecord {
    CreatureRecord {
        name: "Gnome".into(),
        creature_type: 7,
        display_id,
        ..Default::default()
    }
}

/// A world with our aura's systems and the display swap after them, and the queries it sends.
fn world() -> (App, Receiver<ClientCommand>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    app.insert_resource(NetCommands(tx))
        .init_resource::<NameCache>()
        .init_resource::<Reputations>()
        .init_resource::<CreatureVision>()
        .insert_resource(factions())
        .add_message::<DisplaySwapped>()
        .add_message::<VisionMoved>()
        .add_systems(Update, (update_seen_as, refresh_live_display).chain());
    (app, rx)
}

/// A world whose creature record is already in.
fn cached_world() -> App {
    let (mut app, _) = world();
    app.world_mut()
        .resource_mut::<NameCache>()
        .insert_creature(ENTRY, Some(record(CREATURE)));
    app
}

struct Body {
    kind: EntityKind,
    display: u32,
    faction: u32,
    race: u32,
    entry: u32,
}

const NPC: Body = Body {
    kind: EntityKind::Unit,
    display: NATIVE,
    faction: ENEMY,
    race: 1,
    entry: 0,
};
const PLAYER: Body = Body {
    kind: EntityKind::Player,
    ..NPC
};

fn spawn(app: &mut App, body: Body) -> Entity {
    let guid = app.world().entities().len().into();
    app.world_mut()
        .spawn((
            Guid(guid),
            NetEntity {
                kind: body.kind,
                display_id: Some(body.display),
                scale: 1.0,
            },
            ObjectStore(ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, body.entry),
                (FIELD_UNIT_BYTES_0, body.race),
                (FIELD_UNIT_FACTIONTEMPLATE, body.faction),
                (FIELD_UNIT_DISPLAYID, body.display),
                (FIELD_UNIT_NATIVEDISPLAYID, NATIVE),
            ])),
            AppliedDisplay(Some(body.display)),
            VisualAttached,
            Transform::IDENTITY,
        ))
        .id()
}

fn me(app: &mut App) -> Entity {
    let me = spawn(
        app,
        Body {
            faction: OURS,
            ..PLAYER
        },
    );
    app.world_mut().entity_mut(me).insert(SelfPlayer);
    me
}

fn aura(app: &mut App, misc_b: i32, removed: bool) {
    app.world_mut()
        .resource_mut::<CreatureVision>()
        .aura_moved(GOGGLES, &goggles(misc_b), removed);
}

/// One frame, then the rebuild a swap asks for, and the display the unit is drawn with.
fn drawn(app: &mut App, unit: Entity) -> u32 {
    app.update();
    let mut body = app.world_mut().entity_mut(unit);
    let display = body.get::<NetEntity>().unwrap().display_id.unwrap();
    body.insert((AppliedDisplay(Some(display)), VisualAttached));
    display
}

#[test]
fn a_humanoid_wears_the_creature_until_the_aura_ends() {
    let mut app = cached_world();
    me(&mut app);
    let npc = spawn(&mut app, NPC);
    assert_eq!(drawn(&mut app, npc), NATIVE);
    aura(&mut app, 0, false);
    assert_eq!(drawn(&mut app, npc), CREATURE);
    assert_eq!(drawn(&mut app, npc), CREATURE);
    aura(&mut app, 0, true);
    assert_eq!(drawn(&mut app, npc), NATIVE);
    assert!(app.world().get::<SeenAsCreature>(npc).is_none());
}

#[test]
fn a_unit_that_streams_in_during_the_aura_is_changed() {
    let mut app = cached_world();
    me(&mut app);
    aura(&mut app, 0, false);
    app.update();
    let npc = spawn(&mut app, NPC);
    assert_eq!(drawn(&mut app, npc), CREATURE);
}

#[test]
fn only_humanoids_are_changed() {
    let mut app = cached_world();
    me(&mut app);
    app.world_mut().resource_mut::<NameCache>().insert_creature(
        69,
        Some(CreatureRecord {
            creature_type: 1,
            ..record(1)
        }),
    );
    aura(&mut app, 0, false);
    let beast = spawn(&mut app, Body { entry: 69, ..NPC });
    let npc = spawn(&mut app, NPC);
    assert_eq!(drawn(&mut app, beast), NATIVE);
    assert_eq!(drawn(&mut app, npc), CREATURE);
}

#[test]
fn our_own_player_is_never_changed() {
    let mut app = cached_world();
    let me = me(&mut app);
    aura(&mut app, 0, false);
    assert_eq!(drawn(&mut app, me), NATIVE);
}

#[test]
fn misc_value_b_limits_the_change_to_players() {
    let mut app = cached_world();
    me(&mut app);
    let npc = spawn(&mut app, NPC);
    let enemy = spawn(&mut app, PLAYER);
    aura(&mut app, 1, false);
    assert_eq!(drawn(&mut app, npc), NATIVE, "a hostile NPC");
    assert_eq!(drawn(&mut app, enemy), CREATURE, "a hostile player");
    // Without the bit both are changed.
    aura(&mut app, 0, false);
    assert_eq!(drawn(&mut app, npc), CREATURE);
}

#[test]
fn misc_value_b_limits_the_change_to_players_we_are_hostile_to() {
    let mut app = cached_world();
    me(&mut app);
    let friend = spawn(
        &mut app,
        Body {
            faction: OURS,
            ..PLAYER
        },
    );
    aura(&mut app, 1, false);
    assert_eq!(drawn(&mut app, friend), NATIVE);
    aura(&mut app, 0, false);
    assert_eq!(drawn(&mut app, friend), CREATURE);
    // A unit that stops passing takes its own body back (`0x72e378`).
    aura(&mut app, 1, false);
    assert_eq!(drawn(&mut app, friend), NATIVE);
}

/// The aura's start plays its kit on each unit it changes, and its end on every humanoid, the
/// players-only bit gone with it (`0x6d73bf`, `0x6d734b`).
#[test]
fn the_auras_start_and_end_play_its_kit_on_the_units_it_passes() {
    let mut app = cached_world();
    let visual = 9_571;
    let mut spells = crate::windows::action::Spells::empty_for_tests();
    let display = || SpellDisplay {
        visual,
        ..goggles(1)
    };
    spells.catalog =
        benilla_formats::SpellCatalog::from_displays(HashMap::from([(GOGGLES, display())]));
    let stages = benilla_formats::VisualStages {
        target_impact: KIT,
        ..Default::default()
    };
    app.insert_resource(spells)
        .insert_resource(SpellVisuals(
            benilla_formats::SpellVisualCatalog::from_tables(
                HashMap::from([(visual, stages)]),
                HashMap::new(),
            ),
        ))
        .init_resource::<PlaySeq>()
        .add_message::<KitPush>();
    me(&mut app);
    let npc = spawn(&mut app, NPC);
    let enemy = spawn(&mut app, PLAYER);
    let move_aura = |app: &mut App, removed| {
        let mut vision = app.world_mut().resource_mut::<CreatureVision>();
        let moved = vision.aura_moved(GOGGLES, &display(), removed).unwrap();
        app.world_mut().write_message(moved);
        app.update();
        let mut kits = app.world_mut().resource_mut::<Messages<KitPush>>();
        kits.drain()
            .map(|p| (p.entity, p.kit_id, p.stage))
            .collect::<Vec<_>>()
    };
    assert_eq!(move_aura(&mut app, false), [(enemy, KIT, 1)]);
    let mut ended = move_aura(&mut app, true);
    ended.sort();
    let mut humanoids = [(npc, KIT, 1), (enemy, KIT, 1)];
    humanoids.sort();
    assert_eq!(ended, humanoids);
    app.update();
    assert!(app.world().resource::<Messages<KitPush>>().is_empty());
}

#[test]
fn a_morphed_unit_keeps_its_form() {
    let mut app = cached_world();
    me(&mut app);
    let sheep = spawn(
        &mut app,
        Body {
            display: 856,
            ..NPC
        },
    );
    aura(&mut app, 0, false);
    assert_eq!(drawn(&mut app, sheep), 856);
    // The morph ends and the creature it was given all along shows.
    let mut store = app.world_mut().get_mut::<ObjectStore>(sheep).unwrap();
    store
        .0
        .merge(ObjectFields::from_pairs(&[(FIELD_UNIT_DISPLAYID, NATIVE)]));
    assert_eq!(drawn(&mut app, sheep), CREATURE);
}

#[test]
fn a_missing_record_is_asked_once_and_the_unit_waits_for_it() {
    let (mut app, sent) = world();
    me(&mut app);
    let npc = spawn(&mut app, NPC);
    aura(&mut app, 0, false);
    assert_eq!(drawn(&mut app, npc), NATIVE);
    assert_eq!(drawn(&mut app, npc), NATIVE);
    assert!(matches!(
        sent.try_recv(),
        Ok(ClientCommand::CreatureQuery { entry: ENTRY, .. })
    ));
    assert!(matches!(sent.try_recv(), Err(TryRecvError::Empty)));
    app.world_mut()
        .resource_mut::<NameCache>()
        .insert_creature(ENTRY, Some(record(CREATURE)));
    assert_eq!(drawn(&mut app, npc), CREATURE);
}

#[test]
fn the_pick_is_among_the_set_displays() {
    assert_eq!(pick_display([10, 11, 0, 0], 0), Some(10));
    assert_eq!(pick_display([10, 11, 0, 0], 3), Some(11));
    assert_eq!(pick_display([10, 11, 12, 13], 6), Some(12));
    assert_eq!(pick_display([0; 4], 1), None);
}

#[test]
fn any_removal_clears_the_creature() {
    let mut vision = CreatureVision::default();
    vision.aura_moved(GOGGLES, &goggles(0), false);
    vision.aura_moved(GOGGLES, &goggles(1), false);
    assert_eq!(
        vision,
        CreatureVision {
            entry: ENTRY,
            players_only: true
        }
    );
    vision.aura_moved(GOGGLES, &goggles(0), true);
    assert_eq!(vision, CreatureVision::default());
    // Another spell's auras move nothing.
    vision.aura_moved(GOGGLES, &goggles(0), false);
    vision.aura_moved(GOGGLES, &SpellDisplay::default(), true);
    assert_eq!(vision.entry, ENTRY);
}

/// The five shipped spells of the type, their creatures and the players-only bit.
#[test]
fn the_shipped_spells_name_their_creatures() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
    for (spell, players_only) in [
        (42_156, false),
        (43_944, false),
        (59_843, false),
        (64_464, false),
        (61_931, true),
    ] {
        let mut vision = CreatureVision::default();
        vision.aura_moved(spell, catalog.get(spell).expect("the spell"), false);
        assert_ne!(vision.entry, 0, "spell {spell}");
        assert_eq!(vision.players_only, players_only, "spell {spell}");
    }
}
