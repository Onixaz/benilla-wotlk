//! A session's VM with a set of addons from the 3.3.5a addon corpus loaded through the client's own
//! startup walk ([`super::addons::load_folder`]), for the tests that drive real addons as a player
//! does: the whole interface, the set walked in directory order with each `ADDON_LOADED`, then
//! `VARIABLES_LOADED`, `PLAYER_LOGIN` and `PLAYER_ENTERING_WORLD` around the self descriptor.

use std::path::Path;

use benilla_ui::script::UiScript;
use benilla_ui::toc::Toc;

/// One addon's manifest, read off the corpus.
pub(super) fn read_toc(root: &Path, name: &str) -> Toc {
    let path = root.join(name).join(format!("{name}.toc"));
    Toc::parse(&benilla_ui::source::decode(
        &std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    ))
}

/// A 3.3.5a item link as the client writes one (`ui_loot/push.rs`): the id, then enchant, four
/// gems, suffix, unique id and link level. Bagnon_Forever's short-link parse wants all eight
/// numbers after the id (`Bagnon_Forever/db.lua:42`).
pub(super) fn item_link(color: &str, item_id: u32, name: &str) -> String {
    format!("|c{color}|Hitem:{item_id}:0:0:0:0:0:0:0:0|h[{name}]|h|r")
}

/// A roster with a pending pick, for [`super::seat_from_roster`] itself to seat.
pub(super) fn roster() -> crate::char_select::Roster {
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
        equipment: [benilla_protocol::CharEnumItem::default(); 19],
        bags: [benilla_protocol::CharEnumItem::default(); 4],
        pet_display_id: 0,
        pet_level: 0,
        pet_family: 0,
    };
    crate::char_select::Roster::with_pending_pick(vec![row], 7)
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

    let registry = installed
        .iter()
        .map(|n| super::addons::info_from_toc(n, &read_toc(root, n)))
        .collect();
    s.register_addons(registry, Some(root.to_path_buf()), None, None);
    s.set_realm_name("Harness");
    // `GetSpellInfo(id)` answers off the spell DBC from the UI load on, as the live client seeds it.
    if let Some(spells) = crate::addon_harness::installed_spells() {
        s.set_spell_info_source(crate::ui_spell_info::installed_spell_source(spells));
    }
    // The world map catalog, held from load (`ui_world_map::seed_world_map_catalog`).
    if let Some(catalog) = crate::addon_harness::installed_world_map_catalog() {
        s.set_world_map_catalog(catalog);
    }
    // The auction browse tree, read at addon file scope with no auction session
    // (`ui_auction::seed_auction_categories_for_vm`): Bagnon's quest-item search names class 12
    // (`Bagnon/components/item.lua:562`).
    s.set_auction_item_classes(crate::addon_harness::auction_item_classes());
    s.set_video_caps(crate::video::video_caps());
    let player = super::seat_from_roster(&roster()).expect("a pending pick seats a player");
    // The roster row goes in ahead of the UI load, as the app seats it: a `"player"` push with a
    // name also seeds the player record, so `UnitName("player")` answers at addon file scope.
    s.set_unit("player", Some(player.clone()));
    // The display's mode list, which the stock `UpdateMenuBarTop` reads at load.
    let mode = benilla_ui::script::ScreenResolution {
        width: 1024,
        height: 768,
    };
    s.set_screen_resolutions(vec![mode], Some(mode));
    let failures = super::load_default_ui(&s);
    assert!(
        failures.is_empty(),
        "our own FrameXML failed to load: {failures:#?}"
    );
    prepare(&mut s);

    let load_errors = super::addons::load_folder(&mut s, root, installed);
    for event in ["VARIABLES_LOADED", "PLAYER_LOGIN"] {
        s.fire_event(event, Vec::new());
    }
    // The self descriptor lands in both arms: the unit exists, with its level and health.
    s.set_unit("player", Some(descriptor_snapshot(&player)));
    s.fire_event("PLAYER_ENTERING_WORLD", Vec::new());
    for _ in 0..10 {
        s.tick(0.1);
    }
    (s, load_errors)
}

/// A named frame's centre, in the y-up UI space the mouse calls take.
pub(super) fn centre_of(s: &mut UiScript, name: &str) -> (f32, f32) {
    s.resolve();
    let r: Vec<f32> = s
        .eval(&format!(
            "local f = getglobal(\"{name}\") \
             return {{ f:GetLeft(), f:GetBottom(), f:GetWidth(), f:GetHeight() }}"
        ))
        .unwrap_or_else(|e| panic!("{name}: no resolved rect: {e}"));
    assert_eq!(r.len(), 4, "{name}: unresolved rect {r:?}");
    (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
}

/// Press and release `button` over `name` through the engine's whole mouse path, as a player does.
pub(super) fn click(s: &mut UiScript, name: &str, button: &str) {
    let (x, y) = centre_of(s, name);
    s.mouse_move(x, y);
    s.mouse_button(x, y, button, true);
    s.mouse_button(x, y, button, false);
}
