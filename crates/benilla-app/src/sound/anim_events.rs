//! Routes M2 animation event tags ([`AnimSoundEvent`]) to audio.
//!
//! - `$SND`/`$DSO`: a kit at the fired key's point, once for a GameObject or doodad; an attached
//!   kit effect's `$SND` takes the effect's own play ([`key_play`]).
//! - `$DSL`/`$DSE`: register and release an ambient loop in [`super::emitter_pool`].
//! - `$CSD`: an emote clip's voice; the payload is a literal SoundEntries id, e.g. HumanMale
//!   EmoteLaugh's `$CSD 6923` `HumanMaleEmoteLaugh`.
//! - `$TRD`: the held spell's SpellVisual field-14 strike sound (the mining pick, the smithing
//!   hammer). The held spell is the unit's cast hold, cached client-side from the local GO
//!   interaction (unit `+0xc8c`).
//! - `$ESD`: the unit's `UNIT_NPC_EMOTESTATE` → `Emotes.dbc` `EventSoundID`, gated on
//!   `EmoteSpecProc == 2`.
//!
//! `$CST`/`$CSL`/`$CSR` sound nothing here: their handler launches the unit's queued missiles from
//! the event's point, and the only sound is each missile's own flight loop, which the launch in
//! `crate::entities::missile` starts. The `$FD*` fidgets are routed by [`super::creature`], `$AH*`
//! and `$CSS` by [`super::combat`]; any other tag is trace-logged.

use bevy::prelude::*;

use crate::creature_anim::{
    held_strike_sound, AnimSoundEvent, CastHold, EffectSound, SpellVisuals,
};
use crate::entities::mount::MountBody;
use crate::net::{ActiveMover, NetEntity, ObjectStore};
use benilla_assets::WorldAssets;
use benilla_protocol::EntityKind;
use benilla_world::schedule::WorldStage;

use super::emitter_pool::AmbientEmitterPool;
use super::emote::{
    play_emote_voice, voice_placement, EmoteSounds, EmoteVoice, VoiceOwners, VOICE_ATTACH,
};
use super::kit::{play_kit_ext, Follow, KitRef, PlayExtras, SoundCategory, SoundKits, Volume};
use super::{AudioListener, SoundConfig, SoundOutput};

/// `$TRD`'s height above the unit's origin, a constant the arm adds; the arm is handed no point.
const TRD_HEIGHT: f32 = 1.0;

/// What the router reads of a key's unit: its store, its cast hold and whether it is the mover.
type KeyUnits<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ObjectStore>,
        Option<&'static CastHold>,
        Has<ActiveMover>,
    ),
>;

type DoodadKeys = Or<(
    With<benilla_world::doodad_anim::DoodadAnimHost>,
    With<crate::transport::Transport>,
)>;

/// The unit object a `$CSD` voice from `entity` is attached to: a mount model is none, so its
/// rider's (its own `Transform` is local to the rider); a GameObject's or doodad's model has none.
fn voice_unit(entity: Entity, bodies: &Bodies) -> Option<Entity> {
    let (net, mount) = bodies.get(entity).ok()?;
    if let Some(mount) = mount {
        return Some(mount.host);
    }
    matches!(net.kind, EntityKind::Player | EntityKind::Unit).then_some(entity)
}

/// What [`voice_unit`] reads of a key's model.
type Bodies<'w, 's> = Query<'w, 's, (&'static NetEntity, Option<&'static MountBody>)>;

/// How a `$SND`/`$DSO` key's kit plays, `None` where its dispatcher skips the key. A model's own
/// sits at `pos`, at full volume. An attached effect's `$SND` plays at its target unit (`0x6f7b69`)
/// on the effect's one sound handle: the active mover's own (`0x6f7b81`) is placed as
/// [`voice_placement`] says, and a positioned one follows the unit unless the effect's sounds stay
/// put (`0x6f7c13`).
fn key_play(
    ev: &AnimSoundEvent,
    pos: Option<Vec3>,
    (animated_go, doodad): (bool, bool),
    units: &KeyUnits,
    config: &SoundConfig,
) -> Option<(Option<Vec3>, PlayExtras)> {
    // Its handle keeps the kit's own loop mode (`0x6f7c08`), whatever object it hangs on.
    if let (Some(EffectSound { root, follows }), Some(at)) = (ev.effect, pos) {
        let own = units.get(ev.entity).is_ok_and(|(.., mover)| mover);
        let (pos, scale) = voice_placement(own, config.listener_at_character, at);
        let extras = PlayExtras {
            volume_mult: Volume(scale),
            follow: if follows {
                Follow::Object(ev.entity)
            } else {
                Follow::Stay
            },
            handle_of: Some(root),
            ..default()
        };
        return Some((pos, extras));
    }
    // The doodad dispatcher accepts `$DSO` at `0x7bd776` but skips `$SND` at `0x7bd5d5`.
    if doodad && !animated_go && &ev.ident == b"$SND" {
        return None;
    }
    // No handle (`0x7bd893`, `0x70c196`) forces one play (`0x4c6cb2`).
    let extras = PlayExtras {
        once: animated_go || doodad,
        ..default()
    };
    Some((pos, extras))
}

pub(super) fn route_anim_events(
    mut events: MessageReader<AnimSoundEvent>,
    // GlobalTransform: `$SND` can fire from a parented visual (a mount's model).
    (transforms, doodads): (
        Query<&GlobalTransform, Without<Camera3d>>,
        Query<(), DoodadKeys>,
    ),
    units: KeyUnits,
    // A family-A GameObject's events take the reference's GameObject dispatcher, whose `$DS*` arms
    // differ from the placed-M2 handler's and whose display-slot arm runs in the key's place.
    mut go_lane: super::gameobject::GoDisplayLane,
    // The attachment read `$CSD` needs.
    attach: crate::entities::AttachPoints,
    (owners, bodies): (VoiceOwners, Bodies),
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    emotes: Option<Res<EmoteSounds>>,
    spells: Option<Res<crate::ui_action::Spells>>,
    visuals: Option<Res<SpellVisuals>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    // Kit ids already warned about, once each: the stream fires at doodad rates, and a few ids
    // (`NightElfLantern01`'s `$DSL(33764)`) are absent from SoundEntries, which the reference
    // plays as silence.
    mut complained: Local<std::collections::HashSet<u32>>,
    mut pool: ResMut<AmbientEmitterPool>,
) {
    go_lane.release(&mut pool);
    if events.is_empty() {
        return;
    }
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let listener = listener.pos;
    // The fired key's point where the reference's arm passes it, else the model root.
    let place = |ev: &AnimSoundEvent| {
        ev.pos
            .or_else(|| transforms.get(ev.entity).map(|t| t.translation()).ok())
    };
    let ring = |kits: &mut SoundKits,
                out: &mut SoundOutput,
                kit: u32,
                (pos, extras): (Option<Vec3>, PlayExtras),
                complained: &mut std::collections::HashSet<u32>| {
        if let Err(e) = play_kit_ext(
            kits,
            &assets,
            out,
            &config,
            listener,
            KitRef::Id(kit),
            pos,
            SoundCategory::Sfx,
            extras,
        ) {
            if complained.insert(kit) {
                warn!("anim event kit {kit}: {e:#} (further reports for this kit suppressed)");
            }
        }
    };
    for ev in events.read() {
        match &ev.ident {
            // `$DSL` starts no sound: it registers the doodad as one emitter of its id in the pool.
            // Re-crossing the marker only repositions the registration, so a wrap never retriggers;
            // a different id releases the old one and registers the new. The pool always loops,
            // whatever the kit's flags; the `0x200` bit is a lane select.
            b"$DSL" if ev.data != 0 => {
                // The emitter sits at the marker, not the model: both lanes pass the event's world
                // point to the pool (via `[ebp+0x10]`, the GameObject arm its `p3`). `$DSL` markers
                // sit up to 67.6 yd off their model's origin.
                if let Some(at) = ev
                    .pos
                    .or_else(|| transforms.get(ev.entity).ok().map(|t| t.translation()))
                {
                    // The placed-M2 arm swaps on a new id; the GameObject arm never compares it and
                    // only repositions a live handle, so Onyxia's lava trap keeps its Stand
                    // `$DSL(8681)` over Custom0's `$DSL(8682)`.
                    if go_lane.animated(ev.entity) {
                        super::emitter_pool::register_keeping_first(
                            &mut pool, ev.entity, ev.data, at, listener,
                        );
                    } else {
                        super::emitter_pool::register(&mut pool, ev.entity, ev.data, at, listener);
                    }
                }
            }
            // `$DSE` releases the doodad's registration, ending a lift's or a machine's loop; the
            // id keeps sounding while another doodad names it. The GameObject dispatcher has no
            // `$DSE` arm: there the registration drops with the state dispatch
            // ([`crate::go_anim::GoStateDispatch`]).
            b"$DSE" if !go_lane.animated(ev.entity) => {
                super::emitter_pool::release(&mut pool, ev.entity);
            }
            // `$SND`/`$DSO` at the fired key: both lanes pass the event's point unchanged to the
            // positioned kit play, `(id, pos, -1, 1.0f)`.
            b"$SND" | b"$DSO" if ev.data != 0 => {
                let lane = (go_lane.animated(ev.entity), doodads.contains(ev.entity));
                if let Some(play) = key_play(ev, place(ev), lane, &units, &config) {
                    ring(&mut kits, &mut out, ev.data, play, &mut complained);
                }
            }
            // `$CSD` is the emote voice: attachment 17, never the fired key (the unit dispatcher
            // hands it no position, origin + 2.0 z without the attachment), and it stops the unit's
            // previous emote voice.
            b"$CSD" if ev.data != 0 => {
                let root = transforms
                    .get(ev.entity)
                    .map_or(Vec3::ZERO, |t| t.translation());
                let at = attach.point(ev.entity, VOICE_ATTACH, root);
                let store = units.get(ev.entity).ok().and_then(|(store, ..)| store);
                let voice = EmoteVoice {
                    kit: ev.data,
                    unit: ev.entity,
                    at,
                    file_index: -1,
                    check_cvars: true,
                    own: owners.contains(ev.entity),
                    follows: voice_unit(ev.entity, &bodies),
                };
                if let Err(e) = play_emote_voice(
                    &mut kits, &assets, &mut out, &config, listener, voice, store,
                ) {
                    if complained.insert(ev.data) {
                        warn!(
                            "anim event kit {}: {e:#} (further reports for this kit suppressed)",
                            ev.data
                        );
                    }
                }
            }
            b"$ESD" => {
                let Some(emotes) = emotes.as_deref() else {
                    continue;
                };
                let state = units
                    .get(ev.entity)
                    .ok()
                    .and_then(|(store, ..)| store)
                    .map_or(0, |s| s.0.unit_emote_state());
                if let Some(kit) = (state != 0)
                    .then(|| emotes.state_event_sound(state))
                    .flatten()
                {
                    // At the event's point: the unit dispatcher pushes it and the handler passes
                    // it to the positioned kit play.
                    let play = (place(ev), default());
                    ring(&mut kits, &mut out, kit, play, &mut complained);
                }
            }
            b"$TRD" => {
                let (Some(spells), Some(visuals)) = (spells.as_deref(), visuals.as_deref()) else {
                    continue;
                };
                let hold = units.get(ev.entity).ok().and_then(|(_, h, _)| h);
                let kit = hold.and_then(|h| held_strike_sound(spells, &visuals.0, h.spell_id));
                if let Some(kit) = kit {
                    // At the unit's origin + 1.0 z: the strike handler is handed no point and reads
                    // the position itself.
                    let at = transforms
                        .get(ev.entity)
                        .map(|t| t.translation() + Vec3::Y * TRD_HEIGHT)
                        .ok();
                    ring(&mut kits, &mut out, kit, (at, default()), &mut complained);
                }
            }
            _ if go_lane.play(
                ev, &mut kits, &assets, &mut out, &config, listener, &mut pool,
            ) => {}
            other => {
                trace!(
                    "anim event {} (data {}) — no route yet",
                    String::from_utf8_lossy(other),
                    ev.data
                );
            }
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        route_anim_events
            .in_set(super::SoundPlays)
            .in_set(WorldStage::Present),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::kit::loops;
    use bevy::ecs::system::RunSystemOnce;

    /// An attached effect's sound: the active mover's is flat at 0.65 with the listener on the
    /// character (`0x6f7bba`) and positioned at full scale without; another unit's, our own
    /// character's included while it is not the mover (`0x6f7b81`), is positioned at full scale
    /// either way; and each follows its unit unless the effect's sounds stay put (`0x6f7c13`), on
    /// the effect's one handle. A model's own key plays plain, the mover's too.
    #[test]
    fn an_effects_sound_is_flat_on_the_mover_and_follows_its_unit() {
        let at = Vec3::new(1.0, 2.0, 3.0);
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let mover = world.spawn(ActiveMover).id();
        let other = world.spawn(crate::net::SelfPlayer).id();
        for (unit, listener_at_character, want) in [
            (mover, true, (None, 0.65)),
            (mover, false, (Some(at), 1.0)),
            (other, true, (Some(at), 1.0)),
            (other, false, (Some(at), 1.0)),
        ] {
            let mut play = |effect| {
                let ev = AnimSoundEvent {
                    entity: unit,
                    ident: *b"$SND",
                    data: 1,
                    anim_id: 0,
                    pos: Some(at),
                    effect,
                };
                let config = SoundConfig {
                    listener_at_character,
                    ..default()
                };
                world
                    .run_system_once(move |units: KeyUnits| {
                        key_play(&ev, ev.pos, (false, false), &units, &config)
                    })
                    .expect("the system")
                    .expect("the play")
            };
            for (follows, follow) in [(true, Follow::Object(unit)), (false, Follow::Stay)] {
                let (pos, extras) = play(Some(EffectSound { root, follows }));
                let case = format!("mover {} {listener_at_character} {follow:?}", unit == mover);
                assert_eq!((pos, extras.volume_mult.0), want, "{case}");
                assert_eq!(extras.follow, follow, "{case}");
                assert_eq!(extras.handle_of, Some(root), "{case}");
                assert_eq!(extras.source, None, "the despawn reaper leaves it: {case}");
            }
            let (pos, extras) = play(None);
            assert_eq!((pos, extras.volume_mult.0), (Some(at), 1.0), "a plain key");
            assert_eq!(extras.follow, Follow::SourceLoop);
            assert_eq!(extras.handle_of, None);
        }
    }

    /// How a key plays that a placed animated object or a doodad fired, or an effect on one.
    fn play_of(
        ident: &[u8; 4],
        effect: Option<EffectSound>,
        animated_go: bool,
        doodad: bool,
    ) -> Option<PlayExtras> {
        let ev = AnimSoundEvent {
            entity: Entity::PLACEHOLDER,
            ident: *ident,
            data: 1,
            anim_id: 0,
            pos: Some(Vec3::ZERO),
            effect,
        };
        World::new()
            .run_system_once(move |units: KeyUnits| {
                let lane = (animated_go, doodad);
                key_play(&ev, ev.pos, lane, &units, &SoundConfig::default())
            })
            .expect("the system")
            .map(|(_, extras)| extras)
    }

    /// [`play_of`] a model's own key.
    fn plain(ident: &[u8; 4], animated_go: bool, doodad: bool) -> Option<PlayExtras> {
        play_of(ident, None, animated_go, doodad)
    }

    #[test]
    fn the_deadmines_valves_play_each_steam_key_once() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let kits = benilla_formats::load_sound_kit_catalog(&mut chain).unwrap();
        for n in 1..=2 {
            let path = format!(
                r"World\Generic\Human\Passive Doodads\ValveSteam\DeadMineValveSteam0{n}.m2"
            );
            let model = benilla_formats::read_m2(&chain, &path).unwrap();
            let key = model.events.iter().find(|e| e.ident == *b"$DSO").unwrap();
            let flags = kits.get(key.data).unwrap().flags;
            assert!(loops(false, false, flags));
            let play = plain(&key.ident, true, false).unwrap();
            assert!(
                !loops(play.force_loop, play.once, flags),
                "{path} kit {}",
                key.data
            );
        }
    }

    #[test]
    fn keys_without_a_handle_play_a_looping_kit_once() {
        for play in [
            plain(b"$DSO", false, true),
            plain(b"$DSO", true, false),
            plain(b"$SND", true, false),
        ] {
            let play = play.unwrap();
            assert!(!loops(play.force_loop, play.once, 0x200));
        }
    }

    #[test]
    fn only_the_attached_effect_keeps_the_snd_loop() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let effect = Some(EffectSound {
            root,
            follows: true,
        });
        // On a GameObject or a ship too: the handle is the effect's (`0x6f7c08`).
        for (animated_go, doodad) in [(false, false), (true, false), (false, true)] {
            let fx = play_of(b"$SND", effect, animated_go, doodad).unwrap();
            assert!(loops(fx.force_loop, fx.once, 0x200));
        }
        assert!(plain(b"$SND", false, true).is_none());
    }

    /// The object a `$CSD` voice is attached to: the unit, a mount model's rider, and none for a
    /// model that is no unit.
    #[test]
    fn a_csd_voice_follows_the_unit_object() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let model = |kind| NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        };
        let rider = world.spawn(model(EntityKind::Player)).id();
        let mount = world
            .spawn((model(EntityKind::Unit), MountBody { host: rider }))
            .id();
        let go = world.spawn(model(EntityKind::GameObject)).id();
        let doodad = world.spawn_empty().id();
        let followed = world
            .run_system_once(move |bodies: Bodies| {
                [rider, mount, go, doodad].map(|e| voice_unit(e, &bodies))
            })
            .expect("the read");
        assert_eq!(followed, [Some(rider), Some(rider), None, None]);
    }
}
