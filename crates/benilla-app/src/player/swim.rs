//! Swim mode: deep enough, the avatar leaves the floor and swims in 3D along its pitched facing.
//! The reference's decision latches `MOVEFLAG_SWIMMING` (`0x00200000`) on the depth over the feet
//! against 0.75 × the unit's collision height, with a 1/36-yd hysteresis; there is no wade flag
//! (`0x40000000` is HOVER).
//!
//! The swim itself is the movement block's ([`super::driven`]): the start and stop set the flag
//! (`0x989660`, `0x98bff0`) and the frame's resolve swims the body (`0x762e00`).

use bevy::prelude::*;

use benilla_world::world_point::{Subject, WorldPoint};

use super::{Player, GRAVITY};
use benilla_assets::coords::bevy_to_wow;

/// The share of the unit's collision height the water must cover to swim.
const SWIM_DEPTH_FRAC: f32 = 0.75;
/// The enter/leave band (yd): enter above `0.75·h`, leave below `0.75·h - 1/36`, hold between.
const SWIM_HYSTERESIS: f32 = 1.0 / 36.0;

/// The `UNIT_FIELD_FLAGS` bit that bars a unit from swimming whatever else it has (`0x4f53d8`).
const NO_SWIM_UNIT_FLAG: u32 = 0x4000;
/// The `UNIT_FIELD_FLAGS` bits that let a unit swim: `0x8` (`PLAYER_CONTROLLED`, on every player),
/// `0x800`, `0x10` and `0x8000` (a creature's swim permit). With none set, or with
/// [`NO_SWIM_UNIT_FLAG`], a unit can neither enter nor stay: the decision tests it on both legs.
const SWIM_UNIT_FLAGS: u32 = 0x8 | 0x800 | 0x10 | 0x8000;

/// Whether a unit may swim at all (`0x4f53d0`): false blocks entry and forces an exit.
pub(crate) fn may_swim(unit_flags: u32) -> bool {
    unit_flags & NO_SWIM_UNIT_FLAG == 0 && unit_flags & SWIM_UNIT_FLAGS != 0
}

/// The second flags word's bit that skips the swim decision outright (`0x730d1f`).
pub(crate) const SKIPS_SWIM_DECISION: u16 = 0x4;

/// The depth over the feet (yd) past which a unit swims: 0.75 × its own collision height
/// ([`crate::entities::CollisionHeight`]), about 1.52 yd for a human male and 0.86 for a gnome
/// female. Also the wade ceiling: wading is being in liquid without swimming.
pub(crate) fn swim_enter_depth(h: f32) -> f32 {
    SWIM_DEPTH_FRAC * h
}
/// The depth (yd) below which swimming stops, `0.75·h - 1/36`: the band is absolute, never scaled
/// by `h`.
pub(super) fn swim_exit_depth(h: f32) -> f32 {
    swim_enter_depth(h) - SWIM_HYSTERESIS
}

/// The Bevy-Y surface of any liquid over the feet: magma and slime are swum in like water. The
/// subject is the player, so its own interior claim picks which room's liquid answers.
pub(super) fn surface_over_feet(world: &WorldPoint, feet: Vec3) -> Option<f32> {
    let wow = bevy_to_wow(feet);
    world
        .liquid_at(Subject::Player, wow)
        .map(|hit| feet.y + (hit.surface_z - wow[2]))
}

/// Latches [`Player::swimming`] as the swim decision (`0x730d10`) does and returns it: enter on a
/// strict `depth > 0.75·h`, leave on `depth < 0.75·h - 1/36` or no liquid at all, unless flying
/// (`0x730e83`). Both legs ask that the mover may swim: its `UNIT_FIELD_FLAGS` admit it
/// ([`may_swim`]) and it rides no transport (`0x730d75`). Entry also waits out a rising launch
/// until its apex ([`rising`]). `now` is `Time::elapsed_secs`. Never touches [`Player::settling`],
/// the terrain streamer's.
pub(super) fn update_swimming(
    player: &mut Player,
    surface_y: Option<f32>,
    now: f32,
    unit_flags: u32,
) -> bool {
    // The second word's `0x4` skips the whole decision (`0x730d1f`).
    if player.modes.flags2 & SKIPS_SWIM_DECISION != 0 {
        return player.swimming;
    }
    let was = player.swimming;
    let can_swim = may_swim(unit_flags) && !player.on_transport();
    // No liquid reads as depth 0 (`0x730d42`), which enters nothing.
    let depth = surface_y.map(|surface| surface - player.pos.y);
    let h = player.collision_height.0;
    player.swimming = if player.swimming {
        player.flying || (depth.is_some_and(|d| d >= swim_exit_depth(h)) && can_swim)
    } else {
        depth.is_some_and(|d| d > swim_enter_depth(h)) && can_swim && !rising(player, now)
    };
    stop_pitch(player, was);
    player.swimming
}

/// Still rising from a launch (`0x986ea0`): falling with a take-off speed, and short of the apex,
/// `t < v0 / g` up-positive. A fall without a launch, or a downward one, never rises.
fn rising(player: &Player, now: f32) -> bool {
    player
        .airborne_since
        .is_some_and(|t0| player.jump_zspeed != 0.0 && now - t0 < player.jump_zspeed / GRAVITY)
}

/// The swim decision (`0x730d10`): the latch, and from `was` dry (`0x730db9`) the active mover's swim
/// start (`0x730de8` -> `0x721210`), whose Swimming trigger (`0x72123a`) runs once the commands apply.
pub(super) fn decide(
    player: &mut Player,
    surface_y: Option<f32>,
    now: f32,
    unit_flags: u32,
    was: bool,
    commands: &mut Commands,
) -> bool {
    let swimming = update_swimming(player, surface_y, now, unit_flags);
    if swimming && !was {
        crate::tutorial::swim_start(commands);
    }
    swimming
}

/// The swim status's edge runs the usable update (`0x730f1e`), behind the swim start's trigger.
pub(super) fn status_edge(commands: &mut Commands, was: bool, swimming: bool) {
    if swimming != was {
        commands.queue(|world: &mut World| {
            crate::ui_action::usable_cache::step(crate::ui_action::usable_cache::Pass::Full)(world);
            crate::ui_script::live::fire_handler_events(world);
        });
    }
}

/// A depth-driven stop zeroes the mover pitch, which water walking reads on land: the swim stop is
/// the pitch's only zeroing writer. A breach keeps its aim, as the mover's jump clears SWIMMING.
fn stop_pitch(player: &mut Player, was: bool) {
    if was && !player.swimming {
        player.mover_pitch = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The swim jump's take-off speed, `0xc1118c48` down-positive (`0x9883f0`).
    const SWIM_JUMP_SPEED: f32 = 9.096_748;

    /// `CreatureModelData.collisionHeight × displayScale` for three shipped bodies, as
    /// `benilla_formats`' `collision_height_is_the_m2_collision_box` pins them.
    const HUMAN_MALE: f32 = 2.031;
    const GNOME_FEMALE: f32 = 1.150; // 1.000 column × 1.15 display scale
    const NIGHT_ELF_MALE: f32 = 2.438;
    /// `PLAYER_CONTROLLED`, on every player.
    const PLAYER: u32 = 0x8;

    fn player_at(y: f32) -> Player {
        player_of_height(y, HUMAN_MALE)
    }

    fn player_of_height(y: f32, h: f32) -> Player {
        Player {
            pos: Vec3::new(0.0, y, 0.0),
            collision_height: crate::entities::CollisionHeight(h),
            ..Default::default()
        }
    }

    /// `0x4000` refuses first, then any one of `0x8`, `0x800`, `0x10` admits, else `0x8000`
    /// (`0x4f53d0`).
    #[test]
    fn the_swim_gate_refuses_0x4000_and_admits_four_bits() {
        for bit in [0x8, 0x800, 0x10, 0x8000] {
            assert!(may_swim(bit), "any one admits ({bit:#x})");
            assert!(!may_swim(bit | 0x4000), "0x4000 refuses over {bit:#x}");
        }
        assert!(!may_swim(0), "no flags at all walks the lakebed");
        assert!(!may_swim(!(0x8 | 0x800 | 0x10 | 0x8000)));
    }

    /// A unit that may not swim neither enters nor stays, and neither does one on a transport
    /// (`0x730d75`).
    #[test]
    fn a_unit_that_may_not_swim_or_rides_a_transport_leaves_the_water() {
        let deep = Some(swim_enter_depth(HUMAN_MALE) + 1.0);
        let mut p = player_at(0.0);
        assert!(!update_swimming(&mut p, deep, 0.0, PLAYER | 0x4000));
        assert!(update_swimming(&mut p, deep, 0.0, PLAYER));
        assert!(
            !update_swimming(&mut p, deep, 0.0, PLAYER | 0x4000),
            "and stops"
        );
        let mut rider = player_at(0.0);
        rider.ride = Some(super::super::state::PlayerRide {
            entity: Entity::PLACEHOLDER,
            guid: 0x1F,
            local_pos: Vec3::ZERO,
            boat_yaw: 0.0,
        });
        assert!(!update_swimming(&mut rider, deep, 0.0, PLAYER));
        rider.swimming = true;
        assert!(!update_swimming(&mut rider, deep, 0.0, PLAYER), "and stops");
        // A vehicle's seat is a transport as well.
        let mut seated = player_at(0.0);
        seated.seat = Some(super::super::state::SeatHold {
            pose: benilla_protocol::messages::TransportPose {
                guid: 0x20,
                pos: benilla_protocol::wire::Vector3d {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                orientation: 0.0,
                seat: 1,
            },
            yaw: 0.0,
            fixed: false,
        });
        for swimming in [false, true] {
            seated.swimming = swimming;
            assert!(!update_swimming(&mut seated, deep, 0.0, PLAYER));
        }
    }

    /// A flying swimmer keeps swimming out of the water (`0x730e83`).
    #[test]
    fn a_flying_swimmer_is_never_stopped() {
        let mut p = player_at(0.0);
        p.swimming = true;
        p.flying = true;
        assert!(update_swimming(&mut p, None, 0.0, PLAYER));
        p.flying = false;
        assert!(!update_swimming(&mut p, None, 0.0, PLAYER));
    }

    #[test]
    fn swim_entry_and_exit_hysteresis() {
        for h in [HUMAN_MALE, GNOME_FEMALE, NIGHT_ELF_MALE] {
            assert!((swim_enter_depth(h) - swim_exit_depth(h) - 1.0 / 36.0).abs() < 1e-6);
            assert!((swim_enter_depth(h) - 0.75 * h).abs() < 1e-6);
        }

        let (enter, exit) = (swim_enter_depth(HUMAN_MALE), swim_exit_depth(HUMAN_MALE));
        let mut p = player_at(0.0); // feet at 0, so the surface height is the depth
        let mid_band = (enter + exit) * 0.5;
        assert!(
            !update_swimming(&mut p, Some(enter), 0.0, PLAYER),
            "exactly at the enter depth does not yet swim (strict >)"
        );
        assert!(
            !update_swimming(&mut p, Some(mid_band), 0.0, PLAYER),
            "a depth in the band, entered from walking, stays walking"
        );
        assert!(
            update_swimming(&mut p, Some(enter + 0.01), 0.0, PLAYER),
            "past the enter depth starts swimming"
        );
        assert!(
            update_swimming(&mut p, Some(mid_band), 0.0, PLAYER),
            "the same in-band depth, now entered from swimming, keeps swimming (hysteresis)"
        );
        assert!(
            !update_swimming(&mut p, Some(exit - 0.01), 0.0, PLAYER),
            "dropping below the leave threshold returns to walking"
        );
        assert!(update_swimming(&mut p, Some(enter + 0.5), 0.0, PLAYER));
        assert!(
            !update_swimming(&mut p, None, 0.0, PLAYER),
            "no liquid over the feet stops swimming (the binary's inLiquid == 0 → STOP)"
        );
    }

    /// The second word's `0x4` skips the decision in both directions (`0x730d1f`); the main word's
    /// `DISABLE_GRAVITY` does not.
    #[test]
    fn the_second_word_s_0x4_skips_the_water_decision_in_both_directions() {
        let mut swimmer = player_at(0.0);
        swimmer.swimming = true;
        swimmer.modes.flags2 = 0x4;
        assert!(
            update_swimming(&mut swimmer, None, 0.0, PLAYER),
            "no liquid stops nothing"
        );
        let mut dry = player_at(0.0);
        dry.modes.flags2 = 0x4;
        let deep = Some(swim_enter_depth(HUMAN_MALE) + 1.0);
        assert!(
            !update_swimming(&mut dry, deep, 0.0, PLAYER),
            "nor does depth start"
        );
        swimmer.modes.flags2 = 0;
        swimmer.modes.levitating = true;
        assert!(
            !update_swimming(&mut swimmer, None, 0.0, PLAYER),
            "gravity is no skip"
        );
    }

    #[test]
    fn the_latch_leaves_the_settle_hold_alone() {
        for (surface, name) in [
            (Some(swim_enter_depth(HUMAN_MALE) + 1.0), "swim depth"),
            (Some(swim_exit_depth(HUMAN_MALE) - 0.5), "wading depth"),
            (None, "dry land"),
        ] {
            let mut p = player_at(0.0);
            p.settling = true;
            update_swimming(&mut p, surface, 0.0, PLAYER);
            assert!(p.settling, "{name} must leave the hold to the streamer");
        }
    }

    /// A launch blocks entry until its apex, `t < v0 / g` (`0x986ea0`), whatever its velocity
    /// reads; a fall without a launch speed never blocks.
    #[test]
    fn a_launch_blocks_the_swim_start_until_its_apex() {
        let apex = SWIM_JUMP_SPEED / GRAVITY;
        let deep = Some(swim_enter_depth(HUMAN_MALE) + 1.0);
        let launched = || {
            let mut p = player_at(0.0);
            p.airborne_since = Some(0.0);
            p.jump_zspeed = SWIM_JUMP_SPEED;
            p
        };
        assert!(
            !update_swimming(&mut launched(), deep, apex * 0.5, PLAYER),
            "half way up"
        );
        assert!(
            !update_swimming(&mut launched(), deep, apex - 1e-3, PLAYER),
            "just short of the apex"
        );
        assert!(
            update_swimming(&mut launched(), deep, apex + 1e-3, PLAYER),
            "past the apex"
        );
        let mut fall = launched();
        fall.jump_zspeed = 0.0;
        assert!(
            update_swimming(&mut fall, deep, 0.01, PLAYER),
            "a fall without a launch"
        );
        let mut down = launched();
        down.jump_zspeed = -SWIM_JUMP_SPEED;
        assert!(
            update_swimming(&mut down, deep, 0.01, PLAYER),
            "a downward launch"
        );
    }

    /// The swim decision from dry: the swim start's Swimming (`0x72123a`) fires ahead of the status
    /// edge's usable update (`0x730f1e`); a swimmer's tick starts nothing (`0x730db9`), and a breach
    /// on the entry frame leaves the trigger without the edge.
    #[test]
    fn the_swim_start_triggers_swimming_ahead_of_the_usable_update() {
        use bevy::ecs::system::RunSystemOnce;
        let run = |was: bool, breach: bool| -> String {
            let mut w = crate::ui_action::usable_cache::tests::world(Vec::new(), &[], &[]);
            w.insert_resource(crate::tutorial::Tutorials::banked_for_test());
            let script = benilla_ui::script::UiScript::new().unwrap();
            script
                .run(
                    "SEEN = {} local f = CreateFrame('Frame')                      f:RegisterEvent('TUTORIAL_TRIGGER') f:RegisterEvent('SPELL_UPDATE_USABLE')                      f:SetScript('OnEvent', function(_, e, n)                      SEEN[#SEEN + 1] = e .. (n and (' ' .. n) or '') end)",
                )
                .unwrap();
            w.insert_non_send_resource(script);
            let deep = swim_enter_depth(HUMAN_MALE) + 1.0;
            w.run_system_once(move |mut commands: Commands| {
                let mut player = player_at(0.0);
                player.swimming = was;
                let swimming = decide(&mut player, Some(deep), 0.0, PLAYER, was, &mut commands);
                status_edge(&mut commands, was, swimming && !breach);
            })
            .unwrap();
            w.non_send_resource::<benilla_ui::script::UiScript>()
                .eval("return table.concat(SEEN, ',')")
                .unwrap()
        };
        assert_eq!(run(false, false), "TUTORIAL_TRIGGER 28,SPELL_UPDATE_USABLE");
        assert_eq!(run(true, false), "", "already swimming");
        assert_eq!(
            run(false, true),
            "TUTORIAL_TRIGGER 28",
            "a breach on the entry frame"
        );
    }
}
