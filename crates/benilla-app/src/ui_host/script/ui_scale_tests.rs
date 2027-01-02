//! `uiScale` and `useUiScale` on the whole client: `SetCVar` scales `UIParent` inside the call, and
//! the tick writes it again only for a new window size or a row moved outside Lua.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use super::characterization_tests::Rig;
use super::live::with_live_world;

fn lua(rig: &mut Rig, chunk: &str) {
    with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

fn scale(rig: &mut Rig) -> f32 {
    with_live_world(rig.app.world_mut(), |s| {
        s.eval::<f32>("return UIParent:GetScale()")
    })
    .expect("a VM")
    .expect("UIParent")
}

fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-4, "{a} vs {b}");
}

#[test]
fn the_tick_leaves_the_scale_set_cvar_and_a_script_wrote() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.run(2);
    lua(
        &mut rig,
        r#"SetCVar("useUiScale", "1")
           SetCVar("uiScale", "0.8")
           assert(math.abs(UIParent:GetScale() - 0.8) < 1e-4, UIParent:GetScale())
           SetCVar("uiScale", "0.64")
           UIParent:SetScale(0.5)"#,
    );
    rig.run(3);
    near(scale(&mut rig), 0.5);

    // The switch, both ways, with a script's own scale after each.
    lua(
        &mut rig,
        r#"SetCVar("useUiScale", "0") UIParent:SetScale(0.5)"#,
    );
    rig.run(3);
    near(scale(&mut rig), 0.5);
    lua(
        &mut rig,
        r#"SetCVar("useUiScale", "1") UIParent:SetScale(0.5)"#,
    );
    rig.run(3);
    near(scale(&mut rig), 0.5);

    // A row moved outside Lua reaches `UIParent` by the tick.
    let cvars = rig
        .app
        .world_mut()
        .resource_mut::<crate::runtime::cvars::Cvars>();
    cvars.into_inner().set("uiScale", "0.9");
    rig.run(3);
    near(scale(&mut rig), 0.9);

    // So does a new window size: `useUiScale` off, 768 / 800.
    lua(&mut rig, r#"SetCVar("useUiScale", "0")"#);
    rig.run(1);
    let world = rig.app.world_mut();
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    windows
        .single_mut(world)
        .expect("one window")
        .resolution
        .set(1280.0, 800.0);
    rig.run(3);
    near(scale(&mut rig), 768.0 / 800.0);
    // And the call after it resolves from the new size.
    lua(
        &mut rig,
        r#"UIParent:SetScale(0.5) SetCVar("useUiScale", "0")"#,
    );
    near(scale(&mut rig), 768.0 / 800.0);
}
