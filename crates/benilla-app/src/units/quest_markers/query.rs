//! When to ask the server for a questgiver's `!` or `?`; [`super`] renders them. The server never
//! pushes a status, it only answers the query (vmangos `QuestHandler.cpp:36-77`), so every refresh
//! is the client's to trigger.
//!
//! - One object: [`refresh`] (`0x729f40`, `0x7111a0`), from its create, its `UNIT_NPC_FLAGS` moving
//!   ([`query_statuses`]) and its reaction update (`0x71f983`).
//! - Every giver at once: [`ask_all`] (`0x6d50c0`), from each field watch and packet that moves what
//!   the givers offer, and [`sweep`] (`0x6dc5a0`), which walks the visible objects first, from our
//!   revive, our ghost bit and our own reaction update. Each sends in its handler, once a run.
//!
//! The gold `!` and the flight master's green `!` share one slot, `unit+0xb2c`, so one refresh owns
//! both asks, and `windows::taxi` keeps only the answer.

use std::collections::HashMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_formats::Reaction;
use benilla_protocol::EntityKind;

use crate::target::ring::Factions;
use crate::windows::quest::QuestStatuses;
use benilla_session::net::{
    ClientCommand, GuidIndex, NetCommands, NetEntity, ObjectStore, SelfPlayer,
};

/// `UNIT_NPC_FLAGS` questgiver service bit (`0x7192c0`).
const NPC_FLAG_QUESTGIVER: u32 = 0x2;
/// `UNIT_NPC_FLAGS` flightmaster service bit, the gate on the only `0x1aa` sender (`0x6d5130`).
const NPC_FLAG_FLIGHTMASTER: u32 = crate::target::cursor_mode::npc_flags::FLIGHTMASTER;
/// `GAMEOBJECT_BYTES_1`'s type byte of a questgiver (`0x70f7b0`).
pub(crate) const GO_TYPE_QUESTGIVER: i32 = 2;

/// One `CMSG_QUESTGIVER_STATUS_MULTIPLE_QUERY` (`0x6d50c0`), whose answer re-marks every giver.
pub(crate) fn ask_all(world: &mut World) {
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::QuestgiverStatusMultipleQuery);
    }
}

/// The walk over the visible objects ([`walk`]), then the one query (`0x6dc5a0`).
pub(crate) fn sweep(world: &mut World) {
    if let Err(e) = world.run_system_cached(walk) {
        debug!("quest markers: the sweep's walk did not run: {e}");
    }
    ask_all(world);
}

/// The interact refresh of one object (`0x729f40`, `0x7111a0`), run at its reaction update.
pub(crate) fn refresh(world: &mut World, guid: u64) {
    if let Err(e) = world.run_system_cached_with(refresh_one, guid) {
        debug!("quest markers: {guid:#x}'s refresh did not run: {e}");
    }
}

type ObjectRow<'a> = (
    Entity,
    &'a benilla_session::net::Guid,
    &'a NetEntity,
    Ref<'a, ObjectStore>,
    Has<crate::windows::taxi::FlightMasterStatus>,
);

/// What the refresh and the walk read of us and the world's reactions, and where their asks go.
#[derive(SystemParam)]
pub(super) struct Asks<'w, 's> {
    me: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    index: Res<'w, GuidIndex>,
    factions: Option<Res<'w, Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    quest: ResMut<'w, QuestStatuses>,
    net: Res<'w, NetCommands>,
    ecs: Commands<'w, 's>,
}

impl Asks<'_, '_> {
    fn ask(&self, npc: u64) {
        debug!("quest_markers: asking {npc:#x}'s status");
        let _ = self
            .net
            .0
            .send(ClientCommand::QuestgiverStatusQuery { npc });
    }

    fn ask_taxi(&self, guid: u64) {
        let _ = self.net.0.send(ClientCommand::TaxiNodeStatusQuery { guid });
    }

    fn drop_taxi(&mut self, entity: Entity, marked: bool) {
        if marked {
            self.ecs
                .entity(entity)
                .remove::<crate::windows::taxi::FlightMasterStatus>();
        }
    }

    /// A unit's refresh (`0x729f40`): below neutral toward us both services drop (`0x729f7c`), else
    /// each is asked under its flag and dropped without it.
    fn unit(&mut self, entity: Entity, guid: u64, store: &ObjectStore, taxi_marked: bool) {
        let Some(me) = self.me.iter().next() else {
            return;
        };
        let empty = benilla_session::net::Reputations::default();
        let reaction = crate::target::ring_reaction(
            self.factions.as_deref(),
            self.reputations.as_deref().unwrap_or(&empty),
            crate::target::party_of(self.group.as_deref()),
            Some(store),
            Some(me),
        );
        let flags = if reaction < Reaction::Neutral as u8 {
            0
        } else {
            store.0.unit_npc_flags()
        };
        if flags & NPC_FLAG_QUESTGIVER != 0 {
            self.ask(guid);
        } else {
            self.quest.clear_status(guid);
        }
        if flags & NPC_FLAG_FLIGHTMASTER != 0 {
            self.ask_taxi(guid);
        } else {
            self.drop_taxi(entity, taxi_marked);
        }
    }

    /// A GameObject's refresh (`0x7111a0`): a questgiver at neutral or better is asked.
    fn gameobject(&mut self, guid: u64, store: &ObjectStore, creator: Option<&ObjectStore>) {
        if store.0.gameobject_type_id() != GO_TYPE_QUESTGIVER {
            return;
        }
        let Some(me) = self.me.iter().next() else {
            return;
        };
        let empty = benilla_session::net::Reputations::default();
        let reaction = crate::target::ring::gameobject_reaction(
            self.factions.as_deref(),
            self.reputations.as_deref().unwrap_or(&empty),
            crate::target::party_of(self.group.as_deref()),
            creator,
            store.0.gameobject_faction(),
            Some(me),
        );
        if reaction >= Reaction::Neutral as u8 {
            self.ask(guid);
        }
    }
}

/// Refreshes each object as it comes into view (`0x744a50`) and each unit as its `UNIT_NPC_FLAGS`
/// move.
pub(super) fn query_statuses(
    objects: Query<ObjectRow, Without<SelfPlayer>>,
    stores: Query<&ObjectStore>,
    mut asks: Asks,
    mut asked: Local<HashMap<u64, u32>>,
) {
    if asks.me.is_empty() {
        // The session ended and every object with it, so each giver of the next one is asked from
        // its own create, the same guids included.
        asked.clear();
        return;
    }
    // A guid out of the world drops its cached status, and comes back as a create. Pruned only when
    // the index moved, as the `ResMut` retain marks `QuestStatuses` changed.
    let index_moved = asks.index.is_changed();
    if index_moved {
        let index = &asks.index;
        asked.retain(|guid, _| index.0.contains_key(guid));
        asks.quest.retain_statuses(|npc| index.0.contains_key(&npc));
    }
    for (entity, guid, net, store, taxi_marked) in &objects {
        if !index_moved && !store.is_changed() {
            continue;
        }
        let key = match net.kind {
            EntityKind::Unit => store.0.unit_npc_flags(),
            EntityKind::GameObject => 0,
            _ => continue,
        };
        if !asks.index.0.contains_key(&guid.0) || asked.insert(guid.0, key) == Some(key) {
            continue;
        }
        if net.kind == EntityKind::Unit {
            asks.unit(entity, guid.0, &store, taxi_marked);
        } else {
            let creator = store
                .0
                .gameobject_created_by()
                .and_then(|g| asks.index.0.get(&g))
                .and_then(|&e| stores.get(e).ok());
            asks.gameobject(guid.0, &store, creator);
        }
    }
}

/// [`refresh`] on a unit, the one kind whose reaction update benilla runs.
fn refresh_one(In(guid): In<u64>, objects: Query<ObjectRow, Without<SelfPlayer>>, mut asks: Asks) {
    let row = asks.index.0.get(&guid).and_then(|&e| objects.get(e).ok());
    if let Some((entity, _, net, store, taxi_marked)) = row {
        if net.kind == EntityKind::Unit {
            asks.unit(entity, guid, &store, taxi_marked);
        }
    }
}

/// The sweep's walk (`0x6d51f0`) over the units: one we may not interact with (`0x729530`) loses
/// both markers, a flight master is asked its taxi status. A GameObject holds neither here.
fn walk(objects: Query<ObjectRow, Without<SelfPlayer>>, mut asks: Asks) {
    let empty = benilla_session::net::Reputations::default();
    for (entity, guid, net, store, taxi_marked) in &objects {
        if net.kind != EntityKind::Unit || !asks.index.0.contains_key(&guid.0) {
            continue;
        }
        let Some(me) = asks.me.iter().next() else {
            return;
        };
        let interacts = crate::target::can_interact(
            Some(&store),
            asks.factions.as_deref(),
            asks.reputations.as_deref().unwrap_or(&empty),
            crate::target::party_of(asks.group.as_deref()),
            Some(me),
        );
        if !interacts {
            asks.quest.clear_status(guid.0);
            asks.drop_taxi(entity, taxi_marked);
        } else if store.0.unit_npc_flags() & NPC_FLAG_FLIGHTMASTER != 0 {
            asks.ask_taxi(guid.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::field::{
        FIELD_GAMEOBJECT_BYTES_1, FIELD_PLAYER_FLAGS, FIELD_PLAYER_INV_SLOT_HEAD,
        FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_NPC_FLAGS,
    };
    use benilla_protocol::ObjectFields;
    use benilla_session::net::Guid;

    type Sent = crossbeam_channel::Receiver<ClientCommand>;

    /// A world holding our level 5 player and the refresh system.
    fn world() -> (App, Sent, Entity) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .init_resource::<GuidIndex>()
            .init_resource::<QuestStatuses>()
            .init_resource::<benilla_session::net::Reputations>()
            .add_systems(Update, query_statuses);
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                Guid(1),
                store(&[(FIELD_UNIT_LEVEL, 5), (FIELD_UNIT_FACTIONTEMPLATE, 1)]),
            ))
            .id();
        (app, rx, me)
    }

    fn store(pairs: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(ObjectFields::from_pairs(pairs))
    }

    fn spawn(app: &mut App, guid: u64, kind: EntityKind, pairs: &[(u16, u32)]) -> Entity {
        let e = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(guid),
                store(pairs),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(guid, e);
        e
    }

    fn set(app: &mut App, e: Entity, pairs: &[(u16, u32)]) {
        *app.world_mut()
            .entity_mut(e)
            .get_mut::<ObjectStore>()
            .unwrap() = store(pairs);
    }

    fn mark(app: &mut App, npc: u64) {
        app.world_mut()
            .resource_mut::<QuestStatuses>()
            .set_status(npc, 5);
    }

    fn held(app: &App, npc: u64) -> Option<u32> {
        app.world().resource::<QuestStatuses>().status(npc)
    }

    /// The `0x182`s and `0x1aa`s sent since the last call, by guid, and the count of `0x417`s.
    fn drain(rx: &Sent) -> (Vec<u64>, Vec<u64>, usize) {
        let (mut givers, mut taxis, mut all) = (Vec::new(), Vec::new(), 0);
        for c in rx.try_iter() {
            match c {
                ClientCommand::QuestgiverStatusQuery { npc } => givers.push(npc),
                ClientCommand::TaxiNodeStatusQuery { guid } => taxis.push(guid),
                ClientCommand::QuestgiverStatusMultipleQuery => all += 1,
                _ => {}
            }
        }
        givers.sort_unstable();
        taxis.sort_unstable();
        (givers, taxis, all)
    }

    /// The `0x182`s naming `npc` and the `0x417`s sent since the last call.
    fn sent(rx: &Sent, npc: u64) -> (usize, usize) {
        let (givers, _, all) = drain(rx);
        (givers.iter().filter(|&&g| g == npc).count(), all)
    }

    const NPC: u64 = 0xdead_beef;

    #[test]
    fn a_giver_is_asked_on_sight_once_and_its_status_goes_with_it_or_its_flag() {
        let (mut app, rx, _) = world();
        let giver = [(FIELD_UNIT_NPC_FLAGS, NPC_FLAG_QUESTGIVER)];
        let npc = spawn(&mut app, NPC, EntityKind::Unit, &giver);
        app.update();
        assert_eq!(
            sent(&rx, NPC),
            (1, 0),
            "its create asks it, and nobody else"
        );
        app.update();
        assert_eq!(sent(&rx, NPC), (0, 0));

        mark(&mut app, NPC);
        app.world_mut().resource_mut::<GuidIndex>().0.remove(&NPC);
        app.world_mut().entity_mut(npc).despawn();
        app.update();
        assert_eq!(sent(&rx, NPC), (0, 0));
        assert_eq!(held(&app, NPC), None, "the status goes with the object");

        let npc = spawn(&mut app, NPC, EntityKind::Unit, &giver);
        app.update();
        assert_eq!(sent(&rx, NPC), (1, 0), "back in view, asked afresh");

        mark(&mut app, NPC);
        set(&mut app, npc, &[(FIELD_UNIT_NPC_FLAGS, 1)]);
        app.update();
        assert_eq!(sent(&rx, NPC), (0, 0));
        assert_eq!(held(&app, NPC), None, "no longer a questgiver");
    }

    /// A relog brings the same giver back with the same guid and fields: its create path asks again
    /// (`0x744a50` -> `0x729f40`), though nothing about it or us moved.
    #[test]
    fn a_relog_asks_every_giver_again() {
        use benilla_protocol::{EntityKind, ObjectFields};
        use benilla_session::net::{Guid, NetEntity};

        const NPC: u64 = 0x4242;
        const FIELD_LEVEL: u16 = benilla_protocol::field::FIELD_UNIT_LEVEL;
        const FIELD_NPC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_NPC_FLAGS;

        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .init_resource::<GuidIndex>()
            .init_resource::<QuestStatuses>()
            .init_resource::<benilla_session::net::Reputations>()
            .add_systems(Update, query_statuses);

        let enter = |app: &mut App| -> (Entity, Entity) {
            let me = app
                .world_mut()
                .spawn((
                    SelfPlayer,
                    Guid(1),
                    ObjectStore(ObjectFields::from_pairs(&[(FIELD_LEVEL, 5)])),
                ))
                .id();
            let npc = app
                .world_mut()
                .spawn((
                    NetEntity {
                        kind: EntityKind::Unit,
                        display_id: None,
                        scale: 1.0,
                    },
                    Guid(NPC),
                    ObjectStore(ObjectFields::from_pairs(&[(FIELD_NPC_FLAGS, 0x2)])),
                ))
                .id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(NPC, npc);
            (me, npc)
        };
        let asked = |app: &mut App| -> (usize, usize) {
            app.update();
            sent(&rx, NPC)
        };

        let (me, npc) = enter(&mut app);
        assert_eq!(asked(&mut app), (1, 0), "the first entry asks the giver");
        assert_eq!(asked(&mut app), (0, 0), "then quiet");

        // Logout: the bridge despawns the world and the self player, and the statuses go.
        app.world_mut().entity_mut(me).despawn();
        app.world_mut().entity_mut(npc).despawn();
        app.world_mut().resource_mut::<GuidIndex>().0.clear();
        app.world_mut()
            .resource_mut::<QuestStatuses>()
            .clear_session();
        assert_eq!(asked(&mut app), (0, 0), "nothing asked at character select");

        enter(&mut app);
        assert_eq!(
            asked(&mut app),
            (1, 0),
            "the same giver at the same guid is asked again, as in a fresh world"
        );
    }

    /// Accepting an escort, vmangos writes the quest-log slot and zeroes the giver's
    /// `UNIT_NPC_FLAGS` in the same update (`ScriptedEscortAI.cpp:470`,
    /// `ScriptedFollowerAI.cpp:328`): the flag drop must tear the
    /// marker down, while a giver whose flag stays on keeps its answer.
    #[test]
    fn an_escort_giver_loses_its_marker_when_the_flag_drops_with_the_quest_log_write() {
        use benilla_protocol::{EntityKind, ObjectFields};
        use benilla_session::net::{Guid, NetEntity};

        const ESCORT: u64 = 0x5115; // Mist: gives the quest, then follows with npcflags off
        const PLAIN: u64 = 0x5116; // an ordinary giver standing next to her
        const FIELD_NPC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_NPC_FLAGS;
        use benilla_protocol::messages::field::FIELD_PLAYER_QUEST_LOG_1_1 as FIELD_QUEST_LOG_1_1;

        let net_entity = || NetEntity {
            kind: EntityKind::Unit,
            display_id: None,
            scale: 1.0,
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .init_resource::<GuidIndex>()
            .init_resource::<QuestStatuses>()
            .init_resource::<benilla_session::net::Reputations>()
            .add_systems(Update, query_statuses);

        let me = app
            .world_mut()
            .spawn((SelfPlayer, net_entity(), Guid(1), ObjectStore::default()))
            .id();
        let spawn = |app: &mut App, guid: u64| {
            let e = app
                .world_mut()
                .spawn((
                    net_entity(),
                    Guid(guid),
                    ObjectStore(ObjectFields::from_pairs(&[(FIELD_NPC_FLAGS, 0x2)])),
                ))
                .id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(guid, e);
            e
        };
        let escort = spawn(&mut app, ESCORT);
        spawn(&mut app, PLAIN);
        app.update(); // both asked, both marked in `asked`

        // The server's answer: a gold `!` over each.
        for npc in [ESCORT, PLAIN] {
            app.world_mut()
                .resource_mut::<QuestStatuses>()
                .set_status(npc, 5);
        }

        // The accept as one update: our quest-log slot and the escort's flag drop.
        *app.world_mut()
            .entity_mut(me)
            .get_mut::<ObjectStore>()
            .unwrap() = ObjectStore(ObjectFields::from_pairs(&[(FIELD_QUEST_LOG_1_1, 938)]));
        *app.world_mut()
            .entity_mut(escort)
            .get_mut::<ObjectStore>()
            .unwrap() = ObjectStore(ObjectFields::from_pairs(&[(FIELD_NPC_FLAGS, 0x0)]));
        app.update();

        assert!(
            app.world()
                .resource::<QuestStatuses>()
                .status(ESCORT)
                .is_none(),
            "the escortee stopped being a questgiver: its stale AVAILABLE status — and the `!` \
             the marker layer draws from it — must go, sweep or no sweep"
        );
        assert_eq!(
            app.world().resource::<QuestStatuses>().status(PLAIN),
            Some(5),
            "the control: a giver whose flag is still on keeps its answer until the server \
             replies to the sweep's fresh query"
        );

        // And it self-heals: when the escort ends and the bit returns, the NPC is asked again.
        *app.world_mut()
            .entity_mut(escort)
            .get_mut::<ObjectStore>()
            .unwrap() = ObjectStore(ObjectFields::from_pairs(&[(FIELD_NPC_FLAGS, 0x2)]));
        app.update();
        assert!(
            app.world()
                .resource::<QuestStatuses>()
                .status(ESCORT)
                .is_none(),
            "still nothing cached — the answer arrives from the server, not from us"
        );
    }

    /// Our own fields ask nothing here: each that does has its watch (`0x6da0b7`, `0x6da5ee`,
    /// `0x6d9f67`, `0x73d5ab`, `0x6df76e`), and a level, a worn item, a death or the resting flag
    /// has none.
    #[test]
    fn our_level_gear_death_and_resting_flag_ask_nobody() {
        let (mut app, rx, me) = world();
        spawn(
            &mut app,
            NPC,
            EntityKind::Unit,
            &[(FIELD_UNIT_NPC_FLAGS, NPC_FLAG_QUESTGIVER)],
        );
        app.update();
        drain(&rx);
        for (field, value) in [
            (FIELD_UNIT_LEVEL, 6),
            (FIELD_PLAYER_INV_SLOT_HEAD, 0xbbbb),
            (FIELD_UNIT_HEALTH, 0),
            (FIELD_PLAYER_FLAGS, 0x20),
        ] {
            set(
                &mut app,
                me,
                &[(FIELD_UNIT_FACTIONTEMPLATE, 1), (field, value)],
            );
            app.update();
            assert_eq!(drain(&rx), (vec![], vec![], 0), "field {field:#x}");
        }
    }

    /// The bare ask sends the one query (`0x6d50c0`); the sweep walks first (`0x6d51f0`), asking a
    /// flight master its taxi status, and leaves an interactable giver's marker for the answer.
    #[test]
    fn a_sweep_walks_the_flight_masters_and_a_bare_ask_does_not() {
        use crate::windows::taxi::FlightMasterStatus;
        const FM: u64 = 0x9001;
        const VENDOR: u64 = 0x9003;
        let (mut app, rx, _) = world();
        let fm = spawn(
            &mut app,
            FM,
            EntityKind::Unit,
            &[(FIELD_UNIT_NPC_FLAGS, NPC_FLAG_FLIGHTMASTER)],
        );
        for (guid, flags) in [(NPC, NPC_FLAG_QUESTGIVER), (VENDOR, 0x4)] {
            spawn(
                &mut app,
                guid,
                EntityKind::Unit,
                &[(FIELD_UNIT_NPC_FLAGS, flags)],
            );
        }
        app.update();
        assert_eq!(
            drain(&rx),
            (vec![NPC], vec![FM], 0),
            "each service on sight"
        );

        mark(&mut app, NPC);
        app.world_mut()
            .entity_mut(fm)
            .insert(FlightMasterStatus { known: false });
        ask_all(app.world_mut());
        assert_eq!(drain(&rx), (vec![], vec![], 1));
        sweep(app.world_mut());
        assert_eq!(drain(&rx), (vec![], vec![FM], 1));
        assert_eq!(held(&app, NPC), Some(5));
        assert!(app.world().entity(fm).contains::<FlightMasterStatus>());

        set(&mut app, fm, &[(FIELD_UNIT_NPC_FLAGS, 0)]);
        app.update();
        assert_eq!(drain(&rx), (vec![], vec![], 0));
        assert!(
            !app.world().entity(fm).contains::<FlightMasterStatus>(),
            "the green marker goes with the bit"
        );
    }

    /// Below neutral a unit is not asked on sight (`0x729f7c`), and a sweep takes its markers.
    #[test]
    fn a_hostile_questgiver_is_not_asked_and_a_sweep_drops_its_marker() {
        const HOSTILE: u64 = 0x1002;
        /// `FactionTemplate.dbc` 35 is friendly to players, 14 the monster template hostile to all.
        const TPL_FRIENDLY: u32 = 35;
        const TPL_MONSTER: u32 = 14;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_faction_catalog(&mut chain).expect("dbc");
        let (mut app, rx, _) = world();
        app.insert_resource(crate::target::Factions::from_catalog(catalog));
        for (guid, tpl) in [(NPC, TPL_FRIENDLY), (HOSTILE, TPL_MONSTER)] {
            spawn(
                &mut app,
                guid,
                EntityKind::Unit,
                &[
                    (FIELD_UNIT_NPC_FLAGS, NPC_FLAG_QUESTGIVER),
                    (FIELD_UNIT_FACTIONTEMPLATE, tpl),
                ],
            );
        }
        app.update();
        assert_eq!(drain(&rx), (vec![NPC], vec![], 0));
        mark(&mut app, NPC);
        mark(&mut app, HOSTILE);
        sweep(app.world_mut());
        assert_eq!(drain(&rx), (vec![], vec![], 1));
        assert_eq!((held(&app, NPC), held(&app, HOSTILE)), (Some(5), None));
        // Its reaction update refreshes it alone (`0x71f983`).
        refresh(app.world_mut(), NPC);
        refresh(app.world_mut(), HOSTILE);
        assert_eq!(drain(&rx), (vec![NPC], vec![], 0));
    }

    /// A questgiver GameObject is asked once at its create (`0x744a50` -> `0x7111a0`), any other
    /// type never.
    #[test]
    fn a_questgiver_gameobject_is_asked_on_sight() {
        const POSTER: u64 = 0xf110_0000_0044_68db;
        const DOOR: u64 = 0xf110_0000_0045_0001;
        let (mut app, rx, _) = world();
        for (guid, kind) in [(POSTER, GO_TYPE_QUESTGIVER as u32), (DOOR, 0)] {
            spawn(
                &mut app,
                guid,
                EntityKind::GameObject,
                &[(FIELD_GAMEOBJECT_BYTES_1, 1 | kind << 8)],
            );
        }
        app.update();
        assert_eq!(drain(&rx), (vec![POSTER], vec![], 0));
        app.update();
        assert_eq!(drain(&rx), (vec![], vec![], 0));
    }
}
