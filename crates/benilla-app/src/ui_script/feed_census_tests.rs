//! The tracker of #1245: every feed still pushing the UI model or firing its events by frame.
//! 12340's verbs read live state and its events fire from the packet handlers, so each feed
//! migrated deletes itself and its line in [`FEEDS`]; the list only shrinks.

use super::UiScript;

/// The feeds left: each non-exclusive system in [`super::UiFeed`] (or a set inside it) that holds
/// the VM, by its system name, with the issue that deletes it. Sorted. `scripts/census-owners.sh`
/// fails while an owner is closed.
const FEEDS: &[(&str, u32)] = &[
    ("benilla_app::ui_action::feed::feed_actions", 1369),
    // The `"pet"` token's per-field fan-out.
    ("benilla_app::ui_pet::unit::feed_pet_unit", 1289),
    // The pet page's stat fan-out under `"pet"`.
    ("benilla_app::ui_pet_doll::feed_pet_doll", 1289),
    // Also runs `ui_party::feed::feed_party_units`, the group tokens' snapshot.
    ("benilla_app::ui_unit::feed_units", 1289),
];

/// Systems in [`super::UiFeed`] that hold the VM and stay, each with why: state 12340 does not
/// read live, or no state at all. A piece of #1245 moves a feed here only with its reason.
const KEPT: &[(&str, &str)] = &[
    (
        "benilla_app::death::update_corpse_distance",
        "12340 tests the corpse distance on every world-frame update (0x4fa040 -> 0x51f5c0) and fires the corpse range events from that test (0x512c40), not from a packet",
    ),
    (
        "benilla_app::screenshot::report_captures",
        "12340 fires SCREENSHOT_SUCCEEDED and SCREENSHOT_FAILED from the capture's callback, which the paint runs once the frame is captured (0x4a8ab0 -> 0x512e20), not from a packet or a verb; benilla's capture and write finish off the frame, and this exclusive system raises each outcome with the World lent at the first frame that holds it; so 12340 fires inside the capturing frame's paint, after that frame's Lua (0x4a8aaa -> 0x4a8ab0), where benilla fires at the UiFeed of a later frame, once the worker's write is done",
    ),
    (
        "benilla_app::ui_char::sync_char_booth",
        "rendering, no event: 12340's model frame reads its facing on every frame render (0x960240), the facing its rotate buttons write (0x9606e0); the sheet's verbs read the player at the call and its events fire from the player's watches",
    ),
    (
        "benilla_app::ui_dressup::sync_dressup_booth",
        "rendering, no event: the DressUpModel verbs edit their pane's model inside their call through the live view, as 12340's do (0x597e90, 0x597ed0, 0x598830), a record miss asking in the call and landing by the pane's record callback (0x5980fa -> 0x5980b0); this system only mirrors the shown pane's model and facing into the booth, as the model frame draws them on every frame render (0x960240), reading the caches with no ask and writing no game state",
    ),
    (
        "benilla_app::ui_pet_doll::sync_pet_booth",
        "rendering, no event: 12340's model frame reads its facing and model on every frame render (0x960240), the facing its rotate buttons write (0x9606e0)",
    ),
    (
        "benilla_app::ui_tabard::sync_tabard_booth",
        "rendering, no event: 12340's model frame reads its facing and model on every frame render (0x960240), the facing its rotate buttons write (0x9606e0)",
    ),
    (
        "benilla_app::ui_tooltip::drive_mouseover_tooltip",
        "12340's world frame tracks the object under the cursor on every update (0x4fa040 -> 0x4f8190 -> 0x4f5980), returning early on an unchanged guid (0x4f599d-0x4f59ad): only a new hovered unit's plate is set (0x51f8bb) ahead of UPDATE_MOUSEOVER_UNIT (0x51f8c6), from the pick, not a packet, and a held plate is rebuilt by its unit's callbacks (0x512ab0), not here; this exclusive system keys on the guid alone, runs the plate's Lua with the World lent, and it publishes the guid \"mouseover\" resolves (0x51f82d) in the step that sets the plate and fires the event, so no earlier event reads the new unit; it is the pick alone: a plate's health bars move in the values handler's watchers (0x61bf10, 0x61bf80), a corpse plate waiting on its owner's name is built by the record's callback (0x61dd20), and a GameObject plate is set at the pick whatever its template (0x626720)",
    ),
];

/// Every system in [`super::UiFeed`] that holds the VM or is exclusive, off the built `Update`
/// schedule.
fn scheduled_feeds() -> Vec<String> {
    use bevy::ecs::schedule::graph::Direction;
    use bevy::ecs::schedule::NodeId;
    use std::any::TypeId;
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let mut feeds = Vec::new();
    app.world_mut()
        .schedule_scope(bevy::app::Update, |world, schedule| {
            schedule.graph_mut().systems.initialize(world);
            let vm = world
                .components()
                .get_resource_id(TypeId::of::<UiScript>())
                .expect("the VM is registered");
            let feed_set = format!("{:?}", super::UiFeed);
            let graph = schedule.graph();
            for (key, system, _) in graph.systems.iter() {
                // An exclusive system in the set reaches the VM through the `World` it lends.
                let Some(with_access) = graph.systems.get(key) else {
                    continue;
                };
                let access = with_access.access.combined_access();
                if !system.is_exclusive()
                    && !(access.has_resource_read(vm) || access.has_resource_write(vm))
                {
                    continue;
                }
                // Its sets, walked up the hierarchy to the outermost.
                let mut in_feed = false;
                let mut stack = vec![NodeId::System(key)];
                while let Some(node) = stack.pop() {
                    for parent in graph
                        .hierarchy()
                        .graph()
                        .neighbors_directed(node, Direction::Incoming)
                    {
                        if let NodeId::Set(set) = parent {
                            if graph
                                .system_sets
                                .get(set)
                                .is_some_and(|s| format!("{s:?}") == feed_set)
                            {
                                in_feed = true;
                            }
                            stack.push(parent);
                        }
                    }
                }
                if in_feed {
                    feeds.push(system.name().to_string());
                }
            }
        });
    feeds.sort();
    feeds.dedup();
    feeds
}

/// The scheduled feeds are exactly [`FEEDS`]: a new feed fails, and so does a migrated one left on
/// the list, so each piece of #1245 strikes the feeds it removed.
#[test]
fn the_remaining_feeds_are_the_listed_ones() {
    let found = scheduled_feeds();
    let added: Vec<_> = found
        .iter()
        .filter(|f| !FEEDS.iter().any(|(k, _)| k == f) && !KEPT.iter().any(|(k, _)| k == f))
        .collect();
    let gone: Vec<_> = FEEDS
        .iter()
        .map(|(k, _)| k)
        .chain(KEPT.iter().map(|(k, _)| k))
        .filter(|f| !found.iter().any(|g| g == *f))
        .collect();
    println!("feeds left: {}", found.len());
    assert!(
        added.is_empty() && gone.is_empty(),
        "#1245 moves the UI to live reads and handler-fired events, so no new feed may appear and \
         a removed one leaves FEEDS.\nnew (read live or fire from the handler instead):\n{}\n\
         removed (strike from FEEDS):\n{}",
        added
            .iter()
            .map(|f| format!("    (\"{f}\", <owner issue>),"))
            .collect::<Vec<_>>()
            .join("\n"),
        gone.iter()
            .map(|f| format!("    \"{f}\","))
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

#[test]
fn the_feed_list_is_sorted_and_unique() {
    let feeds: Vec<_> = FEEDS.iter().map(|(k, _)| *k).collect();
    let mut sorted = feeds.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted, feeds);
    let kept: Vec<_> = KEPT.iter().map(|(k, _)| *k).collect();
    let mut sorted = kept.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted, kept);
    assert!(
        kept.iter().all(|k| !feeds.contains(k)),
        "a system is either left to migrate or kept, not both"
    );
}
