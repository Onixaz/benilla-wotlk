//! A scheduled step's raise at its site: the listener runs before the step's next write and before
//! any system after it, as 12340 runs the listeners inside the raising code (`0x81b530`). The rig
//! each raising system's own test stands on.

use bevy::ecs::schedule::ExecutorKind;
use bevy::prelude::*;
use bevy::time::Real;

use benilla_protocol::ObjectFields;
use benilla_ui::script::UiScript;

use benilla_session::net::{ControlFlag, Guid, GuidIndex, ObjectStore, SelfGuid, SelfPlayer};

pub(crate) const ME: u64 = 0x5;

/// The whole client's `World`, headless, with our living player held under full control and a VM
/// whose listener logs what it reads.
pub(crate) struct RaiseRig {
    pub(crate) app: App,
    pub(crate) me: Entity,
}

impl RaiseRig {
    /// A rig listening on `events`: each logs its name, then the values of the Lua expressions
    /// `reads` (which see the event's arguments as `...`), then `HasFullControl()`.
    pub(crate) fn new(events: &[&str], reads: &str) -> Self {
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let world = app.world_mut();
        let me = world
            .spawn((
                SelfPlayer,
                Guid(ME),
                Transform::default(),
                GlobalTransform::default(),
                ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ])),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        world.resource_mut::<ControlFlag>().0 = true;
        world.init_resource::<crate::player::Player>();
        let script = UiScript::new().expect("a VM");
        let register: String = events
            .iter()
            .map(|e| format!("f:RegisterEvent('{e}') "))
            .collect();
        let comma = if reads.is_empty() { "" } else { "," };
        script
            .run(&format!(
                "LOG = {{}} \
                 local function line(...) local t = {{}} \
                   for i = 1, select('#', ...) do t[i] = tostring((select(i, ...))) end \
                   LOG[#LOG + 1] = table.concat(t, ' ') end \
                 local f = CreateFrame('Frame') {register} \
                 f:SetScript('OnEvent', function(_, e, ...) \
                   line(e{comma} {reads}, HasFullControl()) if REACT then REACT(e, ...) end end)"
            ))
            .expect("the listener loads");
        world.insert_non_send_resource(script);
        Self { app, me }
    }

    pub(crate) fn world(&mut self) -> &mut World {
        self.app.world_mut()
    }

    /// Set our player's `fields` over what it has.
    pub(crate) fn fields(&mut self, fields: &[(u16, u32)]) {
        let me = self.me;
        self.world()
            .get_mut::<ObjectStore>(me)
            .expect("our player")
            .0
            .merge(ObjectFields::from_pairs(fields));
    }

    /// Lua run with the `World` lent, as an addon's own call.
    pub(crate) fn lua(&mut self, chunk: &str) {
        crate::ui_host::script::live::with_live_world(self.world(), |s| s.run(chunk))
            .expect("a VM")
            .expect("the chunk runs");
    }

    /// The frame's clocks moved on by `secs`.
    pub(crate) fn advance(&mut self, secs: f32) {
        let by = std::time::Duration::from_secs_f32(secs);
        self.world().resource_mut::<Time>().advance_by(by);
        self.world().resource_mut::<Time<Real>>().advance_by(by);
    }

    /// What the listener logged since the last look.
    pub(crate) fn heard(&mut self) -> Vec<String> {
        self.world()
            .non_send_resource::<UiScript>()
            .eval("local t = LOG LOG = {} return t")
            .expect("the log")
    }

    /// One frame of `system`, then a later one that takes our control away; what the listener
    /// logged. A raise at its site logs control as `1`; one left to the frame's commands logs `nil`.
    pub(crate) fn frame<M>(&mut self, system: impl IntoSystem<(), (), M> + 'static) -> Vec<String> {
        frame_then(self.world(), system, |mut flag: ResMut<ControlFlag>| {
            flag.0 = false;
        });
        self.world().resource_mut::<ControlFlag>().0 = true;
        self.heard()
    }
}

/// One frame of `system`, then `later`, whose commands apply only at the frame's end, as two
/// systems with no declared sync between them.
pub(crate) fn frame_then<M, N>(
    world: &mut World,
    system: impl IntoSystem<(), (), M> + 'static,
    later: impl IntoSystem<(), (), N> + 'static,
) {
    let system: bevy::ecs::system::ScheduleSystem = Box::new(IntoSystem::into_system(system));
    let later: bevy::ecs::system::ScheduleSystem = Box::new(IntoSystem::into_system(later));
    let mut schedule = Schedule::default();
    schedule
        .set_executor_kind(ExecutorKind::SingleThreaded)
        .add_systems((system, later).chain_ignore_deferred());
    schedule.run(world);
}

/// The rig tells the two apart: a raise left to a command reads what the later system wrote.
#[test]
fn a_raise_left_to_a_command_reads_the_later_system() {
    use crate::ui_host::script::live::{fire_handler_events, UiEvents};
    fn raise(mut ui: ResMut<UiEvents>) {
        ui.fire("PLAYER_MONEY", Vec::new());
    }
    let mut rig = RaiseRig::new(&["PLAYER_MONEY"], "");
    let left_to_a_command = |ui: ResMut<UiEvents>, mut commands: Commands| {
        raise(ui);
        commands.queue(fire_handler_events);
    };
    assert_eq!(rig.frame(left_to_a_command), ["PLAYER_MONEY nil"]);
    let at_its_site = |world: &mut World| crate::ui_host::script_calls::raising_step(world, raise);
    assert_eq!(rig.frame(at_its_site), ["PLAYER_MONEY 1"]);
}
