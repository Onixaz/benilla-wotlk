//! The world-mouseover tooltip and the spell tooltip views. The world tooltip rebuilds once per
//! hover-target change and a lost hover arms a fade; the pick is [`Hovered`] or
//! [`HoveredObject`], arbitrated by [`go_is_nearest`] as the click router does. A spell view is
//! built at the hover by [`spell_view`].

#[cfg(test)]
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use benilla_ui::script::TooltipTint;
use benilla_ui::strings::Arg;

use crate::target::{go_is_nearest, Hovered, HoveredObject, MouseoverGuid, GO_FLAG_LOCKED};
use crate::units::names::NameCache;
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

pub(crate) mod spell_view;

pub struct UiTooltipPlugin;

impl Plugin for UiTooltipPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MouseoverTrack>()
            .init_resource::<MouseoverGuid>()
            // The world frame's object track (`0x4fa329` -> `0x4f5980`), after its hit test and the
            // cursor it writes.
            .configure_sets(
                crate::game_loop::WorldFrameWork,
                MouseoverTrackSet.after(crate::ui_host::cursor::WorldCursorSet),
            )
            .add_systems(
                crate::game_loop::WorldFrameWork,
                drive_mouseover_tooltip
                    .run_if(crate::ui_host::script::ingame_ui_up)
                    .in_set(MouseoverTrackSet)
                    .after(crate::target::WorldPick),
            );
    }
}

/// [`drive_mouseover_tooltip`]'s step in the world frame's layer update.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MouseoverTrackSet;

/// Fill a key's template from the VM's `GlobalStrings.lua`; no string shows nothing.
fn keyed(get: &dyn Fn(&str) -> Option<String>, key: &str, args: &[Arg<'_>]) -> Option<String> {
    let text = benilla_ui::strings::fill(&get(key)?, args);
    (!text.is_empty()).then_some(text)
}

/// What the world tooltip was last built for; the reference rebuilds once per hover-target change.
#[derive(Default, PartialEq, Clone, Copy)]
enum LastHover {
    #[default]
    None,
    Unit(u64),
    Go(u64),
    /// A hovered corpse object, keyed on the corpse's guid.
    Corpse(u64),
}

/// The track moving to `next` (`0x51f7eb`-`0x51f82d`): the old plate fades (`0x51f807`) on any
/// change, a plate built or not, and the track holds the new object.
fn track_moves(last: &mut LastHover, next: LastHover, calls: &mut PlateCalls) {
    if *last != LastHover::None {
        calls.push(Box::new(|s| s.world_tooltip_fade()));
    }
    *last = next;
}

/// The world frame's object track (`[+0x2c8]`): the object its last update published. An unchanged
/// pick returns early (`0x4f599d`-`0x4f59ad`), so a plate Lua takes mid-hover stays gone and a held
/// plate is rebuilt only by its own callbacks; the target break drops it ([`drop_track`]).
#[derive(Resource, Default)]
pub(crate) struct MouseoverTrack(crate::ui_host::script::VmMemo<LastHover>);

/// The corpse plate's unique ask on `owner`'s record (`0x622491`, `0x62246f`): its callback
/// (`0x61dd20`) linked once while the record is pending (`0x67d84a`-`0x67d876`), run once when it
/// lands or is refused.
fn ask_corpse_name(waits: &mut crate::units::names::NameWaits, owner: u64) {
    waits.wait_once(
        crate::units::names::NameKey::Player(owner),
        crate::units::names::NameWait::Corpse,
    );
}

/// The world-hover driver's memory, one `SystemParam` because the driver is at Bevy's 16-param
/// ceiling.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct HoverMemo<'w, 's> {
    last: ResMut<'w, MouseoverTrack>,
    /// The track's published guid (`[0xbd07a0]`).
    published: ResMut<'w, MouseoverGuid>,
    /// The hover probe's last trace line, so a stationary probe logs it once.
    trace: Local<'s, String>,
    /// The mouse focus's unit; `Option`, as a harness without the target plugin holds none.
    focus: Option<Res<'w, crate::target::FocusFrameUnit>>,
    over_ui: Option<Res<'w, crate::ui_host::script::PointerOverUi>>,
    /// The published unit came from the mouse focus's lookup, not from a world pick.
    from_focus: Local<'s, bool>,
    /// The name records' callback list, for a corpse plate whose owner name missed.
    name_waits: Option<ResMut<'w, crate::units::names::NameWaits>>,
}

/// The target break's track leg (`0x5243d8`-`0x5243f4`): where the published mouseover is `guid`,
/// the track runs with no object (`0x4f5980`), which zeroes `"mouseover"` (`0x51f7eb`) and fades
/// the plate (`0x51f807`); the next update's pick sets it again, with its `UPDATE_MOUSEOVER_UNIT`.
pub(crate) fn drop_track(world: &mut World, guid: u64) {
    let Some(mut published) = world.get_resource_mut::<MouseoverGuid>() else {
        return;
    };
    if published.0 != Some(guid) {
        return;
    }
    published.0 = None;
    // Only this object's pick: the leg reads `[0xbd07a0]` alone and leaves a newer pick standing.
    if let Some(mut hovered) = world
        .get_resource_mut::<Hovered>()
        .filter(|h| h.guid == Some(guid))
    {
        hovered.target = None;
        hovered.guid = None;
    }
    let Some(script) = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .map(benilla_ui::script::UiScript::share)
    else {
        return;
    };
    if let Some(mut track) = world.get_resource_mut::<MouseoverTrack>() {
        *track.0.get(&script) = LastHover::None;
    }
    crate::ui_host::script::safe_world::lend(world, |s| s.world_tooltip_fade());
}

/// The world frame's exit (`0x4f5c10`), inside the focus change behind its `OnLeave` (`0x4f5c23`)
/// and ahead of the new focus's `OnEnter` (`0x494719`): a tracked object (`0x4f5c28`-`0x4f5c38`)
/// runs the track with nothing (`0x4f5c4d`), which zeroes `"mouseover"` (`0x51f7eb`, `0x51f82d`)
/// and fades the plate (`0x51f807`), and the cell clears (`0x4f5c55`, `0x4f5c5b`). Then,
/// tracked object or not, the cursor resets to the base mode (`0x4f5c62` -> `0x616920`), and last
/// the ground reticle's cell goes to 3, not drawn (`0x4f5c67`), which this frame's draw reads
/// (`0x4f9122`) and every later pass off the world frame repeats (`0x4fa266`).
pub(crate) fn world_frame_exit(lua: &mlua::Lua) {
    let mut script = benilla_ui::script::UiScript::in_call(lua);
    let tracked = crate::ui_host::script::safe_world::with_world(|world| {
        // Off the world frame there is no kind-2 hit (`0x4fa094` -> `0x4fa147`): the plate hover
        // the last pass's pick left names nobody.
        if let Some(mut plate) = world.get_resource_mut::<crate::units::vplates::PlateHover>() {
            plate.0 = None;
        }
        // The exit's last store (`0x4f5c67`); nothing between it and the track reads the cell.
        crate::target::store_reticle_cell(world, crate::target::ReticleCell::NotDrawn);
        let mut track = world.get_resource_mut::<MouseoverTrack>()?;
        let last = track.0.get(&script);
        if *last == LastHover::None {
            return None;
        }
        *last = LastHover::None;
        world.get_resource_mut::<MouseoverGuid>()?.0 = None;
        Some(())
    })
    .flatten()
    .is_some();
    if tracked {
        script.world_tooltip_fade();
    }
    script.reset_cursor();
}

/// A rebuild callback on the unit `guid` (`0x512ab0`): the plate holding it, shown and not fading,
/// is built again on the guid (`0x512af1`).
fn refresh_held(ui: &mut crate::ui_host::script::live::UiEvents, guid: u64) {
    ui.write(move |script| script.refresh_unit_tooltip(guid));
}

/// A held unit's name callback on a success (`0x728ca3`, unit lookup `0x728cc1`): its nameplate
/// released (`0x728cd1`), then its unit-name update (`0x728cd7` -> `0x512b00`): the tooltip leg
/// (`0x512b2a`), then `UNIT_NAME_UPDATE` to every token naming the unit (`0x512b3f`).
pub(crate) fn unit_name_landed(world: &mut World, guid: u64) {
    if held_unit(world, guid).is_some() {
        let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
        ui.write(move |script| script.release_nameplate(guid));
        refresh_held(&mut ui, guid);
        ui.unit_signal(guid, "UNIT_NAME_UPDATE", Vec::new());
    }
}

/// The unit-name update (`0x512b00`) a type handler runs: a player's chosen title or its
/// `PLAYER_BYTES_3` byte 2 moved (`0x6cdd87`, registered at `0x6e46ee`, `0x6e4717`).
pub(crate) fn unit_name_update(ui: &mut crate::ui_host::script::live::UiEvents, guid: u64) {
    refresh_held(ui, guid);
    ui.unit_signal(guid, "UNIT_NAME_UPDATE", Vec::new());
}

/// The creature record's callback on each unit that asked (`0x72cde0`, unit lookup `0x72ce26`):
/// its nameplate released (`0x72ce36`), and its unit-name update's tooltip leg (`0x72ce5c` ->
/// `0x512b2a`) on the tooltip's held unit of `entry`.
pub(crate) fn creature_landed(world: &mut World, entry: u32) {
    // Each held unit of the entry, the units that asked: its plate released (`0x72ce36`), then the
    // unit-name update's signal and `UNIT_CLASSIFICATION_CHANGED` to every token naming it
    // (`0x72ce5c` -> `0x512b3f`, `0x72ce67`).
    let mut askers: Vec<u64> = world
        .query::<(&benilla_session::net::Guid, &ObjectStore)>()
        .iter(world)
        .filter(|(_, s)| s.0.is_unit() && s.0.object_entry() == Some(entry))
        .map(|(g, _)| g.0)
        .collect();
    askers.sort_unstable();
    if !askers.is_empty() {
        let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
        for guid in askers {
            ui.write(move |script| script.release_nameplate(guid));
            ui.unit_signal(guid, "UNIT_NAME_UPDATE", Vec::new());
            ui.unit_signal(guid, "UNIT_CLASSIFICATION_CHANGED", Vec::new());
        }
    }
    let Some(guid) = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .and_then(benilla_ui::script::UiScript::unit_tooltip_guid)
    else {
        return;
    };
    if held_unit(world, guid).and_then(|s| s.0.object_entry()) == Some(entry) {
        let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
        refresh_held(&mut ui, guid);
    }
}

/// The flags callback's tooltip update (`0x73c545`-`0x73c55f`): `UNIT_FLAG_SKINNABLE` moved.
pub(crate) fn skinnable_watch(ui: &mut crate::ui_host::script::live::UiEvents, guid: u64) {
    refresh_held(ui, guid);
}

/// The unit `guid`'s `UNIT_FIELD_HEALTH` moved, at the values handler's step: the watcher a plate
/// holding it registered (`0x6212e5`) sets its bar from the object (`0x61bf10`).
pub(crate) fn health_watch(
    ui: &mut crate::ui_host::script::live::UiEvents,
    guid: u64,
    store: &ObjectStore,
) {
    let health = store.0.unit_health().unwrap_or(0);
    let max = store.0.unit_max_health().unwrap_or(0);
    ui.write(move |script| script.unit_health(guid, health, max));
}

/// A destructible building's `GAMEOBJECT_BYTES_1` byte 3 moved, at the values handler's step: the
/// watcher the plate registered (`0x626d99`) sets its bar to `byte / 255` (`0x61bf80`).
pub(crate) fn object_health_watch(
    ui: &mut crate::ui_host::script::live::UiEvents,
    guid: u64,
    store: &ObjectStore,
) {
    let health = health_fraction(store.0.gameobject_anim_progress());
    ui.write(move |script| script.object_health(guid, health));
}

/// The corpse plate's name callback (`0x61dd20`) at its turn on its owner's record: on a success
/// (`0x61dd26`), a tooltip still holding a corpse (`0x61dd30`-`0x61dd40`) builds it again
/// (`0x61dd4e` -> `0x622410`).
pub(crate) fn corpse_name_landed(world: &mut World, success: bool) {
    if !success {
        return;
    }
    let Some(corpse) = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .and_then(benilla_ui::script::UiScript::tooltip_corpse_guid)
    else {
        return;
    };
    let (held, line) = corpse_plate(world, corpse);
    crate::ui_host::script::safe_world::lend(world, |s| {
        s.world_tooltip_corpse(held.then_some(corpse), line.as_deref(), false);
    });
}

/// The corpse plate's build off the World (`0x622410`): whether the corpse object is there
/// (`0x62243b`), and its line once its owner's name is cached, asking with the callback on a miss
/// (`0x622491`).
fn corpse_plate(world: &mut World, corpse: u64) -> (bool, Option<String>) {
    let Some(store) = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&corpse).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
    else {
        return (false, None);
    };
    let owner = store.0.corpse_owner();
    let name = owner.and_then(|owner| {
        let names = world.get_resource::<NameCache>()?;
        let commands = world.get_resource::<NetCommands>()?;
        names.resolve(owner, commands).map(str::to_string)
    });
    if let (Some(owner), None, Some(mut waits)) = (
        owner,
        &name,
        world.get_resource_mut::<crate::units::names::NameWaits>(),
    ) {
        ask_corpse_name(&mut waits, owner);
    }
    let line = name.and_then(|name| {
        let script = world.get_non_send_resource::<benilla_ui::script::UiScript>()?;
        keyed(
            &|key: &str| benilla_ui::strings::global(script.lua(), key),
            "CORPSE_TOOLTIP",
            &[Arg::S(&name)],
        )
    });
    (true, line)
}

/// `UNIT_FLAG_SKINNABLE`, whose change rebuilds the plate (`0x73c545`).
pub(crate) const UNIT_FLAG_SKINNABLE: u32 = 0x0400_0000;

/// The unit object `guid`, looked up by the unit mask.
fn held_unit(world: &World, guid: u64) -> Option<&ObjectStore> {
    let entity = *world
        .get_resource::<benilla_session::net::GuidIndex>()?
        .0
        .get(&guid)?;
    world.get::<ObjectStore>(entity).filter(|s| s.0.is_unit())
}

/// The "Locked" line's colour (`0x6267fa`-`0x626840`): red while locked; opened by a known spell
/// and no key, the skill colour ramp's rung for the match; else (a key, no requirement, no
/// `Lock.dbc` row) the ramp's green. The line never takes the colourblind prefix.
fn locked_line_tint(
    outcome: Option<crate::target::lock::LockOutcome>,
    matched: Option<crate::target::lock::LockMatch>,
) -> TooltipTint {
    use crate::target::lock::LockOutcome;
    match (outcome, matched) {
        (Some(LockOutcome::Unmet), _) => TooltipTint::Red,
        (Some(LockOutcome::OpenByKey(_)), _) | (_, None) => TooltipTint::Skill(1),
        (_, Some(m)) => TooltipTint::Skill(benilla_ui::script::skill_rung(m.required, m.value)),
    }
}

/// The slot-0 SKILL line (`0x626910`): with a known opener, `LOCKED_WITH_SPELL_KNOWN` in its rung's
/// colour behind the colourblind prefix; with none, `LOCKED_WITH_SPELL` in pure red, but not on a
/// flag-locked object (`0x626979`).
fn skill_lock_line(
    matched: Option<crate::target::lock::LockMatch>,
    flag_locked: bool,
    colorblind: bool,
) -> Option<(&'static str, TooltipTint, &'static str)> {
    match matched {
        Some(m) => {
            let rung = benilla_ui::script::skill_rung(m.required, m.value);
            let suffix = if colorblind {
                benilla_ui::script::skill_rung_suffix(rung)
            } else {
                ""
            };
            Some(("LOCKED_WITH_SPELL_KNOWN", TooltipTint::Skill(rung), suffix))
        }
        None if !flag_locked => Some(("LOCKED_WITH_SPELL", TooltipTint::PureRed, "")),
        None => None,
    }
}

/// The plate's Lua calls a pass makes, run with the `World` lent once the pass returns.
type PlateCalls = Vec<Box<dyn FnOnce(&mut benilla_ui::script::UiScript) + Send + Sync>>;

/// The world frame's object track on every update (`0x4fa040` -> `0x4f8190` -> `0x4f5980`): a new
/// hovered unit is published (`0x51f82d`), its plate set (`0x51f8bb`) and `UPDATE_MOUSEOVER_UNIT`
/// fired (`0x51f8c6`) in one step, so `"mouseover"` names the new unit from here on. Exclusive:
/// the plate's Lua runs with the `World` lent and no borrow held.
fn drive_mouseover_tooltip(world: &mut World) {
    let Some(script) = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .map(benilla_ui::script::UiScript::share)
    else {
        return;
    };
    let Ok(calls) = world.run_system_cached_with(plan_mouseover_tooltip, script) else {
        return;
    };
    if calls.is_empty() {
        return;
    }
    crate::ui_host::script::safe_world::lend(world, |script| {
        for call in calls {
            call(script);
        }
    });
}

/// What [`drive_mouseover_tooltip`] calls this update, read off its VM with no Lua run.
fn plan_mouseover_tooltip(
    In(script): In<benilla_ui::script::UiScript>,
    hovered: Res<Hovered>,
    hovered_go: Res<HoveredObject>,
    stores: Query<&ObjectStore>,
    // The stored GAMEOBJECT_STATE the lock lines' Action gate reads.
    anims: Query<&crate::game_world::go_anim::GoAnim>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    names: Res<NameCache>,
    commands: Res<NetCommands>,
    // The lock chain's data, shared with the click router (`target::lock`) so hover and click
    // agree on whether a lock can be opened.
    go_inputs: crate::target::lock::GoLockInputs,
    // The known-spell set the resolver's SKILL arm scans.
    player_actions: Res<crate::frames::action::PlayerActions>,
    mut memo: HoverMemo,
    // The meeting stone's area line.
    areas: Option<Res<crate::game_world::area::AreaTableRes>>,
) -> PlateCalls {
    let mut calls: PlateCalls = Vec::new();
    let script = &script;
    let (last, trace) = (&mut memo.last.0, &mut *memo.trace);
    let last = last.get(script);
    let self_store = self_q.iter().next();
    // The hovered unit, the one kind of tracked object `"mouseover"` resolves (`0x60aefa`).
    let unit = hovered
        .mouseover(&hovered_go)
        .filter(|(entity, _)| stores.contains(*entity))
        .map(|(_, guid)| guid);
    // Another frame holds the mouse focus and names no unit: the layer update runs no track
    // (`0x4fa270`), so a unit a frame named stands until the next track. Leaving the world ran the
    // track with nothing first (`0x4f5c4d`), so a world pick does not stand.
    let focus_hit = memo.focus.as_deref().is_some_and(|f| f.0.is_some());
    let over_ui = memo.over_ui.as_deref().is_some_and(|o| o.0);
    if *memo.from_focus && over_ui && !focus_hit && unit.is_none() {
        return calls;
    }
    *memo.from_focus = focus_hit && unit.is_some();
    // The hovered GameObject, when nothing else was picked or it is nearer. Not gated on
    // highlightability: the publisher sends every object to the builder by kind, so a signpost or
    // an in-use object shows its plate with no interact cursor.
    let go = hovered_go.target.zip(hovered_go.guid).filter(|_| {
        (unit.is_none() && hovered.corpse.is_none()) || go_is_nearest(&hovered, &hovered_go)
    });
    // The hovered corpse; a bone pile with nothing to take is no mouseover: no plate, no brighten.
    let corpse = hovered
        .corpse
        .zip(hovered.corpse_guid)
        .filter(|_| go.is_none())
        .filter(|(entity, _)| {
            stores
                .get(*entity)
                .map_or(true, crate::target::corpse_mouseover_eligible)
        });
    // Published at this step whatever its type, the plate and its event behind it (`0x51f7eb`,
    // `0x51f82d`, ahead of the type switch at `0x51f882`).
    let tracked = unit
        .or(corpse.map(|(_, guid)| guid))
        .or(go.map(|(_, guid)| guid));
    if memo.published.0 != tracked {
        memo.published.0 = tracked;
    }

    if let Some(guid) = unit {
        // A new unit only (`0x4f599d`-`0x4f59ad`): its plate set (`0x51f8bb`), then
        // `UPDATE_MOUSEOVER_UNIT` (`0x51f8c6`). A held plate is rebuilt by its unit's callbacks
        // (`0x512ab0`), never by the track.
        if *last != LastHover::Unit(guid) {
            if focus_hit {
                // Another frame holds the mouse focus (`0x51f891`-`0x51f897`): the old plate
                // fades (`0x51f807`), none is built, and the event still fires (`0x51f8c6`). The
                // highlight kit played behind it (`0x51f8e2`, `0x51f909`, `0x51f9b4`) names no file.
                track_moves(last, LastHover::Unit(guid), &mut calls);
                calls.push(Box::new(|s| {
                    s.fire_event("UPDATE_MOUSEOVER_UNIT", vec![]);
                }));
                return calls;
            }
            calls.push(Box::new(|s| {
                s.world_tooltip_unit("mouseover");
            }));
            *last = LastHover::Unit(guid);
        }
        return calls;
    }
    // No unit won the pick: the publisher's teardown writes a null, corpse or GameObject guid,
    // none of which resolves as a unit, so `"mouseover"` names nobody from this frame. A fading
    // plate keeps its lines and its bar, which follows the unit's guid, not the token; the null
    // publish fires no event (the sole `UPDATE_MOUSEOVER_UNIT` is the unit arm's).
    // The corpse plate, "Corpse of <owner>": a name and nothing else, corner-seated. The publisher
    // fires no event for a corpse, so `UnitName("mouseover")` on one stays nil.
    if let Some((entity, guid)) = corpse {
        let store = stores.get(entity).ok();
        if *last == LastHover::Corpse(guid) {
            return calls; // already up; a corner plate never re-seats
        }
        // The old plate fades on the change (`0x51f807`), then the corpse plate (`0x622410`):
        // `CORPSE_FIELD_OWNER`'s name from the cache, asked with the callback (`0x61dd20`) on a
        // miss, which builds the plate when the record lands.
        track_moves(last, LastHover::Corpse(guid), &mut calls);
        let owner = store.and_then(|s| s.0.corpse_owner());
        let name = owner.and_then(|owner| names.resolve(owner, &commands).map(str::to_string));
        if let (Some(owner), None, Some(waits)) = (owner, &name, memo.name_waits.as_deref_mut()) {
            ask_corpse_name(waits, owner);
        }
        let line = name.and_then(|name| {
            keyed(
                &|key: &str| benilla_ui::strings::global(script.lua(), key),
                "CORPSE_TOOLTIP",
                &[Arg::S(&name)],
            )
        });
        let held = store.is_some().then_some(guid);
        calls.push(Box::new(move |s| {
            s.world_tooltip_corpse(held, line.as_deref(), true);
        }));
        return calls;
    }
    if let Some((entity, guid)) = go {
        // The plate follows the cursor iff 12340's GameObject floating-tooltip test (`0x70f630`)
        // finds the type's property `0x13` slot set; hoverability is a different slot.
        let cursor_seated = go_inputs
            .templates
            .get(guid)
            .is_some_and(|t| t.floating_tooltip);
        // A record its quest lines missed landed: the plate held is built again in place.
        let rebuild = *last == LastHover::Go(guid) && script.object_tooltip_stale(guid);
        if *last == LastHover::Go(guid) && !rebuild {
            if crate::target::hover_probe_armed() {
                let line = format!(
                    "held Go({guid:#x}) — plate up {}",
                    script.world_tooltip_up()
                );
                if *trace != line {
                    info!("hover probe/tooltip: {line}");
                    *trace = line;
                }
            }
            // A cursor-anchored plate follows the pointer in the tooltip's own layer update.
            return calls;
        }
        if crate::target::hover_probe_armed() {
            info!(
                "hover probe/tooltip: guid {guid:#x} cursor_seated {cursor_seated} template {:?}",
                go_inputs.templates.get(guid).map(|t| t.name.clone()),
            );
        }
        // With its template in flight the plate still builds (`0x626720`): an empty name
        // (`0x70cdf0`) and no template lines; the object asked the template at its create.
        let template = go_inputs.templates.get(guid).cloned();
        // "Locked" iff `GO_FLAG_LOCKED`, then `Lock.dbc` slot 0's line past its gate (`0x62689d`).
        let go_store = stores.get(entity).ok();
        let flags = go_store.map_or(0, |s| s.0.gameobject_flags());
        let flag_locked = flags & GO_FLAG_LOCKED != 0;
        let state = go_store.map_or(benilla_formats::GO_STATE_ACTIVE, |s| {
            crate::game_world::go_anim::go_state(anims.get(entity).ok(), s)
        });
        let slots = go_inputs
            .locks
            .as_ref()
            .zip(template.as_ref().map(|t| t.lock_id).filter(|&id| id != 0))
            .and_then(|(l, id)| l.0.slots(id));
        let mut lines: Vec<(String, TooltipTint)> = Vec::new();
        // The type's own lines come first (`0x70ba40`): a meeting stone names its area.
        if let Some(name) = template
            .as_ref()
            .and_then(|t| t.meeting_stone)
            .and_then(|s| areas.as_deref()?.0.name(s.area))
        {
            lines.push((name.to_string(), TooltipTint::Title));
        }
        // The lock lines' keys all read "Requires %s" in enUS; only the binary tells them apart.
        let go_get = |key: &str| benilla_ui::strings::global(script.lua(), key);
        // Both lock lines ask the lock test (`0x70f160`), the resolver the click uses.
        let facts = crate::target::lock::go_facts(go_store.map(|s| (s, state)));
        let mut matched = None;
        let outcome = slots.map(|slots| {
            crate::target::lock::resolve_lock_detail(
                slots,
                &player_actions.spells,
                go_inputs.spells.as_deref(),
                go_inputs.skill_lines.as_ref().map(|s| &*s.catalog),
                self_store,
                &go_inputs.objects,
                facts,
                &mut matched,
            )
        });
        if flag_locked {
            if let Some(text) = keyed(&go_get, "LOCKED", &[]) {
                lines.push((text, locked_line_tint(outcome, matched)));
            }
        }
        if let Some(slot0) = slots
            .map(|s| s[0])
            .filter(|s| s.available(state, flag_locked))
        {
            match slot0.key_type {
                benilla_formats::LOCK_KEY_ITEM => {
                    if let Some(t) = go_inputs.items.template(slot0.index, 0, &commands) {
                        // `LOCKED_WITH_ITEM`.
                        if let Some(text) = keyed(&go_get, "LOCKED_WITH_ITEM", &[Arg::S(&t.name)]) {
                            lines.push((text, TooltipTint::White));
                        }
                    }
                }
                benilla_formats::LOCK_KEY_SKILL => {
                    let colorblind = script
                        .cvar("colorblindMode")
                        .is_some_and(|v| v.trim().parse::<i64>().unwrap_or(0) != 0);
                    if let Some((key, tint, suffix)) =
                        skill_lock_line(matched, flag_locked, colorblind)
                    {
                        // Named by `LockType.dbc` ("Mining"), `UNKNOWN` without a row (`0x6269c6`).
                        let word = go_inputs
                            .lock_types
                            .as_deref()
                            .and_then(|c| c.0.name(slot0.index))
                            .unwrap_or("UNKNOWN");
                        debug!(
                            "ui_tooltip: lock skill line {key} {tint:?} for {word} — match {:?}",
                            matched
                        );
                        if let Some(text) = keyed(&go_get, key, &[Arg::S(word)]) {
                            lines.push((format!("{suffix}{text}"), tint));
                        }
                    }
                }
                _ => {}
            }
        }
        let name = template.map(|t| t.name).unwrap_or_default();
        // A destructible building's plate carries its health, `GAMEOBJECT_BYTES_1` byte 3 over
        // 255, on the bar (`0x626720`).
        let health = go_store
            .filter(|s| {
                s.0.gameobject_type_id()
                    == crate::units::entities::destructible::GO_TYPE_DESTRUCTIBLE_BUILDING
            })
            .map(|s| s.0.gameobject_anim_progress());
        calls.push(Box::new(move |s| {
            let built = if rebuild {
                s.rebuild_object_tooltip(&name, &lines)
            } else {
                s.world_tooltip_gameobject(&name, &lines, cursor_seated)
            };
            if built {
                s.world_tooltip_object_quests(guid);
                if let Some(byte) = health {
                    s.world_tooltip_object_health(guid, health_fraction(byte));
                }
            }
        }));
        *last = LastHover::Go(guid);
        return calls;
    }
    if *last != LastHover::None {
        // Hover lost: arm the fade.
        track_moves(last, LastHover::None, &mut calls);
    }
    calls
}

/// A building's health byte as the bar's `0..1` fill (`0x61bf80`: `byte * (1 / 255)`).
fn health_fraction(byte: u8) -> f32 {
    f32::from(byte) * (1.0 / 255.0)
}

#[cfg(test)]
mod talent_link_tests;
#[cfg(test)]
mod tests;
