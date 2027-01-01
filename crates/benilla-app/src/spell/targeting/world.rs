//! The world click's two commits, the legs of the click dispatcher. While targeting, the pick flags
//! come only from the word, so the word picks the leg:
//!
//! - terrain (the location bind): [`commit_ground_cast_on_click`]
//! - object (the selection set → the target bind), whose GameObject, unit or corpse arm the picked
//!   object's type chooses: [`commit_object_cast_on_click`]
//!
//! A location-only word yields pick flags 3, whose `& 0x7c == 0` disables the object pick, so an
//! AoE reticle clicks through a chest. The terrain and GameObject arms gate on nothing, not range,
//! validity or the lock: the server judges and its `SMSG_CAST_RESULT` is the refusal. The unit and
//! corpse arms run the target bind's relation and range checks ([`super::bind_target_unit`],
//! [`super::corpse::bind_target_corpse`]).

use bevy::prelude::*;

use crate::spell::cast_send::TargetedBind;
use crate::target::go_is_nearest;
#[cfg(test)]
use crate::target::{Hovered, HoveredObject};
use benilla_world::interact::WorldClick;

use super::TargetingWants;

/// The terrain leg: bind the press's ground point and send, with no range check and no error path,
/// then arm the pending cast and GCD and end the mode. No ground hit (sky) commits nothing and
/// keeps the mode. [`crate::target::click::select_on_click`] holds off while targeting, so the
/// click neither selects nor deselects.
///
/// Runs as its own press after `select_on_click`, which reads the mode this clears, its GCD reaching the frame's tick (`0x480410` before `0x495320`); a drop's terrain click goes to it first (`0x52737a` -> `0x80c340`).
pub(crate) fn commit_ground_cast_on_click(world: &mut World) {
    crate::ui_host::script_calls::press_step(world, ground_commit, ());
}

fn ground_commit(
    mut clicks: MessageReader<WorldClick>,
    mut drops: MessageReader<crate::target::WorldDropClick>,
    // The point the press ray hit (the reference's `+0x2e8`), read unchanged at the release.
    press: Res<crate::target::PressPick>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    mut ladder: crate::spell::CastLadder,
) {
    let occlusion = press.occlusion;
    let clicked = clicks.read().count() + drops.read().count() > 0;
    if !ladder.ground.active() || !clicked {
        // A click buffered while idle must not replay as a commit once the mode turns on.
        return;
    }
    // The location-wanted test: a word without it binds nothing and the mode stays.
    let held = ladder.ground.pending_for(TargetingWants::Location);
    let Some((spell_id, commit)) = held else {
        return;
    };
    // A boat's or zeppelin's deck binds its guid and the point in its frame (`0x80c38c`).
    let Some(at) = occlusion.ground_target() else {
        // Sky: the nothing leg, no commit, the mode stays.
        return;
    };
    // The location bind: SOURCE (`0x20`) first, then DEST (`0x40`). `None` cannot happen behind
    // `pending_for(Location)`; the `let else` fails closed.
    let held = ladder.ground.location_bind(at);
    let Some(bound) = held else {
        return;
    };
    debug!("ui_action: ground cast {spell_id} committed at {at:?} as {bound:?}");
    // The cast send: a thrown grenade commits as `CMSG_USE_ITEM` with the location block.
    ladder.commit_targeted(spell_id, commit, bound);
    // The commit's cast-bar edges, fired at its step (`0x80b556`).
    ladder.press.defer(&mut ui);
}

/// Whether a pending location cast takes this terrain click (`0x80c340`): its word wants a source or destination (`0x80c356`, `0x80c387`) under a ground point; else the item's drop runs (`0x52738e`).
pub(crate) fn location_cast_takes(
    ground: &super::SpellTargeting,
    occlusion: &crate::target::PickOcclusion,
) -> bool {
    ground.pending_for(TargetingWants::Location).is_some() && occlusion.ground_target().is_some()
}

/// The object leg. A left-click on an object goes to the selection set, whose first act while
/// targeting is the target bind and return, so the click never changes the player's target and
/// never reaches the GameObject's unselectable check.
///
/// The target bind picks its arm by the clicked object's typemask. The GameObject arm, when a word
/// in `0x4800` puts GameObjects in the pick and one is the nearest hit ([`go_is_nearest`]), writes
/// wire bit `TARGET_FLAG_GAMEOBJECT` (`0x800`), clears those `0x4800` word bits, parks the guid,
/// and the zero word lets it call the cast send, with no gate before the send, not range nor the
/// lock: the refusal is the server's `SMSG_CAST_RESULT`. The right-click path
/// ([`crate::target::click`]) does resolve the lock and can refuse locally. Otherwise the picked
/// unit goes to the unit arm ([`super::bind_target_unit`]) and the picked corpse to the corpse arm
/// ([`super::corpse::bind_target_corpse`]). A lock word has no unit bit, so it puts no unit in the
/// pick and the click reaches what stands behind one ([`super::pick`]).
///
/// Runs after `select_on_click`, as the terrain commit does, as a press of its own.
pub(crate) fn commit_object_cast_on_click(world: &mut World) {
    crate::ui_host::script_calls::press_step(world, object_commit, ());
}

fn object_commit(
    mut clicks: MessageReader<WorldClick>,
    // The press's pick: the object the gesture started on.
    press: Res<crate::target::PressPick>,
    checks: super::BindChecks,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    mut ladder: crate::spell::CastLadder,
) {
    let (hovered, hovered_object) = (press.hovered, press.object);
    let clicked = clicks.read().count() > 0;
    if !ladder.ground.active() || !clicked {
        // A click buffered while idle must not replay as a commit once the mode turns on.
        return;
    }
    // The object-wanted test: without it the pick holds no GameObject.
    if !(ladder.ground.wants(TargetingWants::GameObject)
        && go_is_nearest(&hovered, &hovered_object))
    {
        if let Some((entity, guid)) = hovered.target.zip(hovered.guid) {
            super::bind_target_unit(&mut ladder, &checks, entity, guid);
        } else if let Some((entity, guid)) = hovered.corpse.zip(hovered.corpse_guid) {
            super::corpse::bind_target_corpse(&mut ladder, &checks, entity, guid);
        }
        ladder.press.defer(&mut ui);
        return;
    }
    let Some(guid) = hovered_object.guid else {
        return;
    };
    bind_target_object(&mut ladder, guid);
    // The commit's cast-bar edges, fired at its step (`0x80b556`).
    ladder.press.defer(&mut ui);
}

/// The target bind's GameObject arm: a word in `0x4800` commits ungated, else stays up (`0x80c1a6`).
pub(super) fn bind_target_object(ladder: &mut crate::spell::CastLadder, guid: u64) {
    let held = ladder.ground.pending_for(TargetingWants::GameObject);
    let Some((spell_id, commit)) = held else {
        return;
    };
    debug!("ui_action: cast {spell_id} committed at gameobject {guid:#x}");
    // `CMSG_CAST_SPELL` mask `0x800` and the packed guid, or `CMSG_USE_ITEM` for a key.
    ladder.commit_targeted(spell_id, commit, TargetedBind::Object(guid));
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::coords::bevy_to_wow;
    use benilla_session::net::{ClientCommand, NetCommands};
    use bevy::ecs::system::SystemId;
    use crossbeam_channel::Receiver;

    const OPENING: u32 = 3365;
    const CHEST: u64 = 0xF110_000C_1F00_A3B2;
    /// An opener's lock word: `Targets 0x4000` plus implicit arm 23's `0x800`.
    const LOCK_WORD: u32 = 0x4800;

    /// The ladder's resources, the press latch and the click message; the packet's shape is
    /// tested in `benilla-protocol`.
    fn fixture() -> (World, Receiver<ClientCommand>, SystemId) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<crate::items::Items>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.insert_resource(benilla_session::net::Reputations::default());
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::windows::action::RefusalsSeen>();
        world.init_resource::<crate::windows::cast::PressEdges>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<super::super::SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        world.init_resource::<Messages<WorldClick>>();
        world.init_resource::<Messages<crate::target::WorldDropClick>>();
        // The commit legs read the press latch, not the live hover.
        world.init_resource::<crate::target::PressPick>();
        // Registered, not `run_system_once`: the reader drain is state across frames, and a fresh
        // system per call would start every read at cursor 0.
        let id = world.register_system(commit_object_cast_on_click);
        (world, rx, id)
    }

    /// Put a GameObject in the press latch at `distance`, nearer than any unit.
    fn hover_go(world: &mut World, distance: f32) {
        world.resource_mut::<crate::target::PressPick>().object = HoveredObject {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(CHEST),
            distance,
        };
    }

    fn click(world: &mut World, id: SystemId) {
        world
            .resource_mut::<Messages<WorldClick>>()
            .write(WorldClick);
        world.run_system(id).expect("the object commit runs");
    }

    /// The location bind: the standing word alone binds the point to SOURCE (`Targets 0x20`, spell
    /// 265) or DEST (`Targets 0x40`, Blizzard).
    #[test]
    fn the_terrain_click_binds_source_or_dest_by_the_standing_word() {
        const BLIZZARD: u32 = 10;
        const AREA_DEATH: u32 = 265;
        let commit = crate::spell::cast_send::CastCommit::Spell;

        let ground = |world: &mut World| {
            world.resource_mut::<crate::target::PressPick>().occlusion =
                crate::target::PickOcclusion {
                    distance: 5.0,
                    point: Some(Vec3::new(1.0, 2.0, 3.0)),
                    ..Default::default()
                };
        };
        let run = |world: &mut World, id: SystemId| {
            world
                .resource_mut::<Messages<WorldClick>>()
                .write(WorldClick);
            world.run_system(id).expect("the ground commit runs");
        };

        // DEST word: the dest opcode.
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(BLIZZARD, commit, 0x0040);
        ground(&mut world);
        run(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellAtDest {
                spell_id: BLIZZARD,
                ..
            })
        ));

        // SOURCE word: the source opcode, from the identical click.
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(AREA_DEATH, commit, 0x0020);
        ground(&mut world);
        run(&mut world, id);
        let sent = rx.try_recv().expect("a source word still commits");
        assert!(
            matches!(
                sent,
                ClientCommand::CastSpellAtSource {
                    spell_id: AREA_DEATH,
                    ..
                }
            ),
            "a 0x20 word binds the SOURCE slot, not the dest: {sent:?}"
        );
        assert!(
            !world.resource::<super::super::SpellTargeting>().active(),
            "and the commit clears the one word"
        );

        // Both bits: SOURCE wins. No 1.12 spell carries both; only the precedence is built.
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(AREA_DEATH, commit, 0x0060);
        ground(&mut world);
        run(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellAtSource { .. })
        ));
    }

    /// A click claimed for a held item's drop is a terrain click: the pending location cast takes it first and sends (`0x52737a` -> `0x80c340` -> `0x80ac90`).
    #[test]
    fn a_drop_claimed_click_commits_the_pending_location_cast() {
        const BLIZZARD: u32 = 10;
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world.resource_mut::<super::super::SpellTargeting>().enter(
            BLIZZARD,
            crate::spell::cast_send::CastCommit::Spell,
            0x0040,
        );
        world.resource_mut::<crate::target::PressPick>().occlusion = crate::target::PickOcclusion {
            distance: 5.0,
            point: Some(Vec3::new(1.0, 2.0, 3.0)),
            ..Default::default()
        };
        world
            .resource_mut::<Messages<crate::target::WorldDropClick>>()
            .write(crate::target::WorldDropClick);
        world.run_system(id).expect("the ground commit runs");
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellAtDest {
                spell_id: BLIZZARD,
                ..
            })
        ));
        assert!(!world.resource::<super::super::SpellTargeting>().active());
    }

    /// A click on a hull nearer than the world binds there; a boat's deck binds the boat's guid
    /// and the point in its frame (`0x80c38c`), any other GameObject the world point.
    #[test]
    fn a_click_on_a_deck_binds_the_boat_and_the_local_point() {
        const BLIZZARD: u32 = 10;
        const BOAT: u64 = 0x1FC0_0000_0000_0010;
        let commit = crate::spell::cast_send::CastCommit::Spell;
        let local = Vec3::new(1.0, 2.0, 3.0);
        let send = |object_ground| {
            let (mut world, rx, _) = fixture();
            let id = world.register_system(commit_ground_cast_on_click);
            world
                .resource_mut::<super::super::SpellTargeting>()
                .enter(BLIZZARD, commit, 0x0040);
            world.resource_mut::<crate::target::PressPick>().occlusion =
                crate::target::PickOcclusion {
                    distance: 50.0,
                    point: Some(Vec3::new(0.0, -10.0, 0.0)),
                    ray: None,
                    object_ground,
                };
            world
                .resource_mut::<Messages<WorldClick>>()
                .write(WorldClick);
            world.run_system(id).expect("the ground commit runs");
            match rx.try_recv() {
                Ok(ClientCommand::CastSpellAtDest { dest, .. }) => dest,
                other => panic!("a dest cast: {other:?}"),
            }
        };
        let on_deck = send(Some(crate::target::ObjectGround {
            point: Vec3::new(40.0, 5.0, 7.0),
            deck: Some((BOAT, local)),
        }));
        assert_eq!(on_deck.transport, BOAT);
        assert_eq!(on_deck.pos, bevy_to_wow(local));
        let on_hull = send(Some(crate::target::ObjectGround {
            point: Vec3::new(40.0, 5.0, 7.0),
            deck: None,
        }));
        assert_eq!(on_hull, bevy_to_wow(Vec3::new(40.0, 5.0, 7.0)).into());
        let on_ground = send(None);
        assert_eq!(on_ground, bevy_to_wow(Vec3::new(0.0, -10.0, 0.0)).into());
    }

    /// A cast as the pet (Freeze, `0x5d445a`) binds the same terrain click and leaves as
    /// `CMSG_PET_CAST_SPELL` with the pet's guid and the dest block (`0x80b315`).
    #[test]
    fn the_pets_ground_cast_commits_as_the_pet() {
        const FREEZE: u32 = 33395;
        const PET: u64 = 0xF130_0001_FE16_EC4F;
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world.resource_mut::<super::super::SpellTargeting>().enter(
            FREEZE,
            crate::spell::cast_send::CastCommit::Pet { caster: PET },
            0x0040,
        );
        world.resource_mut::<crate::target::PressPick>().occlusion = crate::target::PickOcclusion {
            distance: 5.0,
            point: Some(Vec3::new(1.0, 2.0, 3.0)),
            ..Default::default()
        };
        world
            .resource_mut::<Messages<WorldClick>>()
            .write(WorldClick);
        world.run_system(id).expect("the ground commit runs");
        let sent = rx.try_recv().expect("the pet's cast is sent");
        let ClientCommand::PetCastSpell {
            pet_guid,
            spell_id,
            target: benilla_protocol::messages::UseItemTarget::Dest(at),
            ..
        } = sent
        else {
            panic!("a pet cast at the click: {sent:?}");
        };
        assert_eq!((pet_guid, spell_id), (PET, FREEZE));
        assert_eq!(at, bevy_to_wow(Vec3::new(1.0, 2.0, 3.0)).into());
        assert!(rx.try_recv().is_err(), "nothing else: no CMSG_CAST_SPELL");
        assert!(!world.resource::<super::super::SpellTargeting>().active());
    }

    /// A lock word, a chest under the cursor, one click: the cast at the chest, the mode ended.
    #[test]
    fn a_click_on_a_hovered_gameobject_commits_the_lock_cast() {
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            OPENING,
            crate::spell::cast_send::CastCommit::Spell,
            LOCK_WORD,
        );
        hover_go(&mut world, 5.0);

        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellGameObject {
                spell_id: OPENING,
                go_guid: CHEST,
                ..
            })
        ));
        assert!(
            !world.resource::<super::super::SpellTargeting>().active(),
            "the commit clears the one word"
        );
    }

    /// A unit word waits for a valid unit click and sends that unit in the ordinary
    /// `TARGET_FLAG_UNIT` spell shape. An assist word does not bind a neutral unit.
    #[test]
    fn a_click_on_a_hovered_unit_commits_the_hand_cursor_cast() {
        const HEAL: u32 = 2050;
        const ALLY: u64 = 0xF130_0000_0000_0001;
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0002,
        );
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
                ..
            })
        ));
        assert!(
            !world.resource::<super::super::SpellTargeting>().active(),
            "the unit bind clears the hand cursor"
        );

        // With no faction catalog the target's reaction is neutral (3): an ASSIST word must stay
        // armed and send nothing, exactly as when that unit was selected before the cast.
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0100,
        );
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(
            rx.try_recv().is_err(),
            "a neutral unit must not receive the heal"
        );
        assert!(
            world.resource::<super::super::SpellTargeting>().active(),
            "an invalid unit click leaves the targeting word standing"
        );

        // A unit word puts no GameObject in the pick, so a chest nearer than the unit is no
        // obstacle: the unit arm still binds.
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0002,
        );
        hover_go(&mut world, 2.0);
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
                ..
            })
        ));
    }

    /// The target bind's range leg: a unit the relation checks accept but out of the spell's range
    /// raises "Out of range." and the cursor stays armed; a click in range commits. Row 5 is 0 to
    /// 30 yd, padded by both 1.5 combat reaches to 33.
    #[test]
    fn an_out_of_range_unit_click_raises_and_keeps_the_cursor() {
        use std::collections::HashMap;
        const HEAL: u32 = 2050;
        const ALLY: u64 = 0xF130_0000_0000_0001;
        let (mut world, rx, id) = fixture();
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([(
            HEAL,
            benilla_formats::SpellDisplay {
                range_index: 5,
                ..Default::default()
            },
        )]));
        spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(HashMap::from([(
            5,
            benilla_formats::SpellRange {
                min: 0.0,
                max: 30.0,
                friendly_min: 0.0,
                friendly_max: 30.0,
                flags: 0,
            },
        )]));
        world.insert_resource(spells);
        world.spawn((benilla_session::net::SelfPlayer, GlobalTransform::default()));
        let ally = world
            .spawn(GlobalTransform::from_translation(Vec3::new(40.0, 0.0, 0.0)))
            .id();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0002,
        );
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(ally),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };

        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "out of range sends nothing");
        assert_eq!(
            crate::windows::action::take_refusals(&mut world),
            vec![crate::windows::action::CastFail::local(HEAL, 0x59)],
            "\"Out of range.\""
        );
        assert!(
            world.resource::<super::super::SpellTargeting>().active(),
            "the cursor stays armed"
        );

        world
            .entity_mut(ally)
            .insert(GlobalTransform::from_translation(Vec3::new(10.0, 0.0, 0.0)));
        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
                ..
            })
        ));
        assert!(crate::windows::action::take_refusals(&mut world).is_empty());
        assert!(!world.resource::<super::super::SpellTargeting>().active());
    }

    /// The target bind's corpse arm from a world click on a released player's corpse: the ally bit
    /// on a friend's corpse commits with `0x8000` and the corpse guid, the enemy bit on a hostile
    /// one with `0x200`; bones, a hostile corpse under the ally bit and a word the bit does not
    /// empty wait silently; out of range raises "Out of range." and waits. An item's corpse cast
    /// (Goblin Jumper Cables) commits as `CMSG_USE_ITEM` with the same block.
    #[test]
    fn a_click_on_a_released_corpse_binds_the_corpse_arm() {
        use super::super::corpse_fixture as fx;
        use benilla_protocol::messages::{CorpseTarget, UseItemTarget};
        let commit = crate::spell::cast_send::CastCommit::Spell;

        let clicked = |word: u32,
                       commit: crate::spell::cast_send::CastCommit,
                       corpse: benilla_session::net::ObjectStore,
                       distance: f32| {
            let (mut world, rx, id) = fixture();
            world.insert_resource(fx::spells());
            world.insert_resource(fx::factions());
            world.spawn((
                benilla_session::net::SelfPlayer,
                GlobalTransform::default(),
                fx::caster(1.5),
            ));
            let body = world
                .spawn((
                    GlobalTransform::from_translation(Vec3::new(distance, 0.0, 0.0)),
                    corpse,
                ))
                .id();
            world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
                corpse: Some(body),
                corpse_guid: Some(fx::CORPSE),
                distance: 5.0,
                ..Hovered::default()
            };
            world.resource_mut::<super::super::SpellTargeting>().enter(
                fx::RESURRECTION,
                commit,
                word,
            );
            click(&mut world, id);
            let sent = rx.try_recv().ok();
            let errors = crate::windows::action::take_refusals(&mut world);
            let armed = world.resource::<super::super::SpellTargeting>().active();
            (sent, errors, armed)
        };
        let friend = || fx::corpse(fx::HUMAN, false);
        let foe = || fx::corpse(fx::ORC, false);

        let (sent, errors, armed) = clicked(0x8000, commit, friend(), 10.0);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::CastSpellCorpse {
                    spell_id: fx::RESURRECTION,
                    target: CorpseTarget::Ally,
                    corpse_guid: fx::CORPSE,
                    ..
                })
            ),
            "{sent:?}"
        );
        assert!(errors.is_empty() && !armed, "the bind ends the cursor");

        let (sent, _, _) = clicked(0x0200, commit, foe(), 10.0);
        assert!(matches!(
            sent,
            Some(ClientCommand::CastSpellCorpse {
                target: CorpseTarget::Enemy,
                ..
            })
        ));

        // Silent refusals: nothing sent, no error, the cursor still up.
        for (word, corpse, what) in [
            (0x8000, fx::corpse(fx::HUMAN, true), "bones"),
            (0x8000, foe(), "a hostile corpse under the ally bit"),
            (0x8002, friend(), "a word the corpse bit does not empty"),
            (0x0002, friend(), "a word with no corpse bit"),
        ] {
            let (sent, errors, armed) = clicked(word, commit, corpse, 10.0);
            assert!(sent.is_none() && errors.is_empty() && armed, "{what}");
        }

        // Out of range (30 + 2 × 1.5 = 33): "Out of range." and the cursor stays.
        let (sent, errors, armed) = clicked(0x8000, commit, friend(), 40.0);
        assert!(sent.is_none() && armed);
        assert_eq!(
            errors,
            vec![crate::windows::action::CastFail::local(
                fx::RESURRECTION,
                0x59
            )]
        );

        // An item's cast: the same corpse block under `CMSG_USE_ITEM`.
        let cables = crate::spell::cast_send::CastCommit::Item {
            bag_index: 255,
            slot: 24,
            entry: 7148,
            item_guid: 0x4000_0000_0000_1BEC,
            on_object: None,
        };
        let (sent, _, _) = clicked(0x8000, cables, friend(), 10.0);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::UseItem {
                    target: UseItemTarget::Corpse(CorpseTarget::Ally, fx::CORPSE),
                    ..
                })
            ),
            "{sent:?}"
        );
    }

    /// Every way the object click must not commit.
    #[test]
    fn the_object_commit_holds_its_fire() {
        let commit = crate::spell::cast_send::CastCommit::Spell;

        // (a) Nothing armed: the click is drained so it cannot replay once the mode turns on.
        let (mut world, rx, id) = fixture();
        hover_go(&mut world, 5.0);
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "idle binds nothing");
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(OPENING, commit, LOCK_WORD);
        world.run_system(id).expect("the next frame, no new click");
        assert!(
            rx.try_recv().is_err(),
            "a click buffered while idle must not replay once the word stands"
        );

        // (b) A poison's bare ITEM word: `0x10 & 0x4800 == 0`, nothing binds, the cursor stays.
        let (mut world, rx, id) = fixture();
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(8679, commit, 0x0010);
        hover_go(&mut world, 5.0);
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "a poison has no world leg");
        assert!(
            world.resource::<super::super::SpellTargeting>().active(),
            "and the cursor survives the click it cannot consume"
        );

        // (c) Nothing hovered: the target bind is never reached.
        let (mut world, rx, id) = fixture();
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(OPENING, commit, LOCK_WORD);
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "no object, no bind");
        assert!(world.resource::<super::super::SpellTargeting>().active());

        // (d) A unit is nearer than the GameObject: every unit arm of the reference tests a bit
        // this word lacks, so nothing is written.
        let (mut world, rx, id) = fixture();
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(OPENING, commit, LOCK_WORD);
        hover_go(&mut world, 9.0);
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(2).unwrap()),
            guid: Some(0x1234),
            distance: 4.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "a unit in front of the chest wins");
        assert!(world.resource::<super::super::SpellTargeting>().active());
    }
}
