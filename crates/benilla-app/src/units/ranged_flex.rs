//! The ranged weapon prop's own animation: a bow's limbs bend, a gun fires its muzzle blast.
//!
//! The reference keeps the equipped ranged weapon's M2 instance in the unit at `[+0xb40]` and arms
//! that model's own animation from two keys on the body clip:
//!
//! - `$BWP` (LoadBow 105 at 0.434 s, LoadRifle 106 at 0.433 s): if the prop owns 160 BowPull (a
//!   presence test it bails on), play it at a rate that fits its length into the body clip's
//!   remaining time.
//! - `$BWR` (AttackBow 46 at 0.033 s, AttackRifle 49 at 0.000 s) forks on the BehaviorID of the
//!   unit's torso anim ([`ranged_release`]): a bow anim (46, 105, 109) on a body with HandArrow
//!   arms 0 Stand, the drawn limbs relaxing; a rifle anim (49, 106, 110, guns and crossbows) on a
//!   body with Bullet arms 161 BowRelease (`push 0xa1`).
//!
//! The rifle arm is the gun's muzzle blast. A firearm M2 authors only Stand and BowRelease:
//! `Firearm_2H_Rifle_A_01.m2`'s seven emitters hold a flat rate in every sequence and key only
//! their enabled gate (the `u8` step track at `def+0x1dc`), shut across Stand and open from the
//! head of 161 for 34 ms to 334 ms each. Bone 2, parent of all seven, is keyed +90° about Y in 161,
//! aiming the blast down the barrel. 21 of the 22 firearms author 161, 25 bows and crossbows author
//! 160 and 161, and no other weapon model authors either.
//!
//! Only four sites arm `[+0xb40]`: those three and the un-nock reset. Thrown and wand (107, 111,
//! 112) match neither `$BWR` arm, so they get no prop animation.
//!
//! Both `$BWR` arms are gated by the unit's `[+0xac]`, the queue of missiles awaiting release
//! ([`crate::units::entities::PendingMissiles`]): `$BWR` reads it before the launcher drains it, so
//! no queued missile means no flex, and the flex runs ahead of the drain.

use bevy::prelude::*;

use benilla_assets::ModelAnimations;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};

use crate::units::creature_anim::AnimSoundEvent;

/// `AnimationData.dbc` 160 BowPull, the prop clip `$BWP` arms.
pub(crate) const BOW_PULL: u16 = 160;
/// `AnimationData.dbc` 161 BowRelease, the prop clip the rifle arm of `$BWR` plays: a firearm's
/// muzzle blast. A bow authors it but never reaches it from here.
pub(crate) const BOW_RELEASE: u16 = 161;
/// Animation 0 Stand, the model-load default: what the bow arm of `$BWR` plays and the un-nock
/// reset re-arms.
const STAND: u16 = 0;

/// The BehaviorIDs of a bow shooter's torso (`0x71da84`..`0x71da8e`).
const BOW_FAMILY: [u16; 3] = [46, 105, 109]; // AttackBow · LoadBow · HoldBow
/// The BehaviorIDs of a rifle shooter's torso, guns and crossbows (`0x71dac4`..`0x71dace`).
const RIFLE_FAMILY: [u16; 3] = [49, 106, 110]; // AttackRifle · LoadRifle · HoldRifle

/// The `$BWR` fork on the body with a projectile queued: the unit's torso anim (`0x717260` at
/// `0x732e5e`) is a bow anim by its `AnimationData` BehaviorID (`0x71da60` at `0x732e63`) on a body
/// with HandArrow (`0x732e74`), else a rifle anim (`0x71daa0` at `0x732ecd`) on one with Bullet
/// (`0x732ede`), giving the attachment the release latches and the prop clip it arms; neither
/// latches the key's own position and arms no prop (`0x732f2f`).
pub(crate) fn ranged_release(
    unit: Entity,
    torsos: &TorsoQuery,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
    bones: Option<&crate::units::entities::BoneAttach>,
) -> Option<(u16, u16)> {
    use crate::units::entities::attach_id::{BULLET, HAND_ARROW};
    let torso = torsos
        .get(unit)
        .ok()
        .and_then(|(drv, player, anims)| drv.torso_anim(player, anims))?;
    // The row's BehaviorID (`[row+0x18]`, `0x71da81`); no row answers neither (`0x71da93`), and
    // until `AnimationData.dbc` loads the id stands for itself.
    let behavior = match catalog {
        Some(c) => c.behavior(torso)?,
        None => torso,
    };
    let has = |id: u16| bones.is_some_and(|b| b.points.contains_key(&id));
    if BOW_FAMILY.contains(&behavior) && has(HAND_ARROW) {
        Some((HAND_ARROW, STAND))
    } else if RIFLE_FAMILY.contains(&behavior) && has(BULLET) {
        Some((BULLET, BOW_RELEASE))
    } else {
        None
    }
}

/// A unit's torso anim inputs, the driver and the two-slot player (`0x717260`).
pub(crate) type TorsoQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static crate::units::creature_anim::AnimDriver,
        &'static AnimPlayer,
        &'static ModelAnimations,
    ),
    Without<RangedProp>,
>;

/// A body whose key bone plays `id`, the torso [`ranged_release`] reads, for a reader's test.
#[cfg(test)]
pub(crate) fn torso_playing(id: u16) -> impl Bundle {
    let clip = benilla_assets::AnimClip {
        anim_id: id,
        seq_index: 0,
        looping: false,
        duration: 1.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: true,
        outgoing_clamps: false,
    };
    let mut player = AnimPlayer::default();
    player.arm_bone(
        1,
        0,
        &clip,
        ArmParams {
            requested_id: Some(id),
            ..Default::default()
        },
        &AnimClock::at(0),
    );
    (
        crate::units::creature_anim::AnimDriver::on_torso(0, id),
        player,
        ModelAnimations {
            clips: vec![clip],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: std::sync::Arc::new(benilla_assets::PoseSource {
                upper_bone: Some(1),
                ..Default::default()
            }),
        },
    )
}

/// The unit's equipped ranged weapon prop, benilla's unit `[+0xb40]`: on the prop root when the
/// ranged display's model authors 160 or 161, absent for every other held item.
#[derive(Component)]
pub(crate) struct RangedProp {
    /// The wearer: the `$BWP`/`$BWR` keys arrive on its timeline, not the prop's.
    pub(crate) owner: Entity,
}

/// Arms the prop's clip from the wearer's `$BWP`/`$BWR` keys, in the scene walk's key handlers
/// ahead of [`crate::units::creature_anim::drive_nock_latch`], the other half of the same reference
/// handlers (`$BWP`: prop arm, then ammo attach; `$BWR`: prop arm, release latch, then ammo
/// detach). The key walk runs ahead of the scene's animate (`0x821a20` at `0x79ac13`), which poses
/// the arm and samples the batch's alpha on the sequence it armed this frame.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(crate) fn flex_ranged_props(
    mut events: MessageReader<AnimSoundEvent>,
    props: Query<(Entity, &RangedProp)>,
    // Disjoint from `props_mut` by the filter: a unit is never its own ranged prop.
    wearers: Query<(&AnimPlayer, &ModelAnimations), Without<RangedProp>>,
    mut props_mut: Query<
        (
            &mut AnimPlayer,
            &ModelAnimations,
            Option<&mut crate::units::entities::ItemIdleRoll>,
        ),
        With<RangedProp>,
    >,
    bones: Query<&crate::units::entities::BoneAttach>,
    torsos: TorsoQuery,
    anim_data: Option<Res<crate::units::creature_anim::AnimData>>,
    // The `[+0xac]` gate, drained by `entities::missile::release_missiles` in the next display
    // update (`0x7343f7`), so this read sees the queue the key launches.
    pending: Res<crate::units::entities::PendingMissiles>,
    clock: Option<Res<AnimClock>>,
    time: Res<Time>,
) {
    // Inside the callback walk that fired the keys, whose arms start at the scene's now (`0x826bc2`).
    let clock = clock.map_or_else(|| AnimClock::from_time(&time), |c| *c);
    let clock = AnimClock::in_walk(clock.now_ms, clock.prev_ms);
    for ev in events.read() {
        let want = match &ev.ident {
            b"$BWP" => Some(BOW_PULL),
            // No projectile waiting, no prop block. Only `$BWR` is gated; the nock-latch clear and
            // the ammo detach sit outside the skip, so `drive_nock_latch` stays ungated.
            b"$BWR" if !pending.releasing(ev.entity) => None,
            b"$BWR" => ranged_release(
                ev.entity,
                &torsos,
                anim_data.as_deref().map(|d| &d.0),
                bones.get(ev.entity).ok(),
            )
            .map(|(_, clip)| clip),
            _ => continue,
        };
        let Some(want) = want else { continue };
        // Found from the wearer, as `[+0xb40]` is: one ranged prop per unit.
        let Some((prop, _)) = props.iter().find(|(_, p)| p.owner == ev.entity) else {
            continue;
        };
        let Ok((mut player, anims, roll)) = props_mut.get_mut(prop) else {
            continue;
        };
        // `$BWP` is guarded by the direct "does the model author this id" test and bails on a miss,
        // confining BowPull to its 25 models. The `$BWR` arms have no guard: the reference first
        // substitutes through the model's `PlayableAnimationLookup`, and weapon models that author
        // neither flex clip bake both ids to Stand (571 of 571 shipped weapon models resolve), so a
        // rifle-family body holding a model without 161 re-arms Stand.
        let want = if want == BOW_PULL {
            if !anims.owns(BOW_PULL) {
                continue;
            }
            BOW_PULL
        } else {
            anims
                .playable_animation_lookup
                .get(want as usize)
                .map_or(want, |row| row.resolved_id)
        };
        let Some((clip_idx, clip)) = anims
            .clips
            .iter()
            .enumerate()
            .find(|(_, c)| c.anim_id == want)
        else {
            continue;
        };
        // A Stand with several variations is armed with variation −1 and blend on (`0x732eb9`,
        // `0x732ebf`): the roll picks one this frame and fades into it. BowPull's arm passes
        // variation 0 (`0x756165`) and clears the roll's mark. BowRelease's arm passes −1
        // (`0x732f1f`), but no ranged model has more than one BowRelease, so the head is the only
        // pick. Both keep the head and the snap below, and hold the roll once they are played.
        let roll = match roll {
            Some(mut roll) if want == STAND && roll.anim_id == STAND => {
                roll.rearm(clock);
                continue;
            }
            roll => roll,
        };
        // `$BWP` fits BowPull into the body clip's remaining time, so the draw ends with the Load
        // clip; read as `duration − seek` off the wearer's player. Both `$BWR` arms push a literal
        // 1.0 (`0x3f800000`).
        let speed = if want == BOW_PULL {
            // No time left means no flex that shot, not a flex at 1.0.
            let Some(left) = wearers
                .get(ev.entity)
                .ok()
                .and_then(|(p, a)| remaining(p, a, ev.anim_id, clock.now_ms))
                .filter(|left| *left > 0.0)
            else {
                continue;
            };
            (clip.duration / left).clamp(0.05, 20.0)
        } else {
            1.0
        };
        // Held only past BowPull's time check: with no time left 12340 skips the whole arm
        // (`0x75611d`-`0x756122`), so the Stand playing keeps rolling at its loop ends.
        if let Some(mut roll) = roll {
            roll.hold();
        }
        player.arm_bone(
            0,
            clip_idx as u16,
            clip,
            ArmParams {
                requested_id: Some(want),
                rate: speed,
                blend: false,
                ..Default::default()
            },
            &clock,
        );
        // `WOW_MOVE_TRACE_TAGS=flex`, on the `aev` key's clock: tells a key that never arrived, a
        // fork the other way and a missing clip apart.
        if benilla_assets::trace::enabled_for("flex") {
            benilla_assets::trace::line(
                "flex",
                &format!(
                    "{} unit={} body={} prop={prop} arm={want} speed={speed:.3}",
                    String::from_utf8_lossy(&ev.ident),
                    ev.entity,
                    ev.anim_id,
                ),
            );
        }
    }
}

/// The un-nock's reset: re-arms Stand unless the prop is releasing.
///
/// ```text
/// push -1 ; call <current id>  ; the prop's CURRENT requested animation id
/// cmp eax,0xa1                 ; 161 BowRelease
/// je <past the reset>          ; …then SKIP the reset
/// ```
///
/// It sits in the un-nock, which `$BWR` reaches every shot after its arm, so the guard keeps a
/// gun's blast alive. Here the un-nock is [`NockLatch`] leaving the wearer, on every `$BWR` and
/// every cancel path, read in the key handlers after the latch's. Its real use is a cancel
/// mid-draw: BowPull clamps, so this relaxes limbs at full draw.
pub(crate) fn reset_ranged_props_on_unnock(
    mut unnocked: RemovedComponents<crate::units::creature_anim::NockLatch>,
    props: Query<(Entity, &RangedProp)>,
    mut players: Query<
        (
            &mut AnimPlayer,
            &ModelAnimations,
            Option<&mut crate::units::entities::ItemIdleRoll>,
        ),
        With<RangedProp>,
    >,
    clock: Option<Res<AnimClock>>,
    time: Res<Time>,
) {
    // Inside the callback walk that fired the keys, whose arms start at the scene's now (`0x826bc2`).
    let clock = clock.map_or_else(|| AnimClock::from_time(&time), |c| *c);
    let clock = AnimClock::in_walk(clock.now_ms, clock.prev_ms);
    for owner in unnocked.read() {
        let Some((prop, _)) = props.iter().find(|(_, p)| p.owner == owner) else {
            continue;
        };
        let Ok((mut player, anims, roll)) = players.get_mut(prop) else {
            continue;
        };
        // The reference reads the current requested id, not clip time: a finished BowRelease still
        // reads 161 and is skipped.
        let releasing = player.root().is_some_and(|s| {
            s.requested_id == Some(BOW_RELEASE)
                || s.current
                    .clip
                    .and_then(|c| anims.clip(c))
                    .is_some_and(|c| c.anim_id == BOW_RELEASE)
        });
        if releasing {
            continue;
        }
        let Some((stand_idx, stand)) = anims
            .clips
            .iter()
            .enumerate()
            .find(|(_, c)| c.anim_id == STAND)
        else {
            continue;
        };
        // The reset passes variation −1 and blend on (`0x72b051`, `0x72b043`): a Stand with several
        // variations is rolled and faded into this frame.
        if let Some(mut roll) = roll.filter(|r| r.anim_id == STAND) {
            roll.rearm(clock);
            continue;
        }
        player.arm_bone(
            0,
            stand_idx as u16,
            stand,
            ArmParams {
                requested_id: Some(STAND),
                blend: false,
                ..Default::default()
            },
            &clock,
        );
    }
}

/// Seconds left in the wearer's playing clip for `anim_id`, the `$BWP` rate's denominator
/// (`0x756040`).
fn remaining(
    player: &AnimPlayer,
    anims: &ModelAnimations,
    anim_id: u16,
    now_ms: i64,
) -> Option<f32> {
    let slot = player.armed_bones().iter().find_map(|(_, state)| {
        let clip = anims.clip(state.current.clip?)?;
        (clip.anim_id == anim_id).then_some((clip, state.current))
    })?;
    Some(slot.0.duration - slot.1.sample_time_secs(now_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::AnimClip;

    fn clip(anim_id: u16, seq_index: usize, duration: f32, looping: bool) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index,
            looping,
            duration,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        }
    }

    /// A model's animation table with both lookups a real M2 carries: `animation_lookup` and
    /// `playable_animation_lookup` (every unauthored id resolving to Stand). With either empty,
    /// `owns()` answers `false` for an authored clip.
    fn anims(clips: Vec<AnimClip>) -> ModelAnimations {
        let top = clips.iter().map(|c| c.anim_id).max().unwrap_or(0) as usize;
        let mut animation_lookup = vec![0xffffu16; top + 1];
        let mut playable = vec![
            benilla_formats::PlayableAnim {
                resolved_id: STAND,
                dir_flags: 0,
            };
            top + 1
        ];
        for (i, c) in clips.iter().enumerate() {
            animation_lookup[c.anim_id as usize] = i as u16;
            playable[c.anim_id as usize].resolved_id = c.anim_id;
        }
        ModelAnimations {
            clips,
            playable_animation_lookup: playable,
            animation_lookup,
            global_bones: Vec::new(),
            first_seq: None,
            pose: std::sync::Arc::new(benilla_assets::PoseSource {
                upper_bone: Some(1),
                ..Default::default()
            }),
        }
    }

    /// A firearm prop, the real `Firearm_2H_Rifle_A_01.m2` shape: Stand looping, BowRelease
    /// clamped, no BowPull.
    fn gun() -> ModelAnimations {
        anims(vec![
            clip(STAND, 0, 0.333, true),
            clip(BOW_RELEASE, 1, 2.0, false),
        ])
    }

    /// A bow prop, `Bow_1H_Standard_A_01.m2`'s shape.
    fn bow() -> ModelAnimations {
        anims(vec![
            clip(STAND, 0, 0.033, false),
            clip(BOW_PULL, 1, 1.0, false),
            clip(BOW_RELEASE, 2, 0.166, false),
        ])
    }

    /// Spawns a wearer playing `body` and its prop, runs one key, and returns the prop's playing
    /// clip index and speed.
    fn fire(
        prop_anims: ModelAnimations,
        body: u16,
        body_clip: Option<(AnimClip, f32)>,
        tag: &[u8; 4],
    ) -> Option<(u16, f32)> {
        fire_on(prop_anims, body, body_clip, tag, shooter())
    }

    /// A body with both ranged attachments, HandArrow and Bullet.
    fn shooter() -> crate::units::entities::BoneAttach {
        use crate::units::entities::attach_id::{BULLET, HAND_ARROW};
        crate::units::entities::BoneAttach {
            points: [(HAND_ARROW, (0, Vec3::ZERO)), (BULLET, (0, Vec3::ZERO))].into(),
            markers: Default::default(),
        }
    }

    /// [`fire`] on a wearer with `bones`.
    fn fire_on(
        prop_anims: ModelAnimations,
        body: u16,
        body_clip: Option<(AnimClip, f32)>,
        tag: &[u8; 4],
        bones: crate::units::entities::BoneAttach,
    ) -> Option<(u16, f32)> {
        key(prop_anims, body, body_clip, tag, bones, None, body)
    }

    /// Spawns a wearer whose torso plays `body` (from `body_clip` when given) and its prop, runs
    /// one key carrying `key_anim` with `catalog` loaded, and returns the prop's playing clip index
    /// and speed.
    fn key(
        prop_anims: ModelAnimations,
        body: u16,
        body_clip: Option<(AnimClip, f32)>,
        tag: &[u8; 4],
        bones: crate::units::entities::BoneAttach,
        catalog: Option<benilla_formats::AnimDataCatalog>,
        key_anim: u16,
    ) -> Option<(u16, f32)> {
        let (app, prop) = key_app(
            prop_anims,
            body,
            body_clip,
            tag,
            bones,
            catalog,
            key_anim,
            (),
        );
        let player = app.world().entity(prop).get::<AnimPlayer>().unwrap();
        let slot = player.root()?.current;
        Some((slot.clip?, slot.rate))
    }

    /// [`key`]'s world after the key, with `extra` on the prop, and the prop.
    #[allow(clippy::too_many_arguments)] // the key's full input set
    fn key_app(
        prop_anims: ModelAnimations,
        body: u16,
        body_clip: Option<(AnimClip, f32)>,
        tag: &[u8; 4],
        bones: crate::units::entities::BoneAttach,
        catalog: Option<benilla_formats::AnimDataCatalog>,
        key_anim: u16,
        extra: impl Bundle,
    ) -> (App, Entity) {
        let mut app = App::new();
        app.add_message::<AnimSoundEvent>();
        app.init_resource::<crate::units::entities::PendingMissiles>();
        if let Some(catalog) = catalog {
            app.insert_resource(crate::units::creature_anim::AnimData(catalog));
        }
        app.init_resource::<Time>();
        app.init_resource::<benilla_assets::AnimRng>();
        app.add_systems(
            Update,
            (flex_ranged_props, crate::units::entities::roll_item_idle).chain(),
        );
        let mut wearer_player = AnimPlayer::default();
        let (body_clip, seek) =
            body_clip.map_or((clip(body, 0, 1.0, false), None), |(c, t)| (c, Some(t)));
        wearer_player.arm_bone(
            1,
            0,
            &body_clip,
            ArmParams {
                requested_id: Some(body),
                ..Default::default()
            },
            &AnimClock::at(0),
        );
        if let Some(seek) = seek {
            wearer_player.seek_bone_ms(1, (seek * 1000.0).round() as i32, 0);
        }
        let torso = crate::units::creature_anim::AnimDriver::on_torso(0, body);
        let wearer = app
            .world_mut()
            .spawn((wearer_player, anims(vec![body_clip]), torso, bones))
            .id();
        let prop = app
            .world_mut()
            .spawn((
                AnimPlayer::default(),
                prop_anims,
                RangedProp { owner: wearer },
                extra,
            ))
            .id();
        // A shot queued on the wearer opens the `[+0xac]` gate.
        crate::units::entities::PendingMissiles::queue_a_shot(&mut app, wearer);
        app.world_mut().write_message(AnimSoundEvent {
            entity: wearer,
            ident: *tag,
            data: 0,
            anim_id: key_anim,
            pos: None,
            effect: None,
        });
        app.update();
        (app, prop)
    }

    /// `$BWR` reads the torso anim (`0x717260` at `0x732e5e`), not the clip the key fired from, and
    /// tests its `AnimationData` BehaviorID (`[row+0x18]` at `0x71da81`, `0x71dac1`): a fly-tier row
    /// arms as its base, and with the table loaded an id with no row arms nothing (`0x71da93`).
    #[test]
    fn bwr_forks_on_the_torso_anims_behavior() {
        use benilla_formats::{AnimDataCatalog, AnimEntry};
        let row = |behavior, tier| AnimEntry {
            weapon_flags: 0,
            fallback: 0,
            flags: 0,
            behavior,
            tier,
        };
        let table = || {
            AnimDataCatalog::from_rows([
                (0, row(0, 0)),
                (46, row(46, 0)),
                (49, row(49, 0)),
                (300, row(46, 3)),
                (301, row(49, 3)),
            ])
        };
        let gun_release = Some(1u16);
        let bow_stand = Some(0u16);
        let at = |prop, torso, catalog, key_anim| {
            key(prop, torso, None, b"$BWR", shooter(), catalog, key_anim).map(|(c, _)| c)
        };
        assert_eq!(
            at(gun(), 301, Some(table()), 301),
            gun_release,
            "rifle tier row"
        );
        assert_eq!(
            at(bow(), 300, Some(table()), 300),
            bow_stand,
            "bow tier row"
        );
        assert_eq!(
            at(gun(), 301, None, 301),
            None,
            "no table: 301 is its own id"
        );
        assert_eq!(
            at(gun(), 49, Some(table()), 0),
            gun_release,
            "the torso's anim decides, not the key's clip"
        );
        assert_eq!(
            at(gun(), 0, Some(table()), 49),
            None,
            "a Stand torso arms nothing"
        );
        assert_eq!(
            at(gun(), 302, Some(table()), 302),
            None,
            "no row arms nothing"
        );
    }

    /// `$BWR` forks on the body's weapon family: a gun plays BowRelease, a bow Stand.
    #[test]
    fn bwr_forks_the_prop_clip_on_the_bodys_weapon_family() {
        // AttackRifle(49) → 161 on the gun.
        assert_eq!(
            fire(gun(), 49, None, b"$BWR"),
            Some((1, 1.0)),
            "a rifle-family body clip fires the prop's BowRelease at the literal 1.0"
        );
        // AttackBow(46) → Stand(0) on the bow.
        assert_eq!(
            fire(bow(), 46, None, b"$BWR").map(|(c, _)| c),
            Some(0),
            "a bow-family body clip relaxes the prop to Stand, NOT to its authored 161"
        );
        // The Load/Hold ids are in the same two sets.
        assert_eq!(
            fire(gun(), 106, None, b"$BWR").map(|(c, _)| c),
            Some(1),
            "LoadRifle is in the rifle family"
        );
        // Neither family: the reference touches no prop at all.
        assert_eq!(
            fire(gun(), 0, None, b"$BWR"),
            None,
            "a body clip in neither family leaves the prop alone"
        );
    }

    /// A bow clip arms only on a body with HandArrow (`0x732e74`), a rifle clip only on one with
    /// Bullet (`0x732ede`); a bow body without HandArrow fails the rifle test too (`0x732ecd`).
    #[test]
    fn bwr_arms_the_prop_only_on_a_body_with_its_attachment() {
        use crate::units::entities::attach_id::{BULLET, HAND_ARROW};
        let only = |id: u16| crate::units::entities::BoneAttach {
            points: [(id, (0, Vec3::ZERO))].into(),
            markers: Default::default(),
        };
        assert_eq!(fire_on(bow(), 46, None, b"$BWR", only(BULLET)), None);
        assert_eq!(fire_on(gun(), 49, None, b"$BWR", only(HAND_ARROW)), None);
        assert!(fire_on(bow(), 46, None, b"$BWR", only(HAND_ARROW)).is_some());
        assert!(fire_on(gun(), 49, None, b"$BWR", only(BULLET)).is_some());
    }

    /// No projectile queued, no arm: the same key and rifle body clip, with and without a queued
    /// shot.
    #[test]
    fn a_bwr_with_no_projectile_queued_arms_nothing() {
        let mut app = App::new();
        app.add_message::<AnimSoundEvent>();
        app.init_resource::<crate::units::entities::PendingMissiles>();
        app.init_resource::<Time>();
        app.add_systems(Update, flex_ranged_props);
        let wearer = app.world_mut().spawn((torso_playing(49), shooter())).id();
        let prop = app
            .world_mut()
            .spawn((AnimPlayer::default(), gun(), RangedProp { owner: wearer }))
            .id();
        let fire = |app: &mut App| {
            app.world_mut().write_message(AnimSoundEvent {
                entity: wearer,
                ident: *b"$BWR",
                data: 0,
                anim_id: 49,
                pos: None,
                effect: None,
            });
            app.update();
            app.world()
                .entity(prop)
                .get::<AnimPlayer>()
                .unwrap()
                .root()
                .and_then(|s| s.current.clip)
        };
        assert_eq!(
            fire(&mut app),
            None,
            "queue empty ⇒ the prop is not touched"
        );
        crate::units::entities::PendingMissiles::queue_a_shot(&mut app, wearer);
        assert_eq!(
            fire(&mut app),
            Some(1),
            "…and the same key arms 161 once a shot is queued"
        );
    }

    /// `$BWP` arms BowPull only on a model that authors it; no shipped firearm authors 160.
    #[test]
    fn bwp_pulls_only_a_prop_that_owns_bowpull() {
        // Both legs have time left in the body clip, so the firearm's `None` is the presence test.
        let load = |id: u16| Some((clip(id, 0, 1.0, false), 0.433));
        assert_eq!(
            fire(bow(), 105, load(105), b"$BWP").map(|(c, _)| c),
            Some(1),
            "a bow draws on the pull key"
        );
        assert_eq!(
            fire(gun(), 106, load(106), b"$BWP"),
            None,
            "a firearm owns no BowPull — the pull key arms nothing on it"
        );
        // No time left in the body clip ⇒ no flex that shot, not a flex at 1.0.
        assert_eq!(
            fire(bow(), 105, Some((clip(105, 0, 1.0, false), 1.0)), b"$BWP"),
            None,
            "a pull key at the very end of its Load clip arms nothing"
        );
    }

    /// HumanMale LoadBow(105) is 1.0 s and keys `$BWP` at 0.434 s, so a 1.0 s BowPull runs at about
    /// 1.767×.
    #[test]
    fn the_pull_is_rate_matched_to_the_rest_of_the_load_clip() {
        let load = clip(105, 0, 1.0, false);
        let (clip_idx, speed) = fire(bow(), 105, Some((load, 0.434)), b"$BWP").expect("armed");
        assert_eq!(clip_idx, 1);
        assert!(
            (speed - 1.0 / 0.566).abs() < 1e-3,
            "BowPull fits the 0.566 s left of LoadBow, got {speed}"
        );
    }

    /// The un-nock re-arms Stand unless the prop is releasing; the other way round, a gun's blast
    /// would die the frame it starts.
    #[test]
    fn the_unnock_resets_a_drawn_prop_but_never_a_releasing_one() {
        fn unnock(prop_anims: ModelAnimations, armed: u16) -> Option<u16> {
            let mut app = App::new();
            app.init_resource::<Time>();
            app.add_systems(Update, reset_ranged_props_on_unnock);
            let wearer = app
                .world_mut()
                .spawn(crate::units::creature_anim::NockLatch)
                .id();
            let mut player = AnimPlayer::default();
            let (clip_idx, clip) = prop_anims
                .clips
                .iter()
                .enumerate()
                .find(|(_, c)| c.anim_id == armed)
                .unwrap();
            player.arm_bone(
                0,
                clip_idx as u16,
                clip,
                ArmParams {
                    requested_id: Some(armed),
                    ..Default::default()
                },
                &AnimClock::at(0),
            );
            app.world_mut()
                .spawn((player, prop_anims, RangedProp { owner: wearer }));
            // The un-nock edge: the latch leaves the wearer.
            app.world_mut()
                .entity_mut(wearer)
                .remove::<crate::units::creature_anim::NockLatch>();
            app.update();
            let prop = app
                .world_mut()
                .query_filtered::<Entity, With<RangedProp>>()
                .iter(app.world())
                .next()
                .unwrap();
            let player = app.world().entity(prop).get::<AnimPlayer>().unwrap();
            player.root()?.current.clip
        }
        // A bow left at full draw by a cancel relaxes.
        assert_eq!(
            unnock(bow(), BOW_PULL),
            Some(0),
            "a cancel mid-draw returns the limbs to rest"
        );
        // A gun mid-blast is not touched.
        assert_eq!(
            unnock(gun(), BOW_RELEASE),
            Some(1),
            "the reset skips a prop that is releasing — otherwise the blast dies at birth"
        );
    }

    /// On the real chain: a firearm's muzzle blast is authored only on BowRelease(161).
    #[test]
    fn a_firearms_muzzle_blast_is_authored_only_on_bowrelease() {
        let data = benilla_formats::wow_data_or_skip!();
        let chain = benilla_formats::open_chain(&data).expect("open chain");
        let path = "Item\\ObjectComponents\\Weapon\\Firearm_2H_Rifle_A_01.m2";
        let bytes = benilla_formats::read_m2(&chain, path).expect("the rifle model");

        let seqs = benilla_formats::parse_m2_animations(&bytes);
        let ids: Vec<u16> = seqs.iter().map(|s| s.anim_id).collect();
        assert_eq!(
            ids,
            vec![STAND, BOW_RELEASE],
            "the rifle authors exactly Stand and BowRelease"
        );
        assert!(!seqs[1].looping, "BowRelease clamps — one blast per arm");

        let emitters = benilla_formats::parse_m2_particle_emitters(&bytes).expect("emitters");
        assert_eq!(emitters.len(), 7, "the muzzle bank");
        // Each emitter holds a constant rate in every sequence and keys only `enabled` (the track
        // at `def+0x1dc`, `u8`, step): 0 across Stand, 1 from the head of BowRelease for its own
        // window.
        for (i, em) in emitters.iter().enumerate() {
            assert!(
                em.timing.rate(Some(0), 0.0, 0.0) > 0.0,
                "emitter {i} holds a rate on Stand — it is the gate that is shut"
            );
            for step in 0..8 {
                let t = step as f32 * 0.04;
                assert!(
                    !em.timing.emitting(Some(0), t, 0.0),
                    "emitter {i} is gated shut on Stand (t={t})"
                );
            }
            assert!(
                em.timing.emitting(Some(1), 0.0, 0.0),
                "emitter {i} opens at the head of BowRelease — this is the blast"
            );
            // 1.0 s clears every window in the bank; the widest is the 334 ms smoke tail.
            assert!(
                !em.timing.emitting(Some(1), 1.0, 0.0),
                "emitter {i} is over well before BowRelease's 2 s band ends"
            );
        }
    }

    /// Bows and crossbows author both flex clips and a melee weapon neither, which pins the
    /// attach's `flexes` gate to data.
    #[test]
    fn only_ranged_weapon_models_author_the_flex_clips() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let ids = |path: &str, chain: &mut benilla_formats::Chain| -> Vec<u16> {
            let bytes =
                benilla_formats::read_m2(chain, path).unwrap_or_else(|e| panic!("{path}: {e}"));
            let mut v: Vec<u16> = benilla_formats::parse_m2_animations(&bytes)
                .iter()
                .map(|s| s.anim_id)
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        };
        assert_eq!(
            ids(
                "Item\\ObjectComponents\\Weapon\\Bow_1H_Standard_A_01.m2",
                &mut chain
            ),
            vec![STAND, BOW_PULL, BOW_RELEASE],
            "a bow draws AND releases"
        );
        assert_eq!(
            ids(
                "Item\\ObjectComponents\\Weapon\\Bow_2H_Crossbow_A_01.m2",
                &mut chain
            ),
            vec![STAND, BOW_PULL, BOW_RELEASE],
            "so does a crossbow — the rifle family plays its 161"
        );
        let sword = ids(
            "ITEM\\ObjectComponents\\WEAPON\\Sword_2H_AhnQiraj_D_01.m2",
            &mut chain,
        );
        assert!(
            !sword.contains(&BOW_PULL) && !sword.contains(&BOW_RELEASE),
            "a melee weapon authors no flex clip: {sword:?}"
        );
    }

    /// A bow whose Stand has two variations of equal frequency, at clips 0 and 3.
    fn bow_two_stands() -> ModelAnimations {
        let mut stand2 = clip(STAND, 3, 0.5, false);
        stand2.frequency = 0x4000;
        let mut a = bow();
        a.clips[0].frequency = 0x4000;
        a.clips.push(stand2);
        a
    }

    /// 12340 arms a ranged weapon's Stand with variation −1 at the bow arm of `$BWR` (`0x732eb9`)
    /// and the un-nock reset (`0x72b051`), so it rolls among Stand's variations; its
    /// BowPull with variation 0 (`0x756165`), which clears the roll's mark. Here the Stand arms
    /// re-arm the roll and BowPull holds it.
    #[test]
    fn a_ranged_weapons_stand_rearms_its_roll_and_bowpull_holds_it() {
        use crate::units::entities::ItemIdleRoll;
        let load = clip(105, 0, 1.0, false);
        let (app, prop) = key_app(
            bow_two_stands(),
            105,
            Some((load, 0.434)),
            b"$BWP",
            shooter(),
            None,
            105,
            ItemIdleRoll::new(STAND, AnimClock::at(0)),
        );
        let e = app.world().entity(prop);
        let armed = e
            .get::<AnimPlayer>()
            .unwrap()
            .root()
            .and_then(|s| s.current.clip);
        assert_eq!(armed, Some(1), "BowPull plays alone");
        assert!(
            !e.get::<AnimPlayer>()
                .unwrap()
                .root()
                .unwrap()
                .current
                .auto_vary,
            "…and clears the roll's mark: it rolls no Stand over BowPull"
        );

        let mut held = ItemIdleRoll::new(STAND, AnimClock::at(0));
        held.hold();
        let (app, prop) = key_app(
            bow_two_stands(),
            46,
            None,
            b"$BWR",
            shooter(),
            None,
            46,
            held,
        );
        let e = app.world().entity(prop);
        let expect = bow_two_stands()
            .pick_variation_index(STAND, benilla_assets::AnimRng::default().draw())
            .unwrap();
        let armed = e
            .get::<AnimPlayer>()
            .unwrap()
            .root()
            .and_then(|s| s.current.clip);
        assert_eq!(
            armed,
            Some(expect),
            "the bow arm of `$BWR` plays the rolled Stand"
        );
        assert!(
            e.get::<AnimPlayer>()
                .unwrap()
                .root()
                .unwrap()
                .current
                .auto_vary,
            "…marked to roll again at its loop ends"
        );
    }

    /// A `$BWP` with no time left in the body's Load clip skips BowPull's whole arm
    /// (`0x75611d`-`0x756122`), so the Stand's mark from its variation −1 arm stays and it keeps
    /// rolling: the roll is not held, and rolls its Stand this frame.
    #[test]
    fn a_skipped_bowpull_leaves_the_stand_rolling() {
        use crate::units::entities::ItemIdleRoll;
        let (app, prop) = key_app(
            bow_two_stands(),
            105,
            Some((clip(105, 0, 1.0, false), 1.0)),
            b"$BWP",
            shooter(),
            None,
            105,
            ItemIdleRoll::new(STAND, AnimClock::at(0)),
        );
        let e = app.world().entity(prop);
        let expect = bow_two_stands()
            .pick_variation_index(STAND, benilla_assets::AnimRng::default().draw())
            .unwrap();
        let armed = e
            .get::<AnimPlayer>()
            .unwrap()
            .root()
            .and_then(|s| s.current.clip);
        assert_eq!(armed, Some(expect), "no BowPull: the rolled Stand plays");
        assert!(
            e.get::<AnimPlayer>()
                .unwrap()
                .root()
                .unwrap()
                .current
                .auto_vary,
            "…since the roll was not held"
        );
    }

    /// The un-nock reset arms the ranged weapon's Stand with variation −1 and blend on (`0x72b051`,
    /// `0x72b043`, the arm at `0x72b057`), which marks the state again after BowPull's variation 0
    /// cleared it: a draw cancelled mid-pull re-arms the roll, which rolls a Stand the same frame
    /// and goes on rolling at its loop ends, rather than playing the first Stand with the roll held.
    #[test]
    fn a_cancelled_draw_rearms_the_stand_roll() {
        use crate::units::entities::ItemIdleRoll;
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<benilla_assets::AnimRng>();
        app.add_systems(
            Update,
            (
                reset_ranged_props_on_unnock,
                crate::units::entities::roll_item_idle,
            )
                .chain(),
        );
        let wearer = app
            .world_mut()
            .spawn(crate::units::creature_anim::NockLatch)
            .id();
        let bow_anims = bow_two_stands();
        // Mid-draw: BowPull plays and holds the roll.
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            1,
            &bow_anims.clips[1],
            ArmParams {
                requested_id: Some(BOW_PULL),
                ..Default::default()
            },
            &AnimClock::at(0),
        );
        let mut held = ItemIdleRoll::new(STAND, AnimClock::at(0));
        held.hold();
        let prop = app
            .world_mut()
            .spawn((player, bow_anims, RangedProp { owner: wearer }, held))
            .id();
        // The cancel: the latch leaves the wearer.
        app.world_mut()
            .entity_mut(wearer)
            .remove::<crate::units::creature_anim::NockLatch>();
        app.update();
        let expect = bow_two_stands()
            .pick_variation_index(STAND, benilla_assets::AnimRng::default().draw())
            .unwrap();
        let e = app.world().entity(prop);
        let armed = e
            .get::<AnimPlayer>()
            .unwrap()
            .root()
            .and_then(|s| s.current.clip);
        assert_eq!(
            armed,
            Some(expect),
            "the cancel plays the rolled Stand alone"
        );
        assert!(
            e.get::<AnimPlayer>()
                .unwrap()
                .root()
                .unwrap()
                .current
                .auto_vary,
            "…re-armed and rolled the same frame, so it rolls again at its loop ends"
        );
    }
}
