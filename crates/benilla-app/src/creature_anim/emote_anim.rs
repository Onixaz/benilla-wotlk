//! Plays a bridged `SMSG_EMOTE` through the one-shot player ([`super::EmoteAnim`]), its
//! `Emotes.dbc` id resolved through the shared catalog ([`EmoteSounds`]). A one-shot `/`-emote
//! (`EmoteType` 0) sends `SMSG_TEXT_EMOTE` and `SMSG_EMOTE` from one handler for the same id
//! (vmangos `ChatHandler.cpp:738`, `Unit.cpp:1789-1792`), so only `SMSG_EMOTE` animates; a state
//! emote sets `UNIT_NPC_EMOTESTATE` instead and plays as the gait layer's idle.
//!
//! The reference's `SMSG_EMOTE` handler never reads `Emotes.dbc`: it suppresses only a sleeping
//! (stand state 3) or swimming performer ([`receive_eligible`]). The send-side gate in
//! `crate::ui_chat` is a separate test, so do not add an `EmoteFlags` check here.

use crate::creature_anim::move_flags::MoveFlags;
use bevy::prelude::*;

use crate::net::{EmoteKind, EmoteMessage, ObjectStore, RemoteMotion};
use crate::sound::EmoteSounds;

use super::{move_flags, select, CastHold, EmoteAnim, Engaged, MovementState};

/// The performer's gate inputs: stand state, move flags (`MovementState` for us, `RemoteMotion`
/// for a remote player; a creature's spline carries no swim bit), the [`Engaged`] marker and the
/// [`CastHold`] of a cast's precast anim.
pub(super) type PerformerQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ObjectStore>,
        Option<&'static MovementState>,
        Option<&'static RemoteMotion>,
        Has<Engaged>,
        Has<CastHold>,
    ),
>;

/// Route a bridged `SMSG_EMOTE` to the one-shot player, gated on the performer's live state.
pub(super) fn emote_to_anim(
    mut msgs: MessageReader<EmoteMessage>,
    mut out: MessageWriter<EmoteAnim>,
    mut play_seq: ResMut<super::PlaySeq>,
    emotes: Option<Res<EmoteSounds>>,
    units: PerformerQuery,
) {
    let Some(emotes) = emotes else { return };
    for m in msgs.read() {
        let (Some(entity), Some(anim_id)) =
            (m.source, resolve_anim_emote(m.kind, |id| emotes.anim(id)))
        else {
            continue;
        };
        let (store, movement, remote, engaged, casting) = units
            .get(entity)
            .unwrap_or((None, None, None, false, false));
        if !play_eligible(store, movement, remote, engaged, casting, anim_id) {
            debug!("emote_anim: suppressed anim {anim_id} for {entity:?}");
            continue;
        }
        out.write(EmoteAnim {
            entity,
            anim_id: anim_id as u16,
            seq: play_seq.next(),
            via_player: true,
            play: Default::default(),
        });
    }
}

/// The posture half of the gate, which both producers apply (the `SMSG_EMOTE` handler, `0x6cfe70`,
/// and the gesture dispatcher): only sleep (stand state 3) or swimming suppresses; a seated
/// performer plays, masked to waist-up downstream.
pub(super) fn receive_eligible(stand_state: u8, swimming: bool) -> bool {
    stand_state != 3 && !swimming
}

/// The shared player's half (`0x73ab90`): no play while channeling, while a cast's precast anim
/// holds (`[unit+0xa38] & 0x400`, `0x73abf9`, here [`CastHold`]) or in combat. LiftOff (192) and
/// Land (200) skip the combat test alone: the channel and cast tests run first. Its already-armed
/// test is the driver's `armed_id`.
fn player_eligible(anim_id: u32, channeling: bool, casting: bool, in_combat: bool) -> bool {
    let exempt = anim_id == u32::from(select::LIFT_OFF) || anim_id == u32::from(select::LAND);
    !channeling && !casting && (exempt || !in_combat)
}

/// The whole gate for one unit, as both producers call it; `engaged` stands for the client's
/// auto-attack target `[unit+0xa20]`.
pub(super) fn play_eligible(
    store: Option<&ObjectStore>,
    movement: Option<&MovementState>,
    remote: Option<&RemoteMotion>,
    engaged: bool,
    casting: bool,
    anim_id: u32,
) -> bool {
    let fields = store.map(|s| &s.0);
    let stand_state = fields.map_or(0, |f| f.unit_stand_state());
    let swimming = movement
        .map(|m| m.flags)
        .or_else(|| remote.map(|r| r.flags))
        .is_some_and(|w| w.intersects(move_flags::SWIMMING));
    let channeling = fields.is_some_and(|f| f.unit_channel_spell() != 0);
    let in_combat = engaged || fields.is_some_and(|f| f.unit_flags() & UNIT_FLAGS_COMBAT_BIT != 0);
    receive_eligible(stand_state, swimming)
        && player_eligible(anim_id, channeling, casting, in_combat)
}

/// Our own unit's inputs to `DoEmote`'s local-play gate.
#[derive(Clone, Copy, Default)]
pub(crate) struct LocalPlay {
    /// The shared dead test: health 0, `UNIT_DYNFLAG_DEAD` or stand state 7.
    pub(crate) reads_dead: bool,
    pub(crate) stand_state: u8,
    pub(crate) move_flags: MoveFlags,
    pub(crate) vertical_speed: f32,
    /// On a flying server spline (a taxi), which exempts the turn-shuffle test.
    pub(crate) flying: bool,
    /// The loot-kneel latch with its kneeling target.
    pub(crate) loot_kneel: bool,
    pub(crate) channeling: bool,
    /// A cast's precast anim holds (`[+0xa38] & 0x400`), [`CastHold`].
    pub(crate) casting: bool,
    /// The auto-attack target `[+0xa20]` alone, not the combat flag bit.
    pub(crate) engaged: bool,
}

/// Move flags that void the turn-shuffle test: HOVER and SWIMMING.
const SHUFFLE_VOID: MoveFlags = move_flags::HOVER.union(move_flags::SWIMMING);

/// The gate on `DoEmote`'s local play: the emote plays at once only while a direction key is held,
/// and every other case waits for the server's `SMSG_EMOTE`. It refuses the dead, a unit both
/// jumping and falling far, a jump with vertical speed, a kneeling looter, a channel, a held cast
/// anim (`0x724499`, the bit alone), an auto-attack target, a turn shuffle (approximated) and any
/// stand state but 0 (and the cached `[+0x9f8]`, which tracks it). The turn-shuffle test
/// approximates the reference's, which also exempts on the armed id, exempts on `a38 & 0xc` and
/// fires on the mouse-turn latch `a38 & 0x1800`. The ranged auto-repeat test needs sheath state 2,
/// which the stow `DoEmote` runs first has cleared.
pub(crate) fn local_play_eligible(i: &LocalPlay) -> bool {
    let f = i.move_flags;
    let turning = f.intersects(move_flags::LEFT | move_flags::RIGHT);
    let shuffling = turning && !i.flying && !f.intersects(SHUFFLE_VOID);
    !i.reads_dead
        && !(f.intersects(move_flags::FALLING) && f.intersects(move_flags::FALLING_FAR))
        && (!f.intersects(move_flags::FALLING) || i.vertical_speed == 0.0)
        && f.intersects(move_flags::ANY_MOVE)
        && !i.loot_kneel
        && !i.channeling
        && !i.casting
        && !i.engaged
        && !shuffling
        && i.stand_state == 0
}

/// The flag half of the in-combat test (`UNIT_FIELD_FLAGS` bit 11); the other half is the
/// auto-attack target. vmangos marks combat with `0x80000` and sets `0x800` only on a pet or
/// charmed unit (`Unit.cpp:6170-6173`), so there the attack target carries the gate.
const UNIT_FLAGS_COMBAT_BIT: u32 = 0x800;

/// A `Text` emote's animation arrives as its own `SMSG_EMOTE`.
fn resolve_anim_emote(kind: EmoteKind, lookup: impl Fn(u32) -> Option<u32>) -> Option<u32> {
    match kind {
        EmoteKind::Anim(id) => lookup(id),
        EmoteKind::Text { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_anim_kind_resolves_and_only_through_the_catalog() {
        let lookup = |id: u32| if id == 3 { Some(66) } else { None };
        assert_eq!(resolve_anim_emote(EmoteKind::Anim(3), lookup), Some(66));
        let text = EmoteKind::Text {
            text_id: 101,
            file_index: 0,
        };
        assert_eq!(resolve_anim_emote(text, lookup), None);
        // An id the catalog lacks (AnimID 0 included) stays `None`.
        assert_eq!(resolve_anim_emote(EmoteKind::Anim(999), lookup), None);
    }

    // ── The receive-side posture gate ──
    #[test]
    fn sleep_suppresses_the_receive_side_anim() {
        assert!(!receive_eligible(3, false));
    }

    #[test]
    fn swimming_suppresses_the_receive_side_anim() {
        assert!(!receive_eligible(0, true));
    }

    #[test]
    fn channeling_or_combat_suppresses_the_play() {
        assert!(
            player_eligible(66, false, false, false),
            "idle and out of combat plays"
        );
        assert!(
            !player_eligible(66, true, false, false),
            "channeling suppresses"
        );
        assert!(
            !player_eligible(66, false, false, true),
            "in combat suppresses"
        );
    }

    /// A held precast anim refuses before the combat test, so it refuses LiftOff and Land too.
    #[test]
    fn a_held_cast_anim_refuses_the_play_lift_off_and_land_included() {
        for id in [66, 192, 200] {
            assert!(!player_eligible(id, false, true, false), "{id}");
        }
        assert!(
            !play_eligible(None, None, None, false, true, 66),
            "the whole gate"
        );
        assert!(play_eligible(None, None, None, false, false, 66));
    }

    /// LiftOff (192) and Land (200) skip the combat test, not the channel.
    #[test]
    fn lift_off_and_land_play_in_combat_but_not_while_channeling() {
        assert!(
            player_eligible(192, false, false, true),
            "LiftOff in combat"
        );
        assert!(player_eligible(200, false, false, true), "Land in combat");
        assert!(
            !player_eligible(66, false, false, true),
            "any other id refuses"
        );
        assert!(
            !player_eligible(193, false, false, true),
            "the neighbours refuse"
        );
        assert!(
            !player_eligible(192, true, false, true),
            "channeling still refuses"
        );
    }

    /// The attack-target half of the in-combat test (`[+0xa20]`, from ATTACKSTART to ATTACKSTOP)
    /// refuses on its own: on vmangos the flag half never fires for a fighting player or creature.
    #[test]
    fn an_engaged_unit_refuses_the_play_without_the_flag_bit() {
        assert!(
            play_eligible(None, None, None, false, false, 66),
            "idle, no store: plays"
        );
        assert!(
            !play_eligible(None, None, None, true, false, 66),
            "engaged: refused"
        );
        assert!(
            play_eligible(None, None, None, true, false, 192),
            "engaged LiftOff"
        );
        assert!(
            play_eligible(None, None, None, true, false, 200),
            "engaged Land"
        );
    }

    fn moving() -> LocalPlay {
        LocalPlay {
            move_flags: move_flags::FORWARD,
            ..Default::default()
        }
    }

    #[test]
    fn a_local_emote_plays_only_while_a_direction_key_is_held() {
        assert!(local_play_eligible(&moving()));
        for dir in [
            move_flags::BACKWARD,
            move_flags::STRAFE_LEFT,
            move_flags::STRAFE_RIGHT,
        ] {
            let i = LocalPlay {
                move_flags: dir,
                ..moving()
            };
            assert!(local_play_eligible(&i), "{dir:#x}");
        }
        assert!(
            !local_play_eligible(&LocalPlay::default()),
            "standing still"
        );
        let turn_only = LocalPlay {
            move_flags: move_flags::LEFT,
            ..Default::default()
        };
        assert!(!local_play_eligible(&turn_only), "turning in place");
    }

    #[test]
    fn each_local_play_gate_refuses_on_its_own() {
        let base = moving();
        let refused = [
            LocalPlay {
                reads_dead: true,
                ..base
            },
            LocalPlay {
                stand_state: 1,
                ..base
            },
            LocalPlay {
                loot_kneel: true,
                ..base
            },
            LocalPlay {
                channeling: true,
                ..base
            },
            LocalPlay {
                casting: true,
                ..base
            },
            LocalPlay {
                engaged: true,
                ..base
            },
            // Both jumping and falling far.
            LocalPlay {
                move_flags: move_flags::FORWARD | move_flags::FALLING | move_flags::FALLING_FAR,
                ..base
            },
            // A jump still rising.
            LocalPlay {
                move_flags: move_flags::FORWARD | move_flags::FALLING,
                vertical_speed: 3.0,
                ..base
            },
            // Turning while moving is a turn shuffle.
            LocalPlay {
                move_flags: move_flags::FORWARD | move_flags::RIGHT,
                ..base
            },
        ];
        for (n, i) in refused.iter().enumerate() {
            assert!(!local_play_eligible(i), "case {n}");
        }
        // A jump whose vertical speed reads exactly 0.0 (a step-off fall's first tick), and a turn while swimming or on a flying spline, pass.
        for i in [
            LocalPlay {
                move_flags: move_flags::FORWARD | move_flags::FALLING,
                ..base
            },
            LocalPlay {
                move_flags: move_flags::FORWARD | move_flags::RIGHT | move_flags::SWIMMING,
                ..base
            },
            LocalPlay {
                move_flags: move_flags::FORWARD | move_flags::RIGHT,
                flying: true,
                ..base
            },
        ] {
            assert!(local_play_eligible(&i));
        }
    }

    /// The real system over a [`CastHold`]: a `SMSG_EMOTE` on a casting unit arms nothing, and the
    /// same message plays once the hold clears.
    #[test]
    fn an_emote_over_a_cast_hold_plays_only_after_it_clears() {
        const WAVE: u32 = 3;
        let mut app = App::new();
        app.init_resource::<crate::creature_anim::PlaySeq>()
            .insert_resource(EmoteSounds(
                benilla_formats::EmoteSoundCatalog::default().with_row(WAVE, 67, 0),
            ))
            .add_message::<EmoteMessage>()
            .add_message::<EmoteAnim>()
            .add_systems(Update, emote_to_anim);
        let unit = app
            .world_mut()
            .spawn(CastHold {
                anim_id: 54,
                spell_id: 133,
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
            })
            .id();
        let emote = |app: &mut App| {
            app.world_mut().write_message(EmoteMessage {
                guid: 7,
                source: Some(unit),
                kind: EmoteKind::Anim(WAVE),
            });
            app.update();
            app.world_mut()
                .resource_mut::<bevy::ecs::message::Messages<EmoteAnim>>()
                .drain()
                .count()
        };
        assert_eq!(emote(&mut app), 0, "the hold refuses it");
        app.world_mut().entity_mut(unit).remove::<CastHold>();
        assert_eq!(emote(&mut app), 1, "cleared, it plays");
    }

    #[test]
    fn merely_seated_is_not_suppressed_on_receive() {
        // Unlike the send-side gate, every seated state passes; only sleep does not.
        for stand_state in [0u8, 1, 2, 4, 5, 6, 8] {
            assert!(
                receive_eligible(stand_state, false),
                "stand_state {stand_state}"
            );
        }
    }
}
