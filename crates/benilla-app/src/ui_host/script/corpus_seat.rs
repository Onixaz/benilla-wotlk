//! A session's VM with a set of addons from the 3.3.5a addon corpus loaded through the client's own
//! startup walk ([`super::addons::load_folder`]), for the tests that drive real addons as a player
//! does: the whole interface, the set walked in directory order with each `ADDON_LOADED`, then
//! `VARIABLES_LOADED`, `PLAYER_LOGIN` and `PLAYER_ENTERING_WORLD` around the self descriptor.

use std::path::Path;

use benilla_ui::script::UiScript;

/// A 3.3.5a item link as the client writes one (`frames/loot/push.rs`): the id, then enchant, four
/// gems, suffix, unique id and link level. Bagnon_Forever's short-link parse wants all eight
/// numbers after the id (`Bagnon_Forever/db.lua:42`).
pub(super) fn item_link(color: &str, item_id: u32, name: &str) -> String {
    format!("|c{color}|Hitem:{item_id}:0:0:0:0:0:0:0:0|h[{name}]|h|r")
}

/// A roster with a pending pick, for [`crate::frames::lifecycle::seat_from_roster`] itself to seat.
pub(super) fn roster() -> benilla_session::char_select::Roster {
    let row = benilla_protocol::Character {
        guid: 7,
        name: "Harness".into(),
        race: 1,  // Human → Alliance
        class: 1, // Warrior
        gender: 0,
        level: 60,
        skin: 0,
        face: 0,
        hair_style: 0,
        hair_color: 0,
        facial_hair: 0,
        zone: 0,
        map: 0,
        position: benilla_protocol::wire::Vector3d {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        flags: 0,
        customize_flags: 0,
        first_login: 0,
        equipment: [benilla_protocol::CharEnumItem::default(); 19],
        bags: [benilla_protocol::CharEnumItem::default(); 4],
        pet_display_id: 0,
        pet_level: 0,
        pet_family: 0,
    };
    benilla_session::char_select::Roster::with_pending_pick(vec![row], 7)
}

/// The `"player"` snapshot the self descriptor builds: the
/// roster seat plus what only the descriptor says (the unit exists, its level, health, a live
/// object). The seat leaves those nil and 0, as the reference answers before the object exists.
pub(super) fn descriptor_snapshot(
    seat: &benilla_ui::script::UnitState,
) -> benilla_ui::script::UnitState {
    benilla_ui::script::UnitState {
        exists: true,
        has_object: true,
        is_connected: true,
        guid: 7,
        level: 60,
        health: 4_000,
        max_health: 4_000,
        power_type: 1, // a Warrior's rage
        max_power: 1_000,
        ..seat.clone()
    }
}

/// A session's VM over the corpus at `root`: the whole interface, `installed` registered and walked
/// as the client walks it, the session start driven. `prepare` runs after the interface loads and
/// before the addons do, for the state a character already has at the UI load (its bags, its
/// money). Returns the VM and the walk's load errors.
pub(super) fn seat(
    root: &Path,
    installed: &[&str],
    prepare: impl FnOnce(&mut UiScript),
) -> (UiScript, Vec<String>) {
    let mut s = UiScript::new().expect("VM");
    s.set_screen_size(1024.0, 768.0);
    // `GetTime()` reads the OS clock live, as the app's VM does (`lifecycle`).
    s.set_live_clock(true);

    s.set_realm_name("Harness");
    // `GetSpellInfo(id)` answers off the spell DBC from the UI load on, as the live client seeds it.
    if let Some(spells) = crate::dev::addon_harness::installed_spells() {
        s.set_spell_info_source(crate::frames::spell_info::installed_spell_source(spells));
    }
    // The world map catalog, held from load (`frames::world_map::seed_world_map_catalog`).
    if let Some(catalog) = crate::dev::addon_harness::installed_world_map_catalog() {
        s.set_world_map_catalog(catalog);
    }
    // The auction browse tree, read at addon file scope with no auction session
    // (`frames::auction::seed_auction_categories_for_vm`): Bagnon's quest-item search names class
    // 12 (`Bagnon/components/item.lua:562`).
    s.set_auction_item_classes(crate::dev::addon_harness::auction_item_classes());
    s.set_video_caps(crate::runtime::video::video_caps());
    let player = crate::frames::lifecycle::seat_from_roster(&roster())
        .expect("a pending pick seats a player");
    // The roster row goes in ahead of the UI load, as the app seats it: a `"player"` push with a
    // name also seeds the player record, so `UnitName("player")` answers at addon file scope.
    s.set_unit("player", Some(player.clone()));
    // The display's mode list, which the stock `UpdateMenuBarTop` reads at load.
    let mode = benilla_ui::script::ScreenResolution {
        width: 1024,
        height: 768,
    };
    s.set_screen_resolutions(vec![mode], Some(mode));
    // The `PLAYER_LOGIN` one-shot, armed before the interface and addons load, as the app arms it
    // (`lifecycle`): `IsLoggedIn()` answers nil at file scope until the world entry fires it.
    s.arm_player_login();
    let failures = super::load_default_ui(&s);
    assert!(
        failures.is_empty(),
        "our own FrameXML failed to load: {failures:#?}"
    );
    prepare(&mut s);

    let load_errors = super::addons::load_folder(&mut s, root, installed);
    s.fire_event("VARIABLES_LOADED", Vec::new());
    // The self descriptor lands between the two, as in the app's login burst: `PLAYER_LOGIN` sees
    // the unit, its GUID, level and health (LibHealComm reads `UnitGUID("player")` there,
    // `LibHealComm-4.0.lua:2765`).
    let me = descriptor_snapshot(&player);
    // The resolver's `"player"` names our guid from the object's arrival.
    crate::dev::set_fixture_units(
        &mut s,
        benilla_ui::script::UnitGuids {
            player: me.guid,
            ..Default::default()
        },
    );
    s.set_unit("player", Some(me));
    assert!(s.take_player_login_armed(), "the one-shot is armed");
    s.fire_event("PLAYER_LOGIN", Vec::new());
    s.fire_event("PLAYER_ENTERING_WORLD", Vec::new());
    for _ in 0..10 {
        s.tick(0.1);
    }
    (s, load_errors)
}

/// A named frame's centre, in the y-up UI space the mouse calls take, whatever the frame's scale.
pub(super) fn centre_of(s: &mut UiScript, name: &str) -> (f32, f32) {
    s.resolve();
    let r: Vec<f32> = s
        .eval(&format!(
            "local f = getglobal(\"{name}\") \
             return {{ f:GetLeft(), f:GetBottom(), f:GetWidth(), f:GetHeight(), \
                       f:GetEffectiveScale() }}"
        ))
        .unwrap_or_else(|e| panic!("{name}: no resolved rect: {e}"));
    assert_eq!(r.len(), 5, "{name}: unresolved rect {r:?}");
    // The rect is in the frame's own scaled units; UI space is 1:1 (`GetCursorPosition`).
    let k = r[4];
    ((r[0] + r[2] / 2.0) * k, (r[1] + r[3] / 2.0) * k)
}

/// Press and release `button` over `name` through the engine's whole mouse path, as a player does.
pub(super) fn click(s: &mut UiScript, name: &str, button: &str) {
    let (x, y) = centre_of(s, name);
    s.mouse_move(x, y);
    s.mouse_button(x, y, button, true);
    s.mouse_button(x, y, button, false);
}
