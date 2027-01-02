//! A token read costs a few views of the lent `World` whatever the raid's size: the resolver
//! (`0x60abf0`) reads each table once per call, never once per row.

use benilla_protocol::messages::{member_status, GroupMemberEntry};
use benilla_protocol::ObjectFields;
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use crate::frames::lua_api::live::VIEW_BUILDS;
use crate::frames::party::{GroupState, GROUPTYPE_RAID};
use crate::target::Selection;
use crate::ui_host::script::live::with_live_world;
use benilla_session::net::{Guid, GuidIndex, ObjectStore, SelfGuid, SelfPlayer};

const ME: u64 = 0x10;

/// The 39 members before us on the roster, `raid1` to `raid39`; we are `raid40` (`0x6d900a`).
fn member(i: u64) -> u64 {
    0x1000 + i
}

/// A held player at full health targeting `target`.
fn player(target: u64) -> ObjectStore {
    let target_field = benilla_protocol::field::FIELD_UNIT_TARGET;
    ObjectStore(ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (target_field, target as u32),
        (target_field + 1, (target >> 32) as u32),
    ]))
}

/// A 40-man raid, every member held: we select `raid1`, who targets `raid2`.
fn raid() -> App {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let world = app.world_mut();
    let me = world.spawn((SelfPlayer, Guid(ME), player(0))).id();
    world.resource_mut::<GuidIndex>().0.insert(ME, me);
    world.resource_mut::<SelfGuid>().0 = Some(ME);
    for i in 1..40 {
        let e = world.spawn((Guid(member(i)), player(member(i + 1)))).id();
        world.resource_mut::<GuidIndex>().0.insert(member(i), e);
        let mut group = world.resource_mut::<GroupState>();
        group.members.push(GroupMemberEntry {
            name: format!("M{i}"),
            guid: member(i),
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        });
    }
    let mut group = world.resource_mut::<GroupState>();
    group.in_group = true;
    group.group_type = GROUPTYPE_RAID;
    group.reseat_party();
    let first = world.resource::<GuidIndex>().0[&member(1)];
    *world.resource_mut::<Selection>() = Selection {
        target: Some(first),
        guid: Some(member(1)),
        ..Default::default()
    };
    world.insert_non_send_resource(UiScript::new().expect("a VM"));
    app
}

/// `chunk`'s answer and the views it built.
fn cost(app: &mut App, chunk: &str) -> (Option<String>, u32) {
    VIEW_BUILDS.with(|n| n.set(0));
    let out = with_live_world(app.world_mut(), |s| {
        s.eval::<Option<String>>(chunk).expect("the chunk runs")
    })
    .expect("a VM");
    (out, VIEW_BUILDS.with(std::cell::Cell::get))
}

/// In a 40-man raid the token costs one view, each of the verb's own reads and group test one more.
#[test]
fn a_token_read_in_a_full_raid_builds_a_few_views() {
    let mut app = raid();
    let (dead, builds) = cost(
        &mut app,
        "return UnitIsDeadOrGhost('raid40') and 'dead' or 'alive'",
    );
    assert_eq!(dead.as_deref(), Some("alive"));
    assert_eq!(builds, 2, "UnitIsDeadOrGhost('raid40') built {builds}");
    // The token, the group test (`0x612f6f`) and the unit's measure at the call (`0x612f99`).
    let (_, builds) = cost(&mut app, "return UnitInRange('party3') and 'near' or nil");
    assert_eq!(builds, 3, "UnitInRange('party3') built {builds}");
    let (guid, builds) = cost(&mut app, "return UnitGUID('targettarget')");
    assert_eq!(guid, Some(format!("0x{:016X}", member(2))));
    assert_eq!(builds, 1, "UnitGUID('targettarget') built {builds}");
    let (guid, builds) = cost(&mut app, "return UnitGUID('raid39')");
    assert_eq!(
        guid,
        Some(format!("0x{:016X}", member(39))),
        "the last wire row, by index"
    );
    assert_eq!(builds, 1, "UnitGUID('raid39') built {builds}");
    let (guid, _) = cost(&mut app, "return UnitGUID('raid40')");
    assert_eq!(guid, Some(format!("0x{ME:016X}")), "our row is the last");
}

/// A `GetRaidRosterInfo(1..40)` walk builds each row once at its own call (`0x573690`), never the
/// whole roster per call, and the group tests build no row.
#[test]
fn a_roster_walk_builds_one_row_per_call() {
    use crate::frames::party::RAID_ROW_BUILDS;
    let mut app = raid();
    {
        let world = app.world_mut();
        let mut names = world.resource_mut::<crate::units::names::NameCache>();
        names.insert_player(ME, "Me".into(), None);
        for i in 1..40 {
            names.insert_player(member(i), format!("M{i}"), None);
        }
    }
    RAID_ROW_BUILDS.with(|n| n.set(0));
    let (rows, _) = cost(
        &mut app,
        "local t = {} for i = 1, GetNumRaidMembers() do t[#t + 1] = (GetRaidRosterInfo(i)) end \
         return table.concat(t, ',')",
    );
    let rows = rows.expect("the walk answers");
    let names: Vec<&str> = rows.split(',').collect();
    assert_eq!(names.len(), 40);
    assert_eq!((names[0], names[38], names[39]), ("M1", "M39", "Me"));
    assert_eq!(
        RAID_ROW_BUILDS.with(std::cell::Cell::get),
        40,
        "one row per call"
    );
    RAID_ROW_BUILDS.with(|n| n.set(0));
    let (hit, _) = cost(
        &mut app,
        "return table.concat({GetNumPartyMembers(), tostring(IsRaidLeader()), \
         GetNumRaidMembers(), GetLootMethod()}, ',')",
    );
    assert_eq!(hit.as_deref(), Some("4,nil,40,group"));
    assert_eq!(
        RAID_ROW_BUILDS.with(std::cell::Cell::get),
        0,
        "the tests build no row"
    );
}

/// Within one call into Lua a getter's reads are kept: asking fifty times builds the views
/// asking once does, for the token, unit, base, name, cast and player-level reads.
#[test]
fn a_repeated_unit_read_in_one_call_builds_its_views_once() {
    let mut app = raid();
    let getters = [
        "UnitExists('%')",
        "UnitHealth('%')",
        "UnitGUID('%')",
        "UnitName('%')",
        "UnitLevel('%')",
        "UnitCastingInfo('%')",
        "UnitChannelInfo('%')",
        "UnitIsFriend('player', '%')",
    ];
    for getter in getters {
        for token in ["raid40", "target", "player"] {
            let call = getter.replace('%', token);
            let (_, once) = cost(&mut app, &format!("{call} return 'x'"));
            let (_, fifty) = cost(&mut app, &format!("for _ = 1, 50 do {call} end return 'x'"));
            assert_eq!(fifty, once, "{call}: fifty built {fifty}, one {once}");
        }
    }
}

/// A borrow of the lent `World` between two reads, as a verb's write or a host step makes, drops
/// what the first read kept: the second answers the state as it is now.
#[test]
fn a_borrow_of_the_loan_between_reads_answers_the_moved_state() {
    let mut app = raid();
    let guids = with_live_world(app.world_mut(), |s| {
        let before: Option<String> = s.eval("return UnitGUID('target')").expect("runs");
        crate::ui_host::script::safe_world::with_world(|w| {
            let second = w.resource::<GuidIndex>().0[&member(2)];
            *w.resource_mut::<Selection>() = Selection {
                target: Some(second),
                guid: Some(member(2)),
                ..Default::default()
            };
        })
        .expect("the World is lent");
        let after: Option<String> = s.eval("return UnitGUID('target')").expect("runs");
        (before, after)
    })
    .expect("a VM");
    assert_eq!(guids.0, Some(format!("0x{:016X}", member(1))));
    assert_eq!(guids.1, Some(format!("0x{:016X}", member(2))));
}
