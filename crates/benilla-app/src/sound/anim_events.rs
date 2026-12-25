//! Routes M2 animation event tags ([`AnimSoundEvent`]) to audio.
//!
//! - `$SND`/`$DSO`: a kit at the fired key's point, once for a GameObject or doodad.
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

use crate::creature_anim::{held_strike_sound, AnimSoundEvent, CastHold, SpellVisuals};
use crate::net::ObjectStore;
use benilla_assets::WorldAssets;
use benilla_world::schedule::WorldStage;

use super::emitter_pool::AmbientEmitterPool;
use super::emote::{play_emote_voice, EmoteSounds, EmoteVoice, VoiceOwners, VOICE_ATTACH};
use super::kit::{play_kit_ext, KitRef, PlayExtras, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// `$TRD`'s height above the unit's origin, a constant the arm adds; the arm is handed no point.
const TRD_HEIGHT: f32 = 1.0;

type DoodadKeys = Or<(
    With<benilla_world::doodad_anim::DoodadAnimHost>,
    With<crate::transport::Transport>,
)>;

fn key_play(ident: &[u8; 4], animated_go: bool, doodad: bool) -> Option<PlayExtras> {
    // The doodad dispatcher accepts `$DSO` at `0x7bd776` but skips `$SND` at `0x7bd5d5`.
    if doodad && !animated_go && ident == b"$SND" {
        return None;
    }
    // No handle (`0x7bd893`, `0x70c196`) forces one play (`0x4c6cb2`); attached effects pass one (`0x6f7c08`).
    Some(PlayExtras {
        once: animated_go || doodad,
        ..default()
    })
}

pub(super) fn route_anim_events(
    mut events: MessageReader<AnimSoundEvent>,
    // GlobalTransform: `$SND` can fire from a parented visual (a mount's model).
    (transforms, doodads): (
        Query<&GlobalTransform, Without<Camera3d>>,
        Query<(), DoodadKeys>,
    ),
    units: Query<(Option<&ObjectStore>, Option<&CastHold>)>,
    // A family-A GameObject's events take the reference's GameObject dispatcher, whose `$DS*` arms
    // differ from the placed-M2 handler's and whose display-slot arm runs in the key's place.
    mut go_lane: super::gameobject::GoDisplayLane,
    // The attachment read `$CSD` needs.
    attach: crate::entities::AttachPoints,
    owners: VoiceOwners,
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
    let ring = |kits: &mut SoundKits,
                out: &mut SoundOutput,
                kit: u32,
                ev: &AnimSoundEvent,
                extras: PlayExtras,
                complained: &mut std::collections::HashSet<u32>| {
        // The fired key's point where the reference's arm passes it, else the model root.
        let pos = ev
            .pos
            .or_else(|| transforms.get(ev.entity).map(|t| t.translation()).ok());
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
                if let Some(extras) = key_play(
                    &ev.ident,
                    go_lane.animated(ev.entity),
                    doodads.contains(ev.entity),
                ) {
                    ring(&mut kits, &mut out, ev.data, ev, extras, &mut complained);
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
                let store = units.get(ev.entity).ok().and_then(|(store, _)| store);
                let voice = EmoteVoice {
                    kit: ev.data,
                    unit: ev.entity,
                    at,
                    file_index: -1,
                    check_cvars: true,
                    own: owners.contains(ev.entity),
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
                    .and_then(|(store, _)| store)
                    .map_or(0, |s| s.0.unit_emote_state());
                if let Some(kit) = (state != 0)
                    .then(|| emotes.state_event_sound(state))
                    .flatten()
                {
                    // At the event's point: the unit dispatcher pushes it and the handler passes
                    // it to the positioned kit play.
                    ring(&mut kits, &mut out, kit, ev, default(), &mut complained);
                }
            }
            b"$TRD" => {
                let (Some(spells), Some(visuals)) = (spells.as_deref(), visuals.as_deref()) else {
                    continue;
                };
                let hold = units.get(ev.entity).ok().and_then(|(_, h)| h);
                let kit = hold.and_then(|h| held_strike_sound(spells, &visuals.0, h.spell_id));
                if let Some(kit) = kit {
                    // At the unit's origin + 1.0 z: the strike handler is handed no point and reads
                    // the position itself.
                    let at = transforms
                        .get(ev.entity)
                        .map(|t| t.translation() + Vec3::Y * TRD_HEIGHT)
                        .ok();
                    let unit_root = AnimSoundEvent { pos: at, ..*ev };
                    ring(
                        &mut kits,
                        &mut out,
                        kit,
                        &unit_root,
                        default(),
                        &mut complained,
                    );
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
            let play = key_play(&key.ident, true, false).unwrap();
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
            key_play(b"$DSO", false, true),
            key_play(b"$DSO", true, false),
            key_play(b"$SND", true, false),
        ] {
            let play = play.unwrap();
            assert!(!loops(play.force_loop, play.once, 0x200));
        }
    }

    #[test]
    fn only_the_attached_effect_keeps_the_snd_loop() {
        let fx = key_play(b"$SND", false, false).unwrap();
        assert!(loops(fx.force_loop, fx.once, 0x200));
        assert!(key_play(b"$SND", false, true).is_none());
    }
}
