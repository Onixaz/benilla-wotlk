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

/// The `UNIT_FIELD_FLAGS` bits that let a unit swim: `PLAYER_CONTROLLED` (0x8, set on every player,
/// vmangos `Player.cpp:462`), `PET_IN_COMBAT` (0x800) and `USE_SWIM_ANIMATION` (0x8000, from the
/// creature's `CAN_SWIM`). The reference tests them on both legs: with none set a unit cannot enter
/// and is stopped at any depth. The client's only reads of 0x8000 are this predicate. Every body a
/// player can be [`crate::net::Embodied`] in has 0x8, so only the creature marker
/// (`crate::net::motion::spline::mark_swimming_creatures`) needs this.
const SWIM_UNIT_FLAGS: u32 = 0x8 | 0x800 | 0x8000;

/// Whether a unit may swim at all ([`SWIM_UNIT_FLAGS`]): false blocks entry and forces an exit.
pub(crate) fn may_swim(unit_flags: u32) -> bool {
    unit_flags & SWIM_UNIT_FLAGS != 0
}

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

/// Latches [`Player::swimming`] as the reference does and returns it: enter on a strict
/// `depth > 0.75·h`, leave on `depth < 0.75·h - 1/36` or no liquid at all. Entry also waits out a
/// rising launch until its upward speed halves (about 0.236 s for a swim jump), so the hop
/// re-latches still rising and its residual velocity is dropped. `now` is `Time::elapsed_secs`.
/// Never touches [`Player::settling`], the terrain streamer's.
pub(super) fn update_swimming(player: &mut Player, surface_y: Option<f32>, now: f32) -> bool {
    // DISABLE_GRAVITY skips the whole decision (4): it is GM flight, whose SWIMMING the dry ground would
    // otherwise clear the next frame.
    if player.modes.levitating {
        return player.swimming;
    }
    let was = player.swimming;
    let Some(surface) = surface_y else {
        player.swimming = false; // not in liquid
        stop_pitch(player, was);
        return false;
    };
    let depth = surface - player.pos.y;
    let h = player.collision_height.0;
    player.swimming = if player.swimming {
        depth >= swim_exit_depth(h)
    } else {
        let hop_blocked = player.vel_y > 0.0
            && player
                .airborne_since
                .is_some_and(|t0| now - t0 < player.jump_zspeed / (2.0 * GRAVITY));
        depth > swim_enter_depth(h) && !hop_blocked
    };
    stop_pitch(player, was);
    player.swimming
}

/// The swim decision (`0x730d10`): the latch, and from `was` dry (`0x730db9`) the active mover's swim
/// start (`0x730de8` -> `0x721210`), whose Swimming trigger (`0x72123a`) runs once the commands apply.
pub(super) fn decide(
    player: &mut Player,
    surface_y: Option<f32>,
    now: f32,
    was: bool,
    commands: &mut Commands,
) -> bool {
    let swimming = update_swimming(player, surface_y, now);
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

    /// `PET_IN_COMBAT` is no typo: the reference tests bit 11 on entry and on the stop.
    #[test]
    fn the_swim_gate_is_those_three_unit_flags_and_no_others() {
        const PLAYER_CONTROLLED: u32 = 0x8;
        const PET_IN_COMBAT: u32 = 0x800;
        const USE_SWIM_ANIMATION: u32 = 0x8000;
        assert_eq!(
            SWIM_UNIT_FLAGS,
            PLAYER_CONTROLLED | PET_IN_COMBAT | USE_SWIM_ANIMATION
        );
        for bit in [PLAYER_CONTROLLED, PET_IN_COMBAT, USE_SWIM_ANIMATION] {
            assert!(may_swim(bit), "any ONE of the three admits ({bit:#x})");
        }
        assert!(!may_swim(0), "no flags at all → walks the lakebed");
        assert!(!may_swim(!SWIM_UNIT_FLAGS));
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
            !update_swimming(&mut p, Some(enter), 0.0),
            "exactly at the enter depth does not yet swim (strict >)"
        );
        assert!(
            !update_swimming(&mut p, Some(mid_band), 0.0),
            "a depth in the band, entered from walking, stays walking"
        );
        assert!(
            update_swimming(&mut p, Some(enter + 0.01), 0.0),
            "past the enter depth starts swimming"
        );
        assert!(
            update_swimming(&mut p, Some(mid_band), 0.0),
            "the same in-band depth, now entered from swimming, keeps swimming (hysteresis)"
        );
        assert!(
            !update_swimming(&mut p, Some(exit - 0.01), 0.0),
            "dropping below the leave threshold returns to walking"
        );
        assert!(update_swimming(&mut p, Some(enter + 0.5), 0.0));
        assert!(
            !update_swimming(&mut p, None, 0.0),
            "no liquid over the feet stops swimming (the binary's inLiquid == 0 → STOP)"
        );
    }

    #[test]
    fn levitating_bails_the_water_decision_in_both_directions() {
        // `.cheat fly on` sets SWIMMING and DISABLE_GRAVITY (`Player.cpp:4595`); on dry ground.
        let mut flying = player_at(0.0);
        flying.swimming = true;
        flying.modes.levitating = true;
        assert!(
            update_swimming(&mut flying, None, 0.0),
            "no liquid at all must NOT stop a levitating swimmer — this is the whole of GM flight"
        );
        assert!(
            update_swimming(&mut flying, Some(-50.0), 0.0),
            "nor may a surface far below the feet, which is what flying over a lake looks like"
        );

        let mut dry = player_at(0.0);
        dry.modes.levitating = true;
        assert!(
            !update_swimming(&mut dry, Some(swim_enter_depth(HUMAN_MALE) + 1.0), 0.0),
            "the ENTER arm is skipped too — the bail is before the branch, not inside it"
        );

        // `.cheat fly off` sends flags 0.
        flying.modes.levitating = false;
        assert!(
            !update_swimming(&mut flying, None, 0.0),
            "with the mode gone, no liquid stops swimming again"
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
            update_swimming(&mut p, surface, 0.0);
            assert!(p.settling, "{name} must leave the hold to the streamer");
        }
    }

    #[test]
    fn the_hop_relatches_at_half_launch_velocity() {
        let half_decay = SWIM_JUMP_SPEED / (2.0 * GRAVITY);
        let deep = Some(swim_enter_depth(HUMAN_MALE) + 1.0);
        let mut p = player_at(0.0);
        p.airborne_since = Some(0.0);
        p.jump_zspeed = SWIM_JUMP_SPEED;
        p.vel_y = SWIM_JUMP_SPEED;
        assert!(
            !update_swimming(&mut p, deep, half_decay * 0.5),
            "young launch, still fast — the hop keeps rising"
        );
        p.vel_y = SWIM_JUMP_SPEED * 0.49;
        assert!(
            update_swimming(&mut p, deep, half_decay + 1e-3),
            "velocity decayed to half — swim re-latches while STILL rising (the ~1.6 yd hop top)"
        );
        let mut q = player_at(0.0);
        q.airborne_since = Some(0.0);
        q.jump_zspeed = SWIM_JUMP_SPEED;
        q.vel_y = -0.1;
        assert!(
            update_swimming(&mut q, deep, 0.01),
            "descending into depth enters swim — the gate only guards a rising launch"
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
                let swimming = decide(&mut player, Some(deep), 0.0, was, &mut commands);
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
