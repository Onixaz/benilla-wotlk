//! The tracker of #1245: every feed still pushing the UI model or firing its events by frame.
//! 12340's verbs read live state and its events fire from the packet handlers, so each feed
//! migrated deletes itself and its line in [`FEEDS`]; the list only shrinks.

/// The feeds left: each system in [`super::UiFeed`] (or a set inside it), whatever it holds, by
/// its system name, with the issue that deletes it. Sorted. `scripts/census-owners.sh` fails while
/// an owner is closed.
const FEEDS: &[(&str, u32)] = &[
    ("benilla_app::ui_action::track_learned_abilities", 1245),
    (
        "benilla_app::ui_party::difficulty::feed_instance_difficulty",
        2327,
    ),
];

/// Systems in [`super::UiFeed`] that stay, each with why: state 12340 does not read live, or no
/// state at all. A piece of #1245 moves a feed here only with its reason.
const KEPT: &[(&str, &str)] = &[(
    "benilla_app::vehicle::refresh_vehicle_rig",
    "no UI state: the mover's facing range and fixed facing after the packets, for the movement idle and the gait",
)];

/// Every system in [`super::UiFeed`], off the built `Update` schedule: one that holds no VM hands
/// the UI its state through a resource, by frame all the same.
fn scheduled_feeds() -> Vec<String> {
    use bevy::ecs::schedule::graph::Direction;
    use bevy::ecs::schedule::NodeId;
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let mut feeds = Vec::new();
    app.world_mut()
        .schedule_scope(bevy::app::Update, |world, schedule| {
            schedule.graph_mut().systems.initialize(world);
            let feed_set = format!("{:?}", super::UiFeed);
            let graph = schedule.graph();
            for (key, system, _) in graph.systems.iter() {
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
