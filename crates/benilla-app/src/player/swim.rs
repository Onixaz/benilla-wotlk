//! Swim mode: deep enough, the avatar leaves the floor and swims in 3D along its pitched facing.
//! The reference's decision latches `MOVEFLAG_SWIMMING` (`0x00200000`) on the depth over the feet
//! against 0.75 × the unit's collision height, with a 1/36-yd hysteresis; there is no wade flag
//! (`0x40000000` is HOVER).
//!
//! The swim itself is the movement block's ([`super::driven`]): the start and stop set the flag
//! (`0x989660`, `0x98bff0`) and the frame's resolve swims the body (`0x762e00`).

use bevy::prelude::*;

use benilla_world::world_point::{Subject, WorldPoint};

use super::Player;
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
/// ([`crate::units::entities::CollisionHeight`]), about 1.52 yd for a human male and 0.86 for a
/// gnome female. The reference keeps this line on the 53-bit x87 and never rounds it to an f32 for
/// the start and the hop (`0x730d90`-`0x730d9c`); `0.75·h` is exact in an f64.
pub(crate) fn swim_enter_depth(h: f32) -> f64 {
    f64::from(SWIM_DEPTH_FRAC) * f64::from(h)
}
/// The depth (yd) below which swimming stops, `0.75·h - 1/36`: the band is absolute, never scaled
/// by `h`. Taken from the unrounded line and stored once as an f32 (`0x730dae`-`0x730db6`).
pub(crate) fn swim_exit_depth(h: f32) -> f32 {
    (swim_enter_depth(h) - f64::from(SWIM_HYSTERESIS)) as f32
}

/// The start leg's depth test (`0x730dbf`-`0x730dc7`): the unrounded line under the depth,
/// strictly; a NaN depth never starts.
pub(crate) fn deep_enough_to_start(depth: f32, h: f32) -> bool {
    swim_enter_depth(h) < f64::from(depth)
}

/// The stay leg's depth test (`0x730e91`-`0x730e9e`): no liquid stops, and so does a stay line over
/// the depth; at or under it, or a NaN depth, the swimmer stays.
pub(crate) fn deep_enough_to_stay(depth: Option<f32>, h: f32) -> bool {
    depth.is_some_and(|d| swim_exit_depth(h).partial_cmp(&d) != Some(std::cmp::Ordering::Greater))
}

/// The level of any liquid over the feet, as the liquid query gives it (`0x77f1e0`): the
/// reference's Z, which is Bevy Y. Magma and slime are swum in like water. The subject is the
/// player, so its own interior claim picks which room's liquid answers. Each reader takes its own
/// depth from the level and the feet, as the reference does: [`depth_over_feet`] for the swim
/// decision, the unrounded difference for the jump key's deep test and the walk's pitch.
pub(super) fn surface_over_feet(world: &WorldPoint, feet: Vec3) -> Option<f32> {
    world
        .liquid_at(Subject::Player, bevy_to_wow(feet))
        .map(|hit| hit.surface_z)
}

/// The swim decision's depth over the feet (`0x730d5d`-`0x730d63`): `level - z` on the 53-bit x87,
/// stored once as an f32, which the start, the stay and the hop read (`[ebp-0x4]`).
pub(super) fn depth_over_feet(level: f32, z: f32) -> f32 {
    (f64::from(level) - f64::from(z)) as f32
}

/// Latches [`Player::swimming`] as the swim decision (`0x730d10`) does and returns it: enter on a
/// strict `depth > 0.75·h`, leave on `depth < 0.75·h - 1/36` or no liquid at all, unless flying
/// (`0x730e83`). Both legs ask that the mover may swim: its `UNIT_FIELD_FLAGS` admit it
/// ([`may_swim`]) and it rides no transport (`0x730d75`). Entry also waits out a rising launch
/// until its apex: the rising test (`0x986ea0` at `0x730dd5`) on the mover's block as the last
/// update left it, its fall time and start speed, with no clock of its own. Driving our own body,
/// it also stores [`Player::swim_status`] ([`swim_status`]). Never touches [`Player::settling`],
/// the terrain streamer's.
pub(super) fn update_swimming(
    player: &mut Player,
    surface_y: Option<f32>,
    unit_flags: u32,
) -> bool {
    update_swimming_as(player, surface_y, unit_flags, Verbs::Queued)
}

/// How the decision's start and stop reach the active mover's block (`0x721210`, `0x721290` ->
/// `0x6ee940`, `0x6eea50`): queued as event 21 or 22 for the next update while the block holds no
/// live server path (`[block+0xbc]` null, or its `+0x20` has `0x400`), else applied at once
/// (`0x6ee957` -> `0x989689`; `0x6eea50` -> `0x98bff0`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Verbs {
    Queued,
    AtOnce,
}

/// [`update_swimming`] with the verbs' way to the block: [`Verbs::AtOnce`] starts or stops the
/// swim on [`Player::driven`]'s block in the decision itself, so the status bit reads the block's
/// SWIMMING as the verb left it.
fn update_swimming_as(
    player: &mut Player,
    surface_y: Option<f32>,
    unit_flags: u32,
    verbs: Verbs,
) -> bool {
    let created = std::mem::take(&mut player.created_still);
    // The second word's `0x4` skips the whole decision (`0x730d1f`).
    if player.modes.flags2 & SKIPS_SWIM_DECISION != 0 {
        return player.swimming;
    }
    // The constructor's decision, over no liquid, on a body created still: a swimmer it stopped.
    let created_dry = created && !constructor_stop(player);
    let was = player.swimming;
    let can_swim = may_swim(unit_flags) && !player.on_transport();
    // No liquid reads as depth 0 (`0x730d42`), which enters nothing.
    let depth = surface_y.map(|level| depth_over_feet(level, player.pos.y));
    let h = player.collision_height.0;
    if !was {
        hand_on_dry(player, created_dry, depth.unwrap_or(0.0), h);
    }
    let swims = if was {
        player.flying || (deep_enough_to_stay(depth, h) && can_swim)
    } else {
        depth.is_some_and(|d| deep_enough_to_start(d, h))
            && can_swim
            && !benilla_movement::fall::rising(&player.driven.block)
    };
    if verbs == Verbs::AtOnce && swims != was {
        if swims {
            player.driven.block.start_swim();
        } else {
            player.driven.block.stop_swim();
        }
    }
    // The status bit reads the block's SWIMMING after the verbs (`0x730ec5`, `0x730eb2`-
    // `0x730ef5`): queued, it is still the one the decision entered with; applied at once, the
    // verb's. Our body's alone; a unit we drive in its place keeps its own.
    if player.foreign_mover.is_none() {
        let entered = match verbs {
            Verbs::Queued => was,
            Verbs::AtOnce => player.driven.block.flags & benilla_movement::flags::SWIMMING != 0,
        };
        player.swim_status = swim_status(entered, depth, h, can_swim);
    }
    player.swimming = swims;
    stop_pitch(player, was);
    player.swimming
}

/// The swim status bit the decision stores (`0x730eb2`-`0x730ef5`): set while the block swims
/// (`0x730ec5`), else when the unit may swim and the line `0.75·h`, rounded to an f32 here alone
/// (`[ebp-0x14]`, `0x730dab`), lies strictly under the depth (`0x730ed1`-`0x730ee2`; a NaN depth
/// clears it). No liquid reads as depth 0 (`0x730d42`).
pub(crate) fn swim_status(swimming: bool, depth: Option<f32>, h: f32, can_swim: bool) -> bool {
    swimming || (can_swim && (swim_enter_depth(h) as f32) < depth.unwrap_or(0.0))
}

/// The splash line as a fraction of the unit's collision height (`0x9f98d8`, `0.4f`).
const SPLASH_DEPTH_FRAC: f32 = 0.4;

/// The splash line of a decision that finds its unit not swimming (`0x730ded`-`0x730e4a`), which
/// every such decision runs after the start test, whatever that test said: `0.4·h` kept unrounded
/// on the x87 (`0.4f · h` is exact in an `f64`), compared strictly with the depth and with `last`,
/// the depth the unit's last such decision stored (`[unit+0x784]`); a NaN is never under the line.
/// Stores `depth` into `last` and returns whether the two sides differ, a crossing either way,
/// which makes the splash (`0x730e36`) and the ring (`0x730e42`).
pub(crate) fn splash_line(last: &mut f32, depth: f32, h: f32) -> bool {
    let line = f64::from(SPLASH_DEPTH_FRAC) * f64::from(h);
    let before = std::mem::replace(last, depth);
    (line < f64::from(depth)) != (line < f64::from(before))
}

/// Whose decision a [`DryDecision`] was.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Decided {
    /// The unit we drive, our body or the one we drive in its place.
    Mover,
    Unit(Entity),
}

/// A swim decision (`0x730d10`) that found its unit not swimming (`0x730db9`), whose splash line
/// the splash runs ([`splash_line`], in `sound::water`): the depth it read, 0 over no liquid
/// (`0x730d42`), and the height it read (`[unit+0x854]`). `create` marks a decision on the
/// constructor's height, which runs before the unit has its splash sound (`0x73f718` zeroes it,
/// `0x73fef2` sets it): a creature's create (`0x73fd0b`), and the one the constructor makes on a
/// body created still (`0x73fb44` -> `0x6eb9a6`), players and our own body included.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct DryDecision {
    pub(crate) unit: Decided,
    pub(crate) depth: f32,
    pub(crate) h: f32,
    pub(crate) create: bool,
}

/// The frame's dry decisions of the units the network moves, in the order they ran; the player's
/// are in [`MoverDryDecisions`]. The splash takes both each frame.
#[derive(Resource, Default)]
pub(crate) struct DryDecisions(pub(crate) Vec<DryDecision>);

/// The frame's dry decisions of the unit we drive, moved out of [`Player::dry_decisions`] as the
/// movement idle ends ([`hand_mover_decisions_on`]), so the splash takes them without touching
/// [`Player`]. Present only beside the splash.
#[derive(Resource, Default)]
pub(crate) struct MoverDryDecisions(pub(crate) Vec<DryDecision>);

/// Moves the driven unit's dry decisions of this idle to the splash ([`MoverDryDecisions`]),
/// after those already there; with no splash they are dropped.
pub(crate) fn hand_mover_decisions_on(world: &mut World) {
    let Some(mut player) = world.get_resource_mut::<Player>() else {
        return;
    };
    if player.dry_decisions.is_empty() {
        return;
    }
    let ours = std::mem::take(&mut player.dry_decisions);
    if let Some(mut to) = world.get_resource_mut::<MoverDryDecisions>() {
        to.0.extend(ours);
    }
}

/// The dry branch of a decision 12340 makes on our body and Benilla does not: while the server
/// moves it out of our control (a fear), 12340's walk decides it after each update (`0x6f0bba`).
/// Benilla leaves that body's swim to the server's word, so only the splash line is handed on, in
/// each frame that moves the body, from the word's SWIMMING (`swims`) and the depth at `feet_z`.
///
/// On a body created still the constructor's decision went first (see [`constructor_stop`]): a
/// swimmer it stopped is decided dry here, on the real depth, though its swim is left to the word.
pub(super) fn splash_only(player: &mut Player, surface_y: Option<f32>, feet_z: f32, swims: bool) {
    let created = std::mem::take(&mut player.created_still);
    if player.modes.flags2 & SKIPS_SWIM_DECISION != 0 {
        return;
    }
    let stopped = created && swims && !player.flying;
    if swims && !stopped {
        return;
    }
    let depth = surface_y.map_or(0.0, |level| depth_over_feet(level, feet_z));
    let h = player.collision_height.0;
    hand_on_dry(player, created && !stopped, depth, h);
}

/// The swimming side of the decision our body's constructor made on a body created still
/// (`0x73fb44` -> `0x73c260` -> `0x6f1520` -> `0x6eb9a6`): it reads no liquid, since the body's map
/// entity is made only after the constructor (`0x4d401a`, then `0x743760` -> `0x7438b0`), so
/// `0x77f1e0` finds none (`0x77f1e8`) and a swimmer is stopped (`0x730e8f`), unless it flies
/// (`0x730e83`). The stop is the raw verb at once (`0x721290` with 1 -> `0x7212f0` -> `0x6eb020` ->
/// `0x98bff0`), no event and no message: our body becomes the active mover only in its init
/// (`0x6e8378` -> `0x6e7f50` -> `0x717c5d`). It ends the swim and its pitch and starts a fall from
/// rest; the init's decision that follows finds the body dry. Whether it stopped one.
fn constructor_stop(player: &mut Player) -> bool {
    if !player.swimming || player.flying {
        return false;
    }
    player.driven.block.stop_swim();
    player.swimming = false;
    stop_pitch(player, true);
    true
}

/// Hands on a dry decision of the unit we drive, at `depth` on its height `h`. The first after our
/// body's create runs behind the one its constructor made dry on a body created still (`0x73fb44` ->
/// `0x73c260` -> `0x6f1520` -> `0x6eb9a6`), on the constructor's height (`0x6ebd75`) and with no
/// splash sound yet (`0x73f718`). That one reads no liquid: the body's map entity is made only after
/// the constructor (`0x4d401a`, then `0x743760` -> `0x7438b0`), so `0x77f1e0` finds none
/// (`0x77f1e8`) and the depth is 0 (`0x730d42`): it cannot cross and stores 0 (`0x730e4a`). Our
/// init's (`0x6e8397`) follows on our own height at the real depth, as a player's in view does,
/// and may cross and sound.
fn hand_on_dry(player: &mut Player, created_still: bool, depth: f32, h: f32) {
    if created_still {
        player.dry_decisions.push(DryDecision {
            unit: Decided::Mover,
            depth: 0.0,
            h: crate::player::DEFAULT_COLLISION_HEIGHT,
            create: true,
        });
    }
    player.dry_decisions.push(DryDecision {
        unit: Decided::Mover,
        depth,
        h,
        create: false,
    });
}

/// The swim decision (`0x730d10`): the latch, and from `was` dry (`0x730db9`) the active mover's swim
/// start (`0x730de8` -> `0x721210`), whose Swimming trigger (`0x72123a`) runs once the commands apply.
/// It ends the update of a body on the movers list only: a still one that the last update took
/// off ([`super::driven::Driven::passed_over`]) keeps its swim until an event lists it again.
pub(super) fn decide(
    player: &mut Player,
    surface_y: Option<f32>,
    unit_flags: u32,
    was: bool,
    commands: &mut Commands,
) -> bool {
    let swimming = update_swimming(player, surface_y, unit_flags);
    if swimming && !was {
        crate::windows::tutorial::swim_start(commands);
    }
    swimming
}

/// The swim decision while a server path drives our own body (Charge, a leap): 12340's walk over
/// the moving units skips the movement update only for a block with SPLINE_ENABLED (`0x6f1421`),
/// which a server path's start never sets (`0x6eb680`), so the update (`0x6f09f0`) reaches the
/// decision (`0x6f0bba` -> `0x73ab20` -> `0x730d10`) in every path frame. The path being live, its
/// start or stop applies to the block at once ([`Verbs::AtOnce`]) and sends its message at once
/// ([`super::server_ride::send_swim_verb`], `0x6ee9d7`, `0x6eeb09`), and the block's word goes
/// back into [`Player`]. Runs after the path's frame, as the decision ends the update.
pub(super) fn decide_on_path(
    player: &mut Player,
    surface_y: Option<f32>,
    unit_flags: u32,
    commands: &mut Commands,
    send: &super::server_ride::PathSend,
) -> bool {
    let was = player.swimming;
    let swimming = update_swimming_as(player, surface_y, unit_flags, Verbs::AtOnce);
    if swimming != was {
        super::server_ride::send_swim_verb(player, swimming, send);
    }
    super::server_ride::mirror_word(player);
    if swimming && !was {
        crate::windows::tutorial::swim_start(commands);
    }
    swimming
}

/// The swim decision on a vehicle seat's path on our body, which the legacy walk moves: 12340
/// holds it on the block as any path, and its walk skips only a SPLINE_ENABLED block (`0x6f1421`),
/// set only on a game object transport's passenger (`0x711b1a` in `0x711ab0`), so the decision
/// runs in every frame of it with the path live: a unit with a transport may not start
/// (`0x730d75`-`0x730d89`), and one still swimming stops at once (`0x730ea0`-`0x730ead`) and sends
/// `MSG_MOVE_STOP_SWIM` through the path gate. The boarding has stopped the swim already
/// ([`Player::board_stops_swim`], `0x6ec717`), so the stop comes only for a seat taken without a
/// change. The stop's message carries the word the stop left the block (`0x98bff0`): no climb, no
/// pitch bits unless kept, and the fall it starts on a body not rooted
/// ([`super::server_ride::send_swim_verb_on_seat`]); the walk's own word stays its own.
pub(super) fn decide_on_seat_path(
    player: &mut Player,
    surface_y: Option<f32>,
    unit_flags: u32,
    send: &super::server_ride::PathSend,
) -> bool {
    let was = player.swimming;
    let swimming = update_swimming_as(player, surface_y, unit_flags, Verbs::AtOnce);
    if swimming != was {
        super::server_ride::send_swim_verb_on_seat(player, swimming, send);
    }
    swimming
}

/// How many usable updates [`status_edge`] ran, where a test counts them.
#[cfg(test)]
#[derive(Resource, Default)]
pub(super) struct UsableUpdates(pub(super) u32);

/// A change of our body's swim status bit ([`Player::swim_status`]) runs the usable update
/// (`0x730f00`-`0x730f1e`), behind the swim start's trigger; the bit is ours alone, the local
/// player's (`0x4d3790`), whichever unit we drive.
pub(super) fn status_edge(commands: &mut Commands, was: bool, status: bool) {
    if status != was {
        commands.queue(|world: &mut World| {
            #[cfg(test)]
            if let Some(mut n) = world.get_resource_mut::<UsableUpdates>() {
                n.0 += 1;
            }
            crate::windows::action::usable_cache::step(
                crate::windows::action::usable_cache::Pass::Full,
            )(world);
            crate::ui_host::script::live::fire_handler_events(world);
        });
    }
}

/// A depth-driven stop zeroes the mover pitch, which water walking reads on land: the swim stop is
/// the pitch's only zeroing writer, and keeps it under `ALWAYS_ALLOW_PITCHING` (`0x98bffb`-
/// `0x98c016`). A breach keeps its aim, as the mover's jump clears SWIMMING.
fn stop_pitch(player: &mut Player, was: bool) {
    let keeps = player.modes.flags2 & benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING != 0;
    if was && !player.swimming && !keeps {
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
            collision_height: crate::units::entities::CollisionHeight(h),
            ..Default::default()
        }
    }

    /// The start and the stay read the line `0.75·h` unrounded (`0x730d90`-`0x730db6`): the start
    /// takes the 53-bit line against the depth, the stay the f32 of `line - 1/36` taken from it.
    /// Depths an f32 line puts on the other side, and a NaN depth, which keeps a swimmer.
    #[test]
    fn the_start_and_the_stay_take_the_line_unrounded() {
        let at = |bits: u32| Some(f32::from_bits(bits));
        // h 2.0310004 (0x4001fbe9): the line 1.52325028181 rounds up to 1.52325034142
        // (0x3fc2f9de), a depth just past the line, so it starts; one ulp less does not.
        let h = f32::from_bits(0x4001_fbe9);
        let mut p = player_of_height(0.0, h);
        assert!(
            !update_swimming(&mut p, at(0x3fc2_f9dd), PLAYER),
            "short of the line"
        );
        assert!(
            update_swimming(&mut p, at(0x3fc2_f9de), PLAYER),
            "past it: it starts"
        );

        // A human male's stay line is f32(1.52324992418 - 1/36) = 1.49547219276 (0x3fbf6ba2), one
        // ulp over the line rounded first (0x3fbf6ba1): a swimmer at that depth stops.
        assert_eq!(swim_exit_depth(HUMAN_MALE).to_bits(), 0x3fbf_6ba2);
        let mut p = player_at(0.0);
        p.swimming = true;
        assert!(
            update_swimming(&mut p, at(0x3fbf_6ba2), PLAYER),
            "at the stay line"
        );
        assert!(
            !update_swimming(&mut p, at(0x3fbf_6ba1), PLAYER),
            "under it: it stops"
        );

        // A NaN depth keeps a swimmer and starts nobody; no liquid stops.
        let nan = Some(f32::NAN);
        assert!(
            !update_swimming(&mut p, nan, PLAYER),
            "a walker does not start"
        );
        p.swimming = true;
        assert!(update_swimming(&mut p, nan, PLAYER), "a swimmer stays");
        assert!(!update_swimming(&mut p, None, PLAYER), "no liquid stops");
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

    /// The level over the feet is the liquid query's own (`0x77f1e0`), and each reader takes its
    /// own depth from it and the feet: the swim decision `level - z` once as an f32 (`0x730d63`),
    /// the jump key's deep test unrounded (`0x718a5d`). Near the feet's zero a level rebuilt as
    /// `z + (level - z)` in f32 comes out an ulp low, which leaves the decision's depth as it was
    /// but takes the deep test under half the height.
    #[test]
    fn the_level_over_the_feet_is_the_query_s_own() {
        use bevy::ecs::system::RunSystemOnce;
        let level = f32::from_bits(0x3ed9_751d); // 0.42472163
        let z = f32::from_bits(0xbf17_3d40); // -0.59077835
        let mut world = World::new();
        benilla_world::world_point::init_world_point_resources(&mut world);
        let still = benilla_formats::LiquidKind::Still;
        benilla_world::world_point::lay_liquid_for_tests(&mut world, still, level);
        let feet = benilla_assets::coords::wow_to_bevy([0.0, 0.0, z]);
        let got = world
            .run_system_once(move |point: WorldPoint| surface_over_feet(&point, feet))
            .unwrap();
        assert_eq!(
            got.map(f32::to_bits),
            Some(level.to_bits()),
            "the level as laid"
        );

        // The decision's depth: one f32, 1.0155 (0x3f81fbe7), the same from either level.
        let rebuilt = z + (level - z);
        assert_eq!(
            rebuilt.to_bits(),
            0x3ed9_751c,
            "a rebuilt level is an ulp low"
        );
        assert_eq!(depth_over_feet(level, z).to_bits(), 0x3f81_fbe7);
        assert_eq!(depth_over_feet(rebuilt, z).to_bits(), 0x3f81_fbe7);
        assert_eq!((rebuilt - z).to_bits(), 0x3f81_fbe7);

        // The jump key's: 1.01549997926 over half of 2.031 (1.01549994946), from the level
        // itself only.
        let deep = crate::units::creature_anim::net::deep_in_liquid;
        assert!(deep(got, z, HUMAN_MALE), "deep");
        assert!(
            !deep(Some(rebuilt), z, HUMAN_MALE),
            "not from a rebuilt level"
        );
    }

    /// A unit that may not swim neither enters nor stays, and neither does one on a transport
    /// (`0x730d75`).
    #[test]
    fn a_unit_that_may_not_swim_or_rides_a_transport_leaves_the_water() {
        let deep = Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0);
        let mut p = player_at(0.0);
        assert!(!update_swimming(&mut p, deep, PLAYER | 0x4000));
        assert!(update_swimming(&mut p, deep, PLAYER));
        assert!(!update_swimming(&mut p, deep, PLAYER | 0x4000), "and stops");
        let mut rider = player_at(0.0);
        rider.ride = Some(super::super::state::PlayerRide {
            entity: Entity::PLACEHOLDER,
            guid: 0x1F,
            local_pos: Vec3::ZERO,
            boat_yaw: 0.0,
        });
        assert!(!update_swimming(&mut rider, deep, PLAYER));
        rider.swimming = true;
        assert!(!update_swimming(&mut rider, deep, PLAYER), "and stops");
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
                time: Default::default(),
            },
            yaw: 0.0,
            fixed: false,
        });
        for swimming in [false, true] {
            seated.swimming = swimming;
            assert!(!update_swimming(&mut seated, deep, PLAYER));
        }
    }

    /// A flying swimmer keeps swimming out of the water (`0x730e83`).
    #[test]
    fn a_flying_swimmer_is_never_stopped() {
        let mut p = player_at(0.0);
        p.swimming = true;
        p.flying = true;
        assert!(update_swimming(&mut p, None, PLAYER));
        p.flying = false;
        assert!(!update_swimming(&mut p, None, PLAYER));
    }

    #[test]
    fn swim_entry_and_exit_hysteresis() {
        for h in [HUMAN_MALE, GNOME_FEMALE, NIGHT_ELF_MALE] {
            assert!(
                (swim_enter_depth(h) - f64::from(swim_exit_depth(h)) - 1.0 / 36.0).abs() < 1e-6
            );
            assert_eq!(swim_enter_depth(h), 0.75 * f64::from(h));
        }

        let enter = swim_enter_depth(HUMAN_MALE) as f32;
        let exit = swim_exit_depth(HUMAN_MALE);
        let mut p = player_at(0.0); // feet at 0, so the surface height is the depth
        let mid_band = (enter + exit) * 0.5;
        assert!(
            !update_swimming(&mut p, Some(enter), PLAYER),
            "exactly at the enter depth does not yet swim (strict >)"
        );
        assert!(
            !update_swimming(&mut p, Some(mid_band), PLAYER),
            "a depth in the band, entered from walking, stays walking"
        );
        assert!(
            update_swimming(&mut p, Some(enter + 0.01), PLAYER),
            "past the enter depth starts swimming"
        );
        assert!(
            update_swimming(&mut p, Some(mid_band), PLAYER),
            "the same in-band depth, now entered from swimming, keeps swimming (hysteresis)"
        );
        assert!(
            !update_swimming(&mut p, Some(exit - 0.01), PLAYER),
            "dropping below the leave threshold returns to walking"
        );
        assert!(update_swimming(&mut p, Some(enter + 0.5), PLAYER));
        assert!(
            !update_swimming(&mut p, None, PLAYER),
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
            update_swimming(&mut swimmer, None, PLAYER),
            "no liquid stops nothing"
        );
        let mut dry = player_at(0.0);
        dry.modes.flags2 = 0x4;
        let deep = Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0);
        assert!(
            !update_swimming(&mut dry, deep, PLAYER),
            "nor does depth start"
        );
        swimmer.modes.flags2 = 0;
        swimmer.modes.levitating = true;
        assert!(
            !update_swimming(&mut swimmer, None, PLAYER),
            "gravity is no skip"
        );
    }

    #[test]
    fn the_latch_leaves_the_settle_hold_alone() {
        for (surface, name) in [
            (
                Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0),
                "swim depth",
            ),
            (Some(swim_exit_depth(HUMAN_MALE) - 0.5), "wading depth"),
            (None, "dry land"),
        ] {
            let mut p = player_at(0.0);
            p.settling = true;
            update_swimming(&mut p, surface, PLAYER);
            assert!(p.settling, "{name} must leave the hold to the streamer");
        }
    }

    /// A launch blocks entry while the block's fall time is short of its apex, `t·0.001 < v·−1/g`
    /// (`0x986ea0` at `0x730dd5`), whatever a clock or the velocity reads; a fall without a launch
    /// speed, or a downward one, never blocks.
    #[test]
    fn a_launch_blocks_the_swim_start_until_its_block_passes_the_apex() {
        let deep = Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0);
        // The swim jump tops out at 471.55 ms.
        let launched = |speed: f32, ms: u32| {
            let mut p = player_at(0.0);
            assert!(p.driven.block.start_falling(speed));
            p.driven.block.fall_time_ms = ms;
            p
        };
        let up = -SWIM_JUMP_SPEED;
        assert!(
            !update_swimming(&mut launched(up, 0), deep, PLAYER),
            "at the take-off"
        );
        assert!(
            !update_swimming(&mut launched(up, 471), deep, PLAYER),
            "short of the apex"
        );
        assert!(
            update_swimming(&mut launched(up, 472), deep, PLAYER),
            "past the apex"
        );
        // The body's airborne clock is no input: past the apex by it, short of it by the block.
        let mut clocked = launched(up, 400);
        clocked.airborne_since = Some(-1.0);
        assert!(
            !update_swimming(&mut clocked, deep, PLAYER),
            "the block decides"
        );
        assert!(
            update_swimming(&mut launched(0.0, 10), deep, PLAYER),
            "a fall without a launch"
        );
        assert!(
            update_swimming(&mut launched(SWIM_JUMP_SPEED, 10), deep, PLAYER),
            "a downward launch"
        );
        // A swimmer keeps its swim whatever the block's fall says (`0x730db9`).
        let mut swimmer = launched(up, 0);
        swimmer.swimming = true;
        assert!(
            update_swimming(&mut swimmer, deep, PLAYER),
            "the stay leg has no rising test"
        );
    }

    /// The status bit (`0x730eb2`-`0x730ef5`) is the block's SWIMMING as the decision entered it,
    /// or a depth past the f32 line for a unit that may swim: it rises at the depth while a launch
    /// still holds the start back, and stays up through the decision that stops a swimmer, whose
    /// stop only queues (`0x6eea50`).
    #[test]
    fn the_swim_status_is_the_entering_swim_or_the_depth() {
        let deep = Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0);
        let shallow = Some(swim_exit_depth(HUMAN_MALE) - 0.5);
        // Rising into deep water: no start yet, the bit already.
        let mut p = player_at(0.0);
        assert!(p.driven.block.start_falling(-SWIM_JUMP_SPEED));
        assert!(
            !update_swimming(&mut p, deep, PLAYER),
            "the launch holds the start"
        );
        assert!(p.swim_status, "the depth sets the bit before the start");
        // A swimmer in shallow water stops, the bit kept by the SWIMMING it entered with.
        let mut p = player_at(0.0);
        p.swimming = true;
        assert!(!update_swimming(&mut p, shallow, PLAYER), "stops");
        assert!(p.swim_status, "kept through the stopping decision");
        assert!(!update_swimming(&mut p, shallow, PLAYER));
        assert!(!p.swim_status, "and cleared by the next");
        // Out of the water altogether: depth 0 (`0x730d42`).
        let mut p = player_at(0.0);
        p.swim_status = true;
        update_swimming(&mut p, None, PLAYER);
        assert!(!p.swim_status, "no liquid");
        // A unit that may not swim has the bit only while its block swims.
        let mut p = player_at(0.0);
        assert!(!update_swimming(&mut p, deep, 0x4000 | PLAYER));
        assert!(!p.swim_status, "barred from swimming");
        p.swimming = true;
        assert!(!update_swimming(&mut p, deep, 0x4000 | PLAYER), "stops");
        assert!(p.swim_status, "its block still swims");
        // A NaN depth never sets it from dry.
        let mut p = player_at(0.0);
        update_swimming(&mut p, Some(f32::NAN), PLAYER);
        assert!(!p.swim_status, "NaN");
    }

    /// A swim stop zeroes the mover pitch unless `ALWAYS_ALLOW_PITCHING` keeps it (`0x98bffb`-
    /// `0x98c016`), queued or at once alike.
    #[test]
    fn a_swim_stop_keeps_the_pitch_only_under_always_pitching() {
        let shallow = Some(swim_exit_depth(HUMAN_MALE) - 0.5);
        for (flags2, kept) in [(0, 0.0), (0x20, 0.5)] {
            for verbs in [Verbs::Queued, Verbs::AtOnce] {
                let mut p = player_at(0.0);
                p.driven.block.start_swim();
                p.swimming = true;
                p.mover_pitch = 0.5;
                p.modes.flags2 = flags2;
                assert!(!update_swimming_as(&mut p, shallow, PLAYER, verbs), "stops");
                assert_eq!(p.mover_pitch, kept, "flags2 {flags2:#x}, {verbs:?}");
            }
        }
    }

    /// The bit's depth test takes the line rounded to an f32 (`[ebp-0x14]`, `0x730dab`), strictly
    /// under the depth, where the start takes it unrounded: h 2.0310004 rounds its line
    /// 1.52325028181 up to 1.52325034142 (`0x3fc2f9de`), a depth that starts but sets no bit from
    /// dry; one ulp more sets it.
    #[test]
    fn the_swim_status_takes_the_line_rounded_to_an_f32() {
        let h = f32::from_bits(0x4001_fbe9);
        let at = |bits: u32| Some(f32::from_bits(bits));
        let mut p = player_of_height(0.0, h);
        assert!(update_swimming(&mut p, at(0x3fc2_f9de), PLAYER), "starts");
        assert!(!p.swim_status, "at the f32 line: not under it");
        let mut p = player_of_height(0.0, h);
        update_swimming(&mut p, at(0x3fc2_f9df), PLAYER);
        assert!(p.swim_status, "one ulp past it");
        assert!(!swim_status(false, at(0x3fc2_f9de), h, true));
        assert!(swim_status(false, at(0x3fc2_f9df), h, true));
        assert!(
            !swim_status(false, at(0x3fc2_f9df), h, false),
            "may not swim"
        );
        assert!(swim_status(true, None, h, false), "the block swims");
    }

    /// The `0x4` skip leaves the bit alone (`0x730d23` -> `0x730f24`), and so does a decision on a
    /// unit we drive in our body's place: the bit is our own body's.
    #[test]
    fn the_swim_status_is_left_alone_by_the_skip_and_by_a_unit_driven_in_our_place() {
        let deep = Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0);
        let mut p = player_at(0.0);
        p.modes.flags2 = SKIPS_SWIM_DECISION;
        update_swimming(&mut p, deep, PLAYER);
        assert!(!p.swim_status, "skipped");
        let mut p = player_at(0.0);
        p.swim_status = true;
        p.modes.flags2 = SKIPS_SWIM_DECISION;
        update_swimming(&mut p, None, PLAYER);
        assert!(p.swim_status, "skipped, kept");
        let mut p = player_at(0.0);
        p.foreign_mover = Some(0xBB);
        assert!(
            update_swimming(&mut p, deep, PLAYER),
            "the driven unit swims"
        );
        assert!(!p.swim_status, "our body's bit is untouched");
    }

    /// On a live server path the decision's start and stop apply to the block at once (`0x6ee957`
    /// -> `0x989689`; `0x6eea50` -> `0x98bff0`): the start swims the block and ends its fall in the
    /// decision itself, and the status bit reads the block as the verb left it (`0x730ec5`), so a
    /// stop clears the bit in the same decision, where a queued stop keeps it one more.
    #[test]
    fn on_a_live_path_the_swim_verbs_apply_at_once_and_the_bit_reads_them() {
        use benilla_movement::flags::{FALLING, SWIMMING};
        let deep = Some(swim_enter_depth(HUMAN_MALE) as f32 + 1.0);
        let shallow = Some(swim_exit_depth(HUMAN_MALE) - 0.5);
        // Falling down the path into deep water: the block swims at once, its fall ended.
        let mut p = player_at(0.0);
        assert!(p.driven.block.start_falling(0.0));
        assert!(update_swimming_as(&mut p, deep, PLAYER, Verbs::AtOnce));
        assert_ne!(
            p.driven.block.flags & SWIMMING,
            0,
            "the block swims in the decision"
        );
        assert_eq!(p.driven.block.flags & FALLING, 0, "and its fall ends");
        assert!(p.swim_status);
        // Queued, the block waits for the next update.
        let mut q = player_at(0.0);
        assert!(q.driven.block.start_falling(0.0));
        assert!(update_swimming_as(&mut q, deep, PLAYER, Verbs::Queued));
        assert_eq!(
            q.driven.block.flags & SWIMMING,
            0,
            "queued for the next update"
        );
        // A swimmer's stop at once clears the bit with it.
        let mut p = player_at(0.0);
        p.driven.block.start_swim();
        (p.swimming, p.swim_status) = (true, true);
        assert!(!update_swimming_as(&mut p, shallow, PLAYER, Verbs::AtOnce));
        assert_eq!(
            p.driven.block.flags & SWIMMING,
            0,
            "the block stops in the decision"
        );
        assert!(!p.swim_status, "and the bit falls with it");
        // Queued, the bit stays up through the stopping decision.
        let mut q = player_at(0.0);
        q.driven.block.start_swim();
        (q.swimming, q.swim_status) = (true, true);
        assert!(!update_swimming_as(&mut q, shallow, PLAYER, Verbs::Queued));
        assert!(q.swim_status, "a queued stop keeps it a decision");
    }

    /// The swim start's Swimming (`0x72123a`) fires ahead of the usable update a change of the
    /// status bit runs (`0x730f1e`); a swimmer's tick changes nothing, a launch held back in deep
    /// water changes the bit without a start, and a stop runs the update a decision later, when
    /// the stopped block clears the bit.
    #[test]
    fn the_swim_status_s_change_runs_the_usable_update_behind_the_start() {
        use bevy::ecs::system::RunSystemOnce;
        let deep = swim_enter_depth(HUMAN_MALE) as f32 + 1.0;
        let shallow = swim_exit_depth(HUMAN_MALE) - 0.5;
        let run = |mut player: Player, depth: f32| -> String {
            let mut w = crate::windows::action::usable_cache::tests::world(Vec::new(), &[], &[]);
            w.insert_resource(crate::windows::tutorial::Tutorials::banked_for_test());
            let script = benilla_ui::script::UiScript::new().unwrap();
            script
                .run(
                    "SEEN = {} local f = CreateFrame('Frame')                      f:RegisterEvent('TUTORIAL_TRIGGER') f:RegisterEvent('SPELL_UPDATE_USABLE')                      f:SetScript('OnEvent', function(_, e, n)                      SEEN[#SEEN + 1] = e .. (n and (' ' .. n) or '') end)",
                )
                .unwrap();
            w.insert_non_send_resource(script);
            w.run_system_once(move |mut commands: Commands| {
                let was = player.swimming;
                let was_status = player.swim_status;
                decide(&mut player, Some(depth), PLAYER, was, &mut commands);
                status_edge(&mut commands, was_status, player.swim_status);
            })
            .unwrap();
            w.non_send_resource::<benilla_ui::script::UiScript>()
                .eval("return table.concat(SEEN, ',')")
                .unwrap()
        };
        assert_eq!(
            run(player_at(0.0), deep),
            "TUTORIAL_TRIGGER 28,SPELL_UPDATE_USABLE"
        );
        let swimmer = || {
            let mut p = player_at(0.0);
            p.swimming = true;
            p.swim_status = true;
            p
        };
        assert_eq!(run(swimmer(), deep), "", "already swimming");
        assert_eq!(run(swimmer(), shallow), "", "the stopping decision");
        let mut stopped = player_at(0.0);
        stopped.swim_status = true;
        assert_eq!(run(stopped, shallow), "SPELL_UPDATE_USABLE", "the next one");
        let mut launched = player_at(0.0);
        assert!(launched.driven.block.start_falling(-SWIM_JUMP_SPEED));
        assert_eq!(run(launched, deep), "SPELL_UPDATE_USABLE", "held back");
        let mut driving = player_at(0.0);
        driving.foreign_mover = Some(0xBB);
        let seen = run(driving, deep);
        assert!(
            !seen.contains("SPELL_UPDATE_USABLE"),
            "a unit in our body's place runs no update of our bit: {seen}"
        );
    }

    /// The depths and heights of the dry decisions the player handed on, emptied.
    fn handed(p: &mut Player) -> Vec<(f32, f32)> {
        assert!(p
            .dry_decisions
            .iter()
            .all(|d| d.unit == Decided::Mover && !d.create));
        std::mem::take(&mut p.dry_decisions)
            .into_iter()
            .map(|d| (d.depth, d.h))
            .collect()
    }

    /// Every decision that finds the mover not swimming hands its dry branch to the splash
    /// (`0x730db9` -> `0x730ded`): the one that starts the swim too, with the depth it read, 0 over
    /// no liquid (`0x730d42`), and the mover's height. One that finds it swimming hands nothing
    /// on, the one that ends the swim included, and the second word's `0x4` skips all (`0x730d1f`).
    #[test]
    fn each_dry_decision_is_handed_to_the_splash() {
        let mut p = player_at(0.0);
        update_swimming(&mut p, None, PLAYER);
        assert_eq!(handed(&mut p), [(0.0, HUMAN_MALE)], "no liquid");
        update_swimming(&mut p, Some(0.5), PLAYER);
        assert_eq!(handed(&mut p), [(0.5, HUMAN_MALE)], "wading");
        assert!(update_swimming(&mut p, Some(3.0), PLAYER), "starts");
        assert_eq!(handed(&mut p), [(3.0, HUMAN_MALE)], "the start's own");
        update_swimming(&mut p, Some(3.0), PLAYER);
        assert!(!update_swimming(&mut p, Some(0.5), PLAYER), "stops");
        assert!(handed(&mut p).is_empty(), "swimming, and the stop");
        update_swimming(&mut p, Some(0.5), PLAYER);
        assert_eq!(handed(&mut p), [(0.5, HUMAN_MALE)], "on foot again");
        p.modes.flags2 = SKIPS_SWIM_DECISION;
        update_swimming(&mut p, Some(0.5), PLAYER);
        assert!(handed(&mut p).is_empty(), "skipped");
    }

    /// Our body created still has had a decision in its constructor (`0x73fb44` -> `0x6eb9a6`,
    /// before `0x73fef2`) over no liquid, as no map entity is there yet (`0x77f1e8`). Dry, the
    /// first decision after the create hands it on first, silent, on the constructor's height
    /// (`0x6ebd75`) and depth 0, and only once. Swimming, it stopped the swim (`0x730e8f`): the
    /// first decision finds the body dry, hands on its own line at the real depth and starts the
    /// swim again when deep enough. A flyer keeps its swim (`0x730e83`); a skipped decision
    /// (`0x730d1f`) has nothing from it.
    #[test]
    fn our_body_s_constructor_decision_goes_first_and_silent() {
        let all = |p: &mut Player| -> Vec<(f32, f32, bool)> {
            std::mem::take(&mut p.dry_decisions)
                .into_iter()
                .map(|d| (d.depth, d.h, d.create))
                .collect()
        };
        let ctor = crate::player::DEFAULT_COLLISION_HEIGHT;
        let mut p = player_at(0.0);
        p.created_still = true;
        update_swimming(&mut p, Some(0.5), PLAYER);
        assert_eq!(
            all(&mut p),
            [(0.0, ctor, true), (0.5, HUMAN_MALE, false)],
            "the constructor's, then ours"
        );
        update_swimming(&mut p, Some(0.5), PLAYER);
        assert_eq!(all(&mut p), [(0.5, HUMAN_MALE, false)], "once");
        p.created_still = true;
        splash_only(&mut p, Some(1.0), 0.0, false);
        assert_eq!(
            all(&mut p),
            [(0.0, ctor, true), (1.0, HUMAN_MALE, false)],
            "out of control too"
        );
        // Swimming, 3 yd deep: stopped, decided dry on our own line (0.81 under 3.0), swims again.
        let mut p = player_at(0.0);
        p.swimming = true;
        p.mover_pitch = 0.5;
        p.driven.block.start_swim();
        p.created_still = true;
        assert!(update_swimming(&mut p, Some(3.0), PLAYER), "swims again");
        assert_eq!(all(&mut p), [(3.0, HUMAN_MALE, false)], "swimming");
        assert!(!p.created_still);
        assert_eq!(p.mover_pitch, 0.0, "the stop ends the pitch");
        // 1 yd deep: stopped and left dry, falling from rest.
        let mut p = player_at(0.0);
        p.swimming = true;
        p.driven.block.start_swim();
        p.created_still = true;
        assert!(
            !update_swimming(&mut p, Some(1.0), PLAYER),
            "too shallow to start"
        );
        assert_eq!(all(&mut p), [(1.0, HUMAN_MALE, false)], "shallow");
        let word = p.driven.block.flags;
        assert_eq!(
            word & (benilla_movement::flags::SWIMMING | benilla_movement::flags::FALLING),
            benilla_movement::flags::FALLING,
            "the stop's fall"
        );
        // Created moving, the swimmer is decided swimming: nothing handed on.
        let mut p = player_at(0.0);
        p.swimming = true;
        update_swimming(&mut p, Some(3.0), PLAYER);
        assert!(all(&mut p).is_empty(), "moving");
        // A flyer is left swimming.
        let mut p = player_at(0.0);
        p.swimming = true;
        p.flying = true;
        p.created_still = true;
        update_swimming(&mut p, Some(3.0), PLAYER);
        assert!(all(&mut p).is_empty() && p.swimming, "flying");
        // Out of control, the stopped swimmer's line is handed on, its swim left to the word.
        let mut p = player_at(0.0);
        p.created_still = true;
        splash_only(&mut p, Some(1.0), 0.0, true);
        assert_eq!(
            all(&mut p),
            [(1.0, HUMAN_MALE, false)],
            "out of control, swimming"
        );
        splash_only(&mut p, Some(1.0), 0.0, true);
        assert!(all(&mut p).is_empty(), "then the word's swim");
        let mut p = player_at(0.0);
        p.modes.flags2 = SKIPS_SWIM_DECISION;
        p.created_still = true;
        update_swimming(&mut p, Some(0.5), PLAYER);
        assert!(all(&mut p).is_empty() && !p.created_still, "skipped");
    }

    /// While the server moves our body out of our control, only the splash line of the decision
    /// 12340 makes is handed on, from the word's SWIMMING.
    #[test]
    fn a_body_out_of_control_hands_on_its_splash_line() {
        let mut p = player_at(0.0);
        splash_only(&mut p, Some(1.0), 0.0, false);
        assert_eq!(handed(&mut p), [(1.0, HUMAN_MALE)]);
        splash_only(&mut p, None, 0.0, false);
        assert_eq!(handed(&mut p), [(0.0, HUMAN_MALE)], "no liquid");
        splash_only(&mut p, Some(1.0), 0.0, true);
        assert!(handed(&mut p).is_empty(), "swimming");
        p.modes.flags2 = SKIPS_SWIM_DECISION;
        splash_only(&mut p, Some(1.0), 0.0, false);
        assert!(handed(&mut p).is_empty(), "skipped");
    }
}
