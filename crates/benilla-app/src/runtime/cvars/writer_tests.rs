//! Each kind of engine writer runs its rows' callbacks before it returns, as 12340's set does for
//! every writer (`0x7668c0` -> `0x7668ec`): an observer has seen the new value by the writer's next
//! line, with no frame run.

use bevy::prelude::*;

use super::{commit_latched, load_scope, set, CvarChanged, Cvars, Scope, SetOutcome};
use crate::player::CameraControl;
use benilla_ui::script::UiScript;

/// What a callback saw: the row, the value it was handed and the value the table held.
#[derive(Resource, Default)]
struct Seen(Vec<(String, String, String)>);

fn watch(ev: On<CvarChanged>, cvars: Res<Cvars>, mut seen: ResMut<Seen>) {
    let held = cvars.get(&ev.name).unwrap_or_default().to_string();
    seen.0.push((ev.name.clone(), ev.new.clone(), held));
}

/// A world with the table and one callback on every row.
fn world() -> World {
    let mut world = World::new();
    world.init_resource::<Cvars>();
    world.init_resource::<Seen>();
    world.add_observer(watch);
    world
}

/// The callbacks run since the last ask, each `row=value`, the value also the table's.
fn seen(world: &mut World) -> Vec<String> {
    std::mem::take(&mut world.resource_mut::<Seen>().0)
        .into_iter()
        .map(|(name, new, held)| {
            assert_eq!(
                new, held,
                "{name}: the callback reads the value it was handed"
            );
            format!("{name}={new}")
        })
        .collect()
}

/// A plain write, and one that moves nothing or is refused, which runs none.
#[test]
fn a_set_runs_its_callback() {
    let mut world = world();
    assert_eq!(set(&mut world, "gameTip", "7"), SetOutcome::Changed);
    assert_eq!(seen(&mut world), ["gameTip=7"]);
    assert_eq!(set(&mut world, "GAMETIP", "7"), SetOutcome::Unchanged);
    assert_eq!(set(&mut world, "gameTip", "wat"), SetOutcome::Refused);
    assert_eq!(seen(&mut world), [] as [String; 0]);
}

/// The console's `set` and its bare `name value`.
#[test]
fn a_console_line_runs_its_callback() {
    let mut world = world();
    world.init_resource::<crate::runtime::console::ConsoleCommands>();
    crate::runtime::console::execute(&mut world, "Sound_MusicVolume 0.7");
    assert_eq!(seen(&mut world), ["Sound_MusicVolume=0.7"]);
}

/// The UI shutdown's saves: the camera's two rows and the completed tutorials.
#[test]
fn the_shutdowns_saves_run_their_callbacks() {
    let mut world = world();
    world.insert_resource(CameraControl::at_distance_for_test(11.0));
    crate::player::save_camera_to_cvars(&mut world);
    assert_eq!(seen(&mut world), [] as [String; 0], "no camera, no save");
    world.spawn((
        crate::player::FlyCam::test_default(),
        benilla_world::view::WorldCamera,
    ));
    crate::player::save_camera_to_cvars(&mut world);
    assert_eq!(
        seen(&mut world)
            .iter()
            .map(|s| s.split('=').next().unwrap_or_default())
            .collect::<Vec<_>>()[0],
        "cameraSavedDistance"
    );

    world.init_resource::<crate::frames::tutorial::Tutorials>();
    world
        .resource_mut::<crate::frames::tutorial::Tutorials>()
        .complete_for_test(3);
    crate::frames::tutorial::save_flagged(&mut world);
    assert_eq!(seen(&mut world).len(), 1, "flaggedTutorials");
}

/// A vehicle seat's zoom, whose save runs ahead of the distance it reads back (`0x600590`).
#[test]
fn the_vehicle_zoom_runs_its_saves_callbacks() {
    let mut world = world();
    world.insert_resource(CameraControl::at_distance_for_test(12.0));
    crate::player::camera_zoom::set_vehicle_zoom(&mut world, (true, 0.0, true), None);
    assert_eq!(seen(&mut world), ["cameraSavedDistance=12.000000"]);
}

/// A callback's own write runs whole inside the first: the output driver's index names its device
/// (`0x4d0dd0`).
#[test]
fn a_callbacks_own_write_runs_its_callback() {
    let mut world = world();
    world.insert_resource(crate::sound::engine::OutputDrivers(vec!["Speakers".into()]));
    world.add_observer(crate::sound::engine::on_driver_index);
    set(&mut world, "Sound_OutputDriverIndex", "1");
    let mut ran = seen(&mut world);
    ran.sort();
    assert_eq!(
        ran,
        [
            "Sound_OutputDriverIndex=1",
            "Sound_OutputDriverName=Speakers"
        ]
    );
}

/// A `config-cache.wtf` run in: each line's callback ahead of the next line, and the VM's mirror
/// with the rows.
#[test]
fn a_scopes_file_runs_each_lines_callback() {
    let mut world = world();
    let mut vm = UiScript::new().expect("a VM");
    load_scope(
        &mut world,
        &mut vm,
        Scope::Character,
        "SET minimapZoom \"5\"\nSET minimapInsideZoom \"1\"\n",
    );
    assert_eq!(seen(&mut world), ["minimapZoom=5", "minimapInsideZoom=1"]);
    assert_eq!(vm.cvar("minimapZoom").as_deref(), Some("5"));
}

/// A latched row's write is staged and runs none; `RestartGx`'s commit runs it.
#[test]
fn a_latched_rows_commit_runs_its_callback() {
    let mut world = world();
    assert_eq!(set(&mut world, "gxVSync", "0"), SetOutcome::Staged);
    assert_eq!(seen(&mut world), [] as [String; 0]);
    assert_eq!(commit_latched(&mut world), 1);
    assert_eq!(seen(&mut world), ["gxVSync=0"]);
}

/// What a callback raises reaches the VM's listeners before the write returns (the raise
/// `0x81b530` runs them inside the callback).
#[test]
fn a_callbacks_event_fires_inside_the_write() {
    let mut world = world();
    world.add_observer(
        |_: On<CvarChanged>, mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
            ui.fire("GUILD_ROSTER_UPDATE", Vec::new());
        },
    );
    world.init_resource::<crate::ui_host::script::live::UiEvents>();
    let vm = UiScript::new().expect("a VM");
    vm.run(
        r#"SEEN = 0
           local f = CreateFrame("Frame")
           f:RegisterEvent("GUILD_ROSTER_UPDATE")
           f:SetScript("OnEvent", function() SEEN = SEEN + 1 end)"#,
    )
    .expect("the listener");
    world.insert_non_send_resource(vm);
    set(&mut world, "guildShowOffline", "0");
    let seen: i32 = world
        .non_send_resource::<UiScript>()
        .eval("return SEEN")
        .expect("the count");
    assert_eq!(seen, 1);
}

/// `gxApi` names the renderer's backend from the boot load on, and no file keeps it.
#[test]
fn the_render_backend_is_known_at_the_boot_load() {
    let mut app = super::tests::cvar_app();
    app.update();
    let cvars = app.world().resource::<Cvars>();
    assert_eq!(cvars.get("gxApi"), Some(""), "headless: the registered one");
    assert!(cvars.is_session_owned("gxApi"));
}
