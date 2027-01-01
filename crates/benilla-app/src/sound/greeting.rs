//! NPC greetings: the select greeting and the interaction-window hello and goodbye.
//!
//! Both read `CreatureDisplayInfo.field[11]` NPCSoundID → `NPCSounds {hello +0x4, goodbye +0x8,
//! pissed +0xc}` → a `SoundEntries` kit, played 3D at the NPC, and both respect the unit's channel
//! latch `[unit+0x8f4]`: a unit refuses a new line while its last one sounds
//! ([`kit::source_playing`]).
//!
//! ## The select greeting (left-click)
//!
//! Left-clicking a unit ([`crate::target::select_on_click`], before the target is set) plays the
//! cycling welcome ([`NpcGreetingRequest`]). A counter per NPC ([`GreetSeq`], reset when the
//! greeted NPC changes) steps ([`greet_line`]): five hello takes, then the pissed kit's takes in
//! order, then a wrap. An NPC that sleeps or stands hostile to us stays silent
//! ([`select_silenced`]).
//!
//! ## The window hello and goodbye (right-click)
//!
//! The vocal belongs to the interact target, not to any one window. Setting the target (`0x51fce0`)
//! plays the NPC sound's hello (`0x720860`, `+0x4`, free-picked take) when it changes to a
//! different non-player unit. Clearing it (`0x518d50`) plays the goodbye (`+0x8`) only when it
//! clears to nothing: the set clears the old target with "the new guid is non-zero", so a swap to
//! another target plays the new hello with no goodbye for the old one. Every NPC window opener sets
//! the target, the taxi map's `SMSG_SHOWTAXINODES` open (`0x5932e0`) among them, and the NPC sound
//! itself stays silent while the player is dead or a ghost or the NPC reads dead
//! ([`npc_sound_silenced`]). The line plays inside the set or the clear ([`play_window_greeting`]).

use bevy::prelude::*;

use benilla_formats::{NpcGreetingCatalog, Reaction};
use benilla_protocol::EntityKind;

use crate::target::{reaction_from_player, ring_reaction, ReactionInputs};
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_protocol::field::UNIT_DYNFLAG_DEAD;
use benilla_protocol::ObjectFields;
use benilla_session::net::{ActiveMover, Guid, GuidIndex, NetEntity, ObjectStore, SelfPlayer};
use benilla_world::model_fade::DespawnFade;
use benilla_world::schedule::WorldStage;
use benilla_world::view::WorldCamera;

use super::kit::{self, play_kit_ext, KitRef, Latch, PlayExtras, SoundCategory, SoundKits};
use super::{SoundConfig, SoundOutput};

/// Hello takes before the select greeter steps into the pissed kit.
const HELLO_TAKES: usize = 5;

/// Plays an NPC's select greeting, sent by [`crate::target::select_on_click`].
#[derive(Message, Clone, Copy)]
pub(crate) struct NpcGreetingRequest {
    pub(crate) npc: Entity,
}

/// The display→greeting catalog (`CreatureDisplayInfo.NPCSoundID` → `NPCSounds`).
#[derive(Resource)]
struct NpcGreetings(NpcGreetingCatalog);

/// The select greeting's counter, keyed by the tracked NPC and reset when it changes; it advances
/// only on a play that started.
#[derive(Default)]
struct GreetSeq {
    tracked: Option<Entity>,
    seq: usize,
}

/// The line and take a select play produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GreetLine {
    /// HELLO (`+0x4`), free-pick take.
    Hello,
    /// PISSED (`+0xc`), take `variation`.
    Pissed(usize),
}

/// The next line (`0x746900`): [`HELLO_TAKES`] hello free-picks, then the pissed kit's takes in
/// order, then a hello that resets the counter. Returns the line and the next counter.
fn greet_line(seq: usize, pissed_variations: usize) -> (GreetLine, usize) {
    if seq < HELLO_TAKES {
        (GreetLine::Hello, seq + 1)
    } else {
        let p = seq - HELLO_TAKES;
        if p < pissed_variations {
            (GreetLine::Pissed(p), seq + 1)
        } else {
            // edi >= count: hello, variation -1, counter reset.
            (GreetLine::Hello, 0)
        }
    }
}

fn load_npc_greetings(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_npc_greeting_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} NPC greeting rows", cat.len());
            commands.insert_resource(NpcGreetings(cat));
        }
        Err(e) => warn!("sound: NPC greetings failed to load: {e:#}"),
    }
}

/// The units a greeting reads; one whose object is gone, its model fading, has none (`0x4d4db0`).
type GreetedUnits<'w, 's> = Query<
    'w,
    's,
    (
        &'static NetEntity,
        &'static Transform,
        Option<&'static ObjectStore>,
    ),
    Without<DespawnFade>,
>;

/// A live non-player unit (type-mask bit 3 set, bit 4 clear) whose display has an NPCSoundID row.
fn resolve(
    npc: Entity,
    units: &GreetedUnits,
    greetings: &NpcGreetings,
) -> Option<(benilla_formats::NpcGreeting, Vec3)> {
    let (net, transform, store) = units.get(npc).ok()?;
    if !matches!(net.kind, EntityKind::Unit) {
        return None;
    }
    if store.is_some_and(|s| s.0.unit_is_dead()) {
        return None;
    }
    let row = *greetings.0.for_display(net.display_id?)?;
    Some((row, transform.translation))
}

/// Plays one line, kit 0 being none and `None` a free-picked take, gated on the unit's channel
/// latch.
fn play_line(
    npc: Entity,
    kit_id: u32,
    variant: Option<usize>,
    pos: Vec3,
    listener: Vec3,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
) {
    if kit_id == 0 || kit::source_playing(out, npc) {
        return;
    }
    if let Err(e) = play_kit_ext(
        kits,
        assets,
        out,
        config,
        listener,
        KitRef::Id(kit_id),
        Some(pos),
        SoundCategory::Sfx,
        PlayExtras {
            variant,
            source: Some(npc),
            // The one play that takes `[unit+0x8f4]` (`0x7208c2`); the unit's other sounds do not.
            latch: Latch::Greeting,
            ..default()
        },
    ) {
        warn!("npc vocal (kit {kit_id}): {e:#}");
    }
}

/// The select greeting's own gates (`0x72a680`), past the channel latch and the dead NPC: a
/// sleeping NPC, no active mover, either of the two hostile to the other (`0x728c80`: a reaction
/// under neutral, `[NPC's, mover's]`), and no player or a dead or ghost one.
fn select_silenced(
    npc: Option<&ObjectFields>,
    reactions: Option<[u8; 2]>,
    player: Option<&ObjectFields>,
) -> bool {
    const SLEEP: u8 = 3;
    npc.is_some_and(|n| n.unit_stand_state() == SLEEP)
        || reactions.is_none_or(|r| r.iter().any(|&r| r < Reaction::Neutral as u8))
        || player.is_none_or(|p| p.is_dead_or_ghost())
}

/// The select greeting (`0x72a680`).
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
fn play_select_greetings(
    mut reqs: MessageReader<NpcGreetingRequest>,
    mut seq: Local<GreetSeq>,
    units: GreetedUnits,
    greetings: Option<Res<NpcGreetings>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    cam: Query<&Transform, (With<WorldCamera>, Without<NetEntity>)>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    mover: Query<&ObjectStore, With<ActiveMover>>,
    reactions: ReactionInputs,
) {
    if reqs.is_empty() {
        return;
    }
    let (Some(greetings), Some(mut kits), Some(assets)) = (greetings, kits, assets) else {
        reqs.clear();
        return;
    };
    let listener = cam.single().map(|t| t.translation).unwrap_or(Vec3::ZERO);

    for req in reqs.read() {
        let Some((row, pos)) = resolve(req.npc, &units, &greetings) else {
            continue;
        };
        let npc = units.get(req.npc).ok().and_then(|(_, _, s)| s);
        let rungs = mover.single().ok().map(|mover| {
            let factions = reactions.factions.as_deref();
            let (reputations, party) = (&*reactions.reputations, reactions.party());
            [
                ring_reaction(factions, reputations, party, npc, Some(mover)),
                reaction_from_player(factions, reputations, party, npc, Some(mover)),
            ]
        });
        let player = self_q.single().ok().map(|s| &s.0);
        if select_silenced(npc.map(|s| &s.0), rungs, player) {
            continue;
        }
        // A different NPC resets the sequence counter.
        if seq.tracked != Some(req.npc) {
            *seq = GreetSeq {
                tracked: Some(req.npc),
                seq: 0,
            };
        }
        // The latch gate precedes the counter: a re-click while the line sounds neither plays nor
        // advances.
        if kit::source_playing(&out, req.npc) {
            continue;
        }
        let (line, next) = greet_line(seq.seq, kits.variations(row.pissed));
        let (kit_id, variant) = match line {
            GreetLine::Hello => (row.hello, None),
            GreetLine::Pissed(p) => (row.pissed, Some(p)),
        };
        if kit_id == 0 {
            continue;
        }
        // Commit the counter only if the play started; the channel was idle, so a live one now
        // means it did.
        play_line(
            req.npc, kit_id, variant, pos, listener, &mut kits, &assets, &mut out, &config,
        );
        if kit::source_playing(&out, req.npc) {
            seq.seq = next;
        }
    }
}

/// The NPC sound's own gates (`0x720860`), past its player check and the channel latch
/// [`play_line`] keeps: no active player, a dead or ghost one, or an NPC whose health reads 0 or
/// that carries `UNIT_DYNFLAG_DEAD` plays nothing. An NPC with no fields yet is not gated.
fn npc_sound_silenced(player: Option<&ObjectFields>, npc: Option<&ObjectFields>) -> bool {
    player.is_none_or(|p| p.is_dead_or_ghost())
        || npc.is_some_and(|n| {
            n.unit_health().unwrap_or(0) == 0 || n.unit_dynamic_flags() & UNIT_DYNFLAG_DEAD != 0
        })
}

/// The window hello or goodbye of the NPC at `guid`, inside the interact target's set or clear
/// (`0x51fda4`, `0x518da5`).
pub(crate) fn play_window_greeting(world: &mut World, guid: u64, hello: bool) {
    #[cfg(test)]
    super::ui::played::note(format!(
        "npc {} {guid:#x}",
        if hello { "hello" } else { "goodbye" }
    ));
    // Without client data there is no row to play.
    if !world.contains_resource::<NpcGreetings>() {
        return;
    }
    crate::ui_host::script_calls::step_ran(
        world.run_system_cached_with(window_greeting_step, (guid, hello)),
    );
}

#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
fn window_greeting_step(
    In((guid, hello)): In<(u64, bool)>,
    index: Res<GuidIndex>,
    units: GreetedUnits,
    greetings: Res<NpcGreetings>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    out: Option<NonSendMut<SoundOutput>>,
    config: Res<SoundConfig>,
    cam: Query<&Transform, (With<WorldCamera>, Without<NetEntity>)>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
) {
    let (Some(mut kits), Some(assets), Some(mut out)) = (kits, assets, out) else {
        return;
    };
    // A despawned NPC resolves nothing: the reference's sound needs the held unit (`0x518d8b`).
    let Some(&npc) = index.0.get(&guid) else {
        return;
    };
    let Some((row, pos)) = resolve(npc, &units, &greetings) else {
        return;
    };
    let npc_fields = units.get(npc).ok().and_then(|(_, _, s)| s).map(|s| &s.0);
    if npc_sound_silenced(self_q.single().ok().map(|s| &s.0), npc_fields) {
        return;
    }
    let kit_id = if hello { row.hello } else { row.goodbye };
    let listener = cam.single().map(|t| t.translation).unwrap_or(Vec3::ZERO);
    // Both window lines free-pick their take (`variation = -1`).
    play_line(
        npc, kit_id, None, pos, listener, &mut kits, &assets, &mut out, &config,
    );
}

/// A disabled object's area loop fades (`0x704980`); a freed unit's body loop and greeting end (`0x734bbf`) and its other handles go.
pub(super) fn stop_on_despawn(
    mut disabled: RemovedComponents<Guid>,
    mut freed: RemovedComponents<NetEntity>,
    mut out: NonSendMut<SoundOutput>,
) {
    for entity in disabled.read() {
        kit::release_area_loops(&mut out, entity);
    }
    for entity in freed.read() {
        kit::release_body_loop(&mut out, entity);
        kit::stop_greeting(&mut out, entity);
        kit::release_source(&mut out, entity);
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_message::<NpcGreetingRequest>()
        .add_systems(Startup, load_npc_greetings.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            (play_select_greetings, stop_on_despawn)
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_sequence_cycles_5_hello_then_pissed_then_wraps() {
        for s in 0..5 {
            assert_eq!(greet_line(s, 3), (GreetLine::Hello, s + 1));
        }
        assert_eq!(greet_line(5, 3), (GreetLine::Pissed(0), 6));
        assert_eq!(greet_line(6, 3), (GreetLine::Pissed(1), 7));
        assert_eq!(greet_line(7, 3), (GreetLine::Pissed(2), 8));
        assert_eq!(greet_line(8, 3), (GreetLine::Hello, 0));
        // An NPC with no pissed takes wraps straight after the five hellos.
        assert_eq!(greet_line(5, 0), (GreetLine::Hello, 0));
    }

    /// `0x72a680`: the NPC awake, the two not hostile either way, and the player alive.
    #[test]
    fn a_sleeping_or_hostile_npc_does_not_greet_a_select() {
        use benilla_protocol::field::{
            FIELD_UNIT_BYTES_1, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        let unit = |health: u32, stand: u32| {
            ObjectFields::from_pairs(&[
                (FIELD_UNIT_HEALTH, health),
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_BYTES_1, stand),
            ])
        };
        let (up, asleep, sitting, dead) = (unit(100, 0), unit(100, 3), unit(100, 1), unit(0, 0));
        let friendly = Some([4, 4]);
        assert!(!select_silenced(Some(&up), friendly, Some(&up)));
        assert!(!select_silenced(Some(&up), Some([3, 3]), Some(&up)));
        assert!(!select_silenced(Some(&sitting), friendly, Some(&up)));
        assert!(select_silenced(Some(&asleep), friendly, Some(&up)));
        assert!(select_silenced(Some(&up), Some([1, 4]), Some(&up)));
        assert!(select_silenced(Some(&up), Some([4, 1]), Some(&up)));
        assert!(select_silenced(Some(&up), None, Some(&up)), "no mover");
        assert!(select_silenced(Some(&up), friendly, Some(&dead)));
        assert!(select_silenced(Some(&up), friendly, None), "no player");
    }

    #[test]
    fn the_npc_sound_is_silent_for_a_dead_player_or_a_dead_npc() {
        use benilla_protocol::field::{
            FIELD_PLAYER_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        let unit = |health: u32, extra: &[(u16, u32)]| {
            let mut pairs = vec![(FIELD_UNIT_HEALTH, health), (FIELD_UNIT_MAXHEALTH, 100)];
            pairs.extend_from_slice(extra);
            ObjectFields::from_pairs(&pairs)
        };
        let (alive, dead) = (unit(100, &[]), unit(0, &[]));
        let ghost = unit(1, &[(FIELD_PLAYER_FLAGS, 0x10)]);
        let feigning = unit(100, &[(FIELD_UNIT_DYNAMIC_FLAGS, UNIT_DYNFLAG_DEAD)]);

        assert!(!npc_sound_silenced(Some(&alive), Some(&alive)));
        assert!(
            !npc_sound_silenced(Some(&alive), None),
            "no fields yet: not gated"
        );
        assert!(npc_sound_silenced(None, Some(&alive)), "no active player");
        assert!(npc_sound_silenced(Some(&dead), Some(&alive)));
        assert!(npc_sound_silenced(Some(&ghost), Some(&alive)));
        assert!(npc_sound_silenced(Some(&alive), Some(&dead)));
        assert!(npc_sound_silenced(Some(&alive), Some(&feigning)));
    }

    /// The packet that ends a unit fades its greeting over 2 s (`0x735630`); freed, its bark, voice and object sound ring out and a loop fades (`0x734ed1`).
    #[test]
    fn a_gone_units_sounds_end_their_own_way() {
        use super::super::test_rig::{kit as row, Rig};
        use benilla_protocol::SessionEvent;
        use kit::Latch;
        for packet in [
            SessionEvent::ObjectDestroyed(9),
            SessionEvent::ObjectsRemoved(vec![9]),
        ] {
            let mut rig = Rig::in_client([1, 2, 3, 4, 5].map(|id| row(id, 50.0)), []);
            let unit = rig.object(9, EntityKind::Unit, None);
            for (id, latch, force_loop) in [
                (1, Latch::Voice(4), false),
                (2, Latch::EmoteVoice, false),
                (3, Latch::Greeting, false),
                (4, Latch::None, true),
                (5, Latch::ObjectSound, false),
            ] {
                let extras = PlayExtras {
                    source: Some(unit),
                    latch,
                    force_loop,
                    ..default()
                };
                assert!(rig.play(id, Some(Vec3::X), extras));
            }
            rig.end_object(unit, packet);
            let frame = |rig: &mut Rig| -> Vec<_> {
                super::super::creature::end_voices_for_tests(&mut rig.world);
                rig.world.run_system_cached(stop_on_despawn).unwrap();
                rig.frame(0.25);
                let channels = rig.out().channels.iter();
                channels
                    .map(|c| (c.kit, c.source(), c.fade.map(|f| f.level())))
                    .collect()
            };
            let (own, greeting) = (Some(unit), |level| (3, None, Some(level)));
            assert_eq!(
                frame(&mut rig),
                [
                    (1, own, None),
                    (2, own, None),
                    greeting(0.875),
                    (4, own, None),
                    (5, own, None)
                ]
            );
            rig.world.despawn(unit);
            let loops = |level| (4, None, Some(level));
            assert_eq!(
                frame(&mut rig),
                [
                    (1, None, None),
                    (2, None, None),
                    greeting(0.75),
                    loops(0.5),
                    (5, None, None)
                ]
            );
        }
    }

    /// The packet that ends a DynamicObject leaves its loop to its own 3 s fade (`0x704980`), and stops an effect's.
    #[test]
    fn a_gone_areas_loop_fades_from_the_packet() {
        use super::super::test_rig::{kit as row, Rig};
        use crate::units::creature_anim::LoopHold;
        use benilla_protocol::SessionEvent;
        for packet in [
            SessionEvent::ObjectDestroyed(9),
            SessionEvent::ObjectsRemoved(vec![9]),
        ] {
            let mut rig = Rig::in_client([7, 8].map(|id| row(id, 50.0)), []);
            let object = rig.object(9, EntityKind::DynamicObject, None);
            for (id, hold) in [(7, LoopHold::Area), (8, LoopHold::State)] {
                let extras = PlayExtras {
                    source: Some(object),
                    force_loop: true,
                    spell_loop: Some(kit::SpellLoop {
                        spell_id: 10,
                        kit_id: 5,
                        hold,
                        model: None,
                    }),
                    ..default()
                };
                assert!(rig.play(id, Some(Vec3::X), extras));
            }
            rig.end_object(object, packet);
            super::super::spell::route_for_tests(&mut rig.world);
            rig.world.run_system_cached(stop_on_despawn).unwrap();
            rig.frame(1.5);
            let left = rig.out().channels.iter();
            let left: Vec<_> = left
                .map(|c| (c.kit, c.source(), c.fade.map(|f| f.level())))
                .collect();
            assert_eq!(left, [(7, None, Some(0.5))]);
        }
    }
}
