//! Area triggers: notice the player entering an `AreaTrigger.dbc` volume and send
//! `CMSG_AREATRIGGER`; the server decides what the trigger does.
//!
//! The reference's check (`0x6dbe30`, containment `0x6ce140`) runs on a 100 ms timer: only the
//! current map's rows are candidates (`0x6d2f70`); while the player is still inside the latched
//! trigger nothing is sent; once they leave, the first containing row in file order is latched
//! and sent, a `MSG_MOVE_HEARTBEAT` first; a map change clears the latch. So a portal fires once
//! per entry, and a portal's destination is authored outside the return trigger, so a round trip
//! is not a loop.
//!
//! The server re-checks the claim against the last position we reported, with no slop but an
//! inn's 5 yd, and ignores it while taxi-flying (AzerothCore `Handlers/MiscHandler.cpp:729`); the
//! heartbeat is what puts that position inside a volume as thin as the Stockades door.
//!
//! A GM teleport straight into a volume sends this in the same instant as the teleport ack, and
//! the server may test it against the pre-teleport position and ignore it; the latch does not
//! retry. Probe by moving into the volume instead.

use benilla_assets::coords::bevy_to_wow;
use benilla_formats::AreaTriggerCatalog;
use bevy::prelude::*;

use crate::player::Player;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_session::char_select::ClientState;
use benilla_session::net::{ClientCommand, NetCommands};
use benilla_world::world_map::CurrentMap;

/// The `AreaTrigger.dbc` catalog, bucketed by map; absent when the data did not load.
#[derive(Resource)]
pub(crate) struct AreaTriggers(pub(crate) AreaTriggerCatalog);

/// The latched trigger and its map: the reference's current-trigger pointer (`0xc9d330`), cleared
/// on a map change and kept across a same-map reconnect, as the reference does.
#[derive(Resource, Default)]
pub(crate) struct InsideTrigger(Option<(u32, u32)>);

impl InsideTrigger {
    /// One check in the reference's order (`0x6dbe30`): nothing while still inside the latched
    /// volume, else latch and return the first trigger on this map containing `p`.
    fn step(&mut self, triggers: &AreaTriggerCatalog, map_id: u32, p: [f32; 3]) -> Option<u32> {
        if let Some((latched_map, id)) = self.0 {
            let still_in = latched_map == map_id
                && triggers
                    .on_map(map_id)
                    .iter()
                    .find(|t| t.id == id)
                    .is_some_and(|t| t.contains(p));
            if still_in {
                return None;
            }
            self.0 = None;
        }
        let entered = triggers.first_containing(map_id, p)?;
        self.0 = Some((map_id, entered.id));
        Some(entered.id)
    }
}

pub(crate) struct AreaTriggerPlugin;

impl Plugin for AreaTriggerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InsideTrigger>()
            .init_resource::<AreaTriggerTimer>()
            .add_systems(Startup, load_area_triggers.after(AssetSet::Open))
            // The check is a client timer ([`crate::game_loop::ClientTimer::AreaTrigger`]): armed
            // by the game init, killed by the game's shutdown.
            .add_systems(OnEnter(ClientState::InWorld), arm_area_triggers);
    }
}

fn load_area_triggers(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let mut chain = assets.chain.lock_recover();
    match benilla_formats::load_area_trigger_catalog(&mut chain) {
        Ok(cat) => {
            info!("area_trigger: {} triggers", cat.len());
            commands.insert_resource(AreaTriggers(cat));
        }
        Err(e) => warn!("area_trigger: AreaTrigger.dbc failed to load: {e:#}"),
    }
}

/// The check's period: the reference arms its timer for 100 ms (`0x6d2fe2`, `0x6dbe42`).
const CHECK_INTERVAL: f64 = 0.1;

/// The check's client timer (`0xc9d334`): when it comes due on the timer clock, `None` while it is
/// not armed.
#[derive(Resource, Default)]
pub(crate) struct AreaTriggerTimer(Option<f64>);

#[cfg(test)]
impl AreaTriggerTimer {
    /// A timer armed to come due at `due`.
    pub(crate) fn due_at(due: f64) -> Self {
        Self(Some(due))
    }
}

/// When the check's timer comes due.
pub(crate) fn area_trigger_timer_due(world: &World) -> Option<f64> {
    world.get_resource::<AreaTriggerTimer>()?.0
}

/// The game init's arm (`0x6d2f70`, from `0x6e8f67`): the latch cleared, the timer 100 ms out.
fn arm_area_triggers(world: &mut World) {
    let due = crate::game_loop::timer_clock_now(world) + CHECK_INTERVAL;
    world.insert_resource(InsideTrigger::default());
    world.insert_resource(AreaTriggerTimer(Some(due)));
}

/// The game's shutdown kills the timer (`0x6e031e`).
pub(crate) fn kill_area_triggers(world: &mut World) {
    if let Some(mut timer) = world.get_resource_mut::<AreaTriggerTimer>() {
        timer.0 = None;
    }
}

/// The timer's callback (`0x6dbe30`), from the client timers' dispatch: it arms itself 100 ms out
/// first (`0x6dbe42`), then checks.
pub(crate) fn check_area_triggers(world: &mut World) {
    let due = crate::game_loop::timer_clock_now(world) + CHECK_INTERVAL;
    world.insert_resource(AreaTriggerTimer(Some(due)));
    crate::ui_host::script_calls::step_ran(world.run_system_cached(check));
}

/// The check: nothing while still inside the latched volume, else the entered trigger's claim.
fn check(
    triggers: Option<Res<AreaTriggers>>,
    map: Option<Res<CurrentMap>>,
    mut player: ResMut<Player>,
    mut inside: ResMut<InsideTrigger>,
    net: Res<NetCommands>,
    time: Res<Time>,
) {
    let (Some(triggers), Some(map)) = (triggers, map) else {
        return;
    };
    // Before the server has placed us, `pos` is not a server position.
    if !player.active {
        return;
    }
    let now = time.elapsed_secs();
    let here = bevy_to_wow(player.pos);
    let Some(trigger_id) = inside.step(&triggers.0, map.0, here) else {
        return;
    };
    // The server tests the claim against our last report, so report here first (`0x6dbf8e`).
    crate::player::heartbeat_now(&net.0, &mut player, now);
    let _ = net.0.send(ClientCommand::AreaTrigger { trigger_id });
    // At `info`: entries are rare, and this line tells whether the client saw the volume at all.
    info!(
        "area_trigger: entered {trigger_id} on map {} at [{:.2}, {:.2}, {:.2}]",
        map.0, here[0], here[1], here[2]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real_catalog() -> Option<AreaTriggerCatalog> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        Some(benilla_formats::load_area_trigger_catalog(&mut chain).expect("AreaTrigger.dbc"))
    }

    /// The state machine over the real table: the Darnassus portal pair and the Southshore inn's
    /// box trigger. Skips without client data.
    #[test]
    fn a_trigger_fires_once_per_entry_and_re_arms_on_leaving() {
        let Some(cat) = real_catalog() else { return };
        let mut inside = InsideTrigger::default();

        // Rut'theran Village's portal (542, a 10 yd sphere).
        let ruttheran = [8799.41, 969.787, 30.2409];
        assert_eq!(inside.step(&cat, 1, ruttheran), Some(542));
        assert_eq!(
            inside.step(&cat, 1, ruttheran),
            None,
            "standing in a portal must not re-report it — that is the teleport loop"
        );

        // The Darnassus landing spot lies outside the return trigger (527, 10 yd), 17.2 yd from
        // its centre: nothing fires and the latch re-arms.
        let darnassus_arrival = [9946.25, 2612.97, 1316.49];
        assert_eq!(inside.step(&cat, 1, darnassus_arrival), None);

        assert_eq!(inside.step(&cat, 1, [9947.48, 2630.04, 1318.6]), Some(527));

        // The Southshore inn's box trigger (708) on map 0 fires while one is latched on map 1.
        assert_eq!(
            inside.step(&cat, 0, [-854.547, -576.314, 18.4659]),
            Some(708)
        );
        assert_eq!(inside.step(&cat, 0, [-854.593, -576.207, 18.5563]), None);

        // The Deadmines entrance (78), an instance portal: a 7 yd sphere on map 0.
        assert_eq!(inside.step(&cat, 0, [-11208.5, 1685.34, 25.7612]), Some(78));
    }

    #[test]
    fn open_ground_and_unknown_maps_are_silent() {
        let Some(cat) = real_catalog() else { return };
        let mut inside = InsideTrigger::default();
        assert_eq!(inside.step(&cat, 0, [0.0, 0.0, 0.0]), None);
        assert_eq!(inside.step(&cat, 9999, [8799.41, 969.787, 30.2409]), None);
    }

    /// The Stockades door (101), a box under 5 yd deep: the frame a run first lands inside it, the
    /// last 500 ms heartbeat is still outside, so the check reports the live pose before the claim
    /// the server tests against it. Skips without client data.
    #[test]
    fn the_stockades_claim_goes_out_behind_a_heartbeat_from_inside_the_door() {
        use bevy::ecs::system::RunSystemOnce;
        let Some(cat) = real_catalog() else { return };

        // A live walk-in: the last scheduled heartbeat and the frame the check fired.
        let last_heartbeat = [-8765.55, 845.69, 87.83];
        let entered = [-8763.73, 847.11, 86.97];
        let door = *cat.get(101).expect("trigger 101 (Stockades entrance)");
        assert!(!door.contains(last_heartbeat), "{door:?}");
        assert!(door.contains(entered), "{door:?}");

        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(AreaTriggers(cat));
        world.insert_resource(CurrentMap(0));
        world.insert_resource(InsideTrigger::default());
        world.insert_resource(NetCommands(tx));
        world.insert_resource(Time::<()>::default());
        let mut player = Player::default();
        player.active = true;
        player.pos = benilla_assets::coords::wow_to_bevy(entered);
        world.insert_resource(player);
        world
            .run_system_once(check_area_triggers)
            .expect("run_system_once");

        match rx.try_recv().expect("a heartbeat goes first") {
            ClientCommand::Move {
                kind: benilla_session::net::MoveKind::Heartbeat,
                pos,
                ..
            } => {
                let d = (0..3)
                    .map(|i| (pos[i] - entered[i]).abs())
                    .fold(0.0, f32::max);
                assert!(d < 1e-3, "the heartbeat reports the live pose: {pos:?}");
            }
            other => panic!("expected a heartbeat, got {other:?}"),
        }
        match rx.try_recv().expect("then the claim") {
            ClientCommand::AreaTrigger { trigger_id } => assert_eq!(trigger_id, 101),
            other => panic!("expected CMSG_AREATRIGGER, got {other:?}"),
        }
        assert!(rx.try_recv().is_err());
    }

    /// The client timers' dispatch (`0x481100`) runs the due timers earliest first (`0x481163`):
    /// the check (`0x6dbe30`) and a slot's account-data save (`0x6b9340`), armed in either order,
    /// send the claim and the upload in their due order. Skips without client data.
    #[test]
    fn the_check_and_a_save_run_earliest_first_in_either_arm_order() {
        for check_first in [true, false] {
            let Some(cat) = real_catalog() else { return };
            let dir = std::env::temp_dir().join(format!(
                "benilla-acct-timers-{check_first}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let (check_due, save_due) = if check_first {
                (-2.0, -1.0)
            } else {
                (-1.0, -2.0)
            };
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut world = World::new();
            world.insert_resource(AreaTriggers(cat));
            world.insert_resource(CurrentMap(0));
            world.insert_resource(InsideTrigger::default());
            world.insert_resource(NetCommands(tx));
            world.insert_resource(Time::<()>::default());
            // The timer clock reads 0.
            world.insert_resource(Time::<bevy::time::Real>::default());
            world.insert_resource(State::new(ClientState::InWorld));
            let mut player = Player::default();
            player.active = true;
            // Inside the Stockades door (101).
            player.pos = benilla_assets::coords::wow_to_bevy([-8763.73, 847.11, 86.97]);
            world.insert_resource(player);
            world.insert_resource(AreaTriggerTimer(Some(check_due)));
            world.insert_resource(crate::runtime::account_data::armed_for_test(
                dir.clone(),
                save_due,
            ));

            crate::game_loop::run_timers(&mut world);

            let sent: Vec<&str> = rx
                .try_iter()
                .filter_map(|c| match c {
                    ClientCommand::AreaTrigger { .. } => Some("claim"),
                    ClientCommand::AccountData(_) => Some("upload"),
                    _ => None,
                })
                .collect();
            let want = if check_first {
                ["claim", "upload"]
            } else {
                ["upload", "claim"]
            };
            assert_eq!(sent, want, "check due {check_due}, save due {save_due}");
            assert_eq!(
                area_trigger_timer_due(&world),
                Some(CHECK_INTERVAL),
                "the check re-armed itself 100 ms out"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
