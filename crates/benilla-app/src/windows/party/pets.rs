//! A group pet the object manager does not hold, answered from its owner's roster record, the way
//! the reference's getters fall through: the live descriptor, then the member record, then the pet
//! record. `UnitExists` answers 1 for it through the roster fallback, which needs no object, and
//! `UnitLevel`, `UnitIsDead` and `UnitIsGhost` have no pet leg, so they read as they do for a unit
//! the client knows nothing of.

use benilla_ui::script::UnitState;

use super::GroupState;

/// A pet with no object, off the pet record that names it; with no record, a bare snapshot that
/// carries only the guid.
///
/// The getters' record leg (`UnitHealth`, `UnitHealthMax`, `UnitMana`, `UnitManaMax`,
/// `UnitPowerType`) reads the pet block's `+0xdc`, `+0xde`, `+0xe0`, `+0xe2` and `+0xd8`, the two
/// power figures divided as a live unit's. `UnitName` reads the block's name buffer whole, so an
/// unnamed pet is the empty string, not `UNKNOWNOBJECT`. `UnitIsConnected` is existence-only there.
/// `UnitLevel`, `UnitIsDead`, `UnitIsGhost` and `UnitIsDeadOrGhost` never look at a pet record: 0,
/// nil, nil, nil, which the snapshot's defaults are.
///
/// The roster names the pet's owner with no object, on the terms it answers `UnitExists`: the party
/// half of `UnitPlayerOrPetInParty` compares guids alone.
pub(super) fn record_state(group: &GroupState, guid: u64, owner: u64, exists: bool) -> UnitState {
    stats_state(group.pet_record(guid), guid, owner, exists)
}

/// [`record_state`] off the owner's record in hand.
pub(super) fn stats_state(
    record: Option<&benilla_protocol::messages::PartyMemberStatsInfo>,
    guid: u64,
    owner: u64,
    exists: bool,
) -> UnitState {
    UnitState {
        exists,
        guid,
        owner: if exists { owner } else { 0 },
        name: record.map(|r| r.pet_name.clone().unwrap_or_default()),
        health: record.and_then(|r| r.pet_cur_hp).unwrap_or(0),
        max_health: record.and_then(|r| r.pet_max_hp).unwrap_or(0),
        power_type: record.map_or(0, |r| r.shown_pet_power_type()),
        power: record.map_or(0, |r| r.shown_pet_power()),
        max_power: record.map_or(0, |r| r.shown_pet_max_power()),
        is_connected: record.is_some(),
        ..Default::default()
    }
}

#[cfg(test)]
pub(in crate::windows::party) mod tests {
    use super::*;
    use crate::units::names::NameCache;
    use benilla_protocol::messages::{
        member_status, GroupMemberEntry, ObjectFields, PartyMemberStatsInfo,
    };
    use benilla_session::net::{FieldChanged, Guid};
    use benilla_session::net::{GuidIndex, NetCommands, ObjectStore};
    use benilla_ui::script::UiScript;
    use bevy::prelude::*;

    /// Unit descriptor field indices, build 5875: the pair a member's `SUMMON` holds, and a pet's
    /// health, maximum health and pet number.
    const SUMMON: u16 = benilla_protocol::field::FIELD_UNIT_SUMMON;
    const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    const PETNUMBER: u16 = benilla_protocol::field::FIELD_UNIT_PETNUMBER;

    pub(in crate::windows::party) const ME: u64 = 0x10;

    /// The `i`-th party member, and its pet.
    pub(in crate::windows::party) fn member(i: u64) -> u64 {
        0x1000 + i
    }
    fn pet(i: u64) -> u64 {
        0xF140_0000_0000_0000 + i
    }

    fn store(pairs: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(ObjectFields::from_pairs(pairs))
    }

    fn summon(guid: u64) -> [(u16, u32); 2] {
        [(SUMMON, guid as u32), (SUMMON + 1, (guid >> 32) as u32)]
    }

    /// A group's world on a VM whose one spy frame logs the unit events pets raise, as
    /// `"EVENT:token"`.
    pub(in crate::windows::party) fn app_with(script: UiScript) -> App {
        let mut app = App::new();
        app.add_message::<FieldChanged>()
            .init_resource::<GroupState>()
            .init_resource::<GuidIndex>()
            .init_resource::<NameCache>()
            .init_resource::<crate::windows::chat::ChatLog>();
        let (tx, rx) = crossbeam_channel::unbounded();
        // Kept alive for the run: a dropped receiver would fail the name queries.
        std::mem::forget(rx);
        app.insert_resource(NetCommands(tx));
        benilla_world::world_point::init_world_point_resources(app.world_mut());
        script
            .run(
                r#"
                SEEN = {}
                local f = CreateFrame("Frame")
                for _, e in ipairs({ "UNIT_PET", "UNIT_HEALTH", "UNIT_MAXHEALTH", "UNIT_MANA",
                                     "UNIT_NAME_UPDATE" }) do
                    f:RegisterEvent(e)
                end
                f:SetScript("OnEvent", function(self, event, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9)
                    table.insert(SEEN, event .. ":" .. tostring(arg1))
                end)
                "#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        app
    }

    pub(in crate::windows::party) fn app() -> App {
        app_with(UiScript::new().unwrap())
    }

    /// A party of `n`, each `online` on the wire and in its record, the record naming pet `i`.
    pub(in crate::windows::party) fn party(app: &mut App, n: u64, online: bool) {
        let status = if online {
            member_status::ONLINE
        } else {
            member_status::OFFLINE
        };
        let list = (1..=n)
            .map(|i| GroupMemberEntry {
                name: format!("M{i}"),
                guid: member(i),
                status,
                flags: 0,
                roles: 0,
            })
            .collect();
        let mut group = app.world_mut().resource_mut::<GroupState>();
        group.apply_list(0, 0, list, ME, None, Some(ME));
        for i in 1..=n {
            group.apply_stats(
                member(i),
                true,
                PartyMemberStatsInfo {
                    status: Some(status.into()),
                    cur_hp: Some(2000),
                    max_hp: Some(3000),
                    pet_guid: Some(pet(i)),
                    pet_name: Some("Whelp".into()),
                    pet_cur_hp: Some(400),
                    pet_max_hp: Some(500),
                    pet_power_type: Some(0),
                    pet_cur_power: Some(30),
                    pet_max_power: Some(60),
                    ..Default::default()
                },
            );
        }
    }

    /// `SMSG_GROUP_LIST` re-sent with only the members' status bytes moved: members `1..` of the
    /// party or raid, one per status.
    fn relist(app: &mut App, group_type: u8, statuses: &[u8]) {
        let list = statuses
            .iter()
            .enumerate()
            .map(|(i, &status)| GroupMemberEntry {
                name: format!("M{}", i + 1),
                guid: member(i as u64 + 1),
                status,
                flags: 0,
                roles: 0,
            })
            .collect();
        app.world_mut().resource_mut::<GroupState>().apply_list(
            group_type,
            0,
            list,
            ME,
            None,
            Some(ME),
        );
    }

    /// Hold `guid` in the object manager.
    pub(in crate::windows::party) fn stream(
        app: &mut App,
        guid: u64,
        pairs: &[(u16, u32)],
    ) -> Entity {
        let e = app.world_mut().spawn((Guid(guid), store(pairs))).id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(guid, e);
        e
    }

    fn set_fields(app: &mut App, e: Entity, pairs: &[(u16, u32)]) {
        app.world_mut()
            .entity_mut(e)
            .get_mut::<ObjectStore>()
            .unwrap()
            .0
            .merge(ObjectFields::from_pairs(pairs));
    }

    /// Run a frame and take the pet events it fired; `UNIT_PET`, or a unit event naming a pet.
    pub(in crate::windows::party) fn frame(app: &mut App) -> Vec<String> {
        app.update();
        let mut s = app.world_mut().non_send_resource_mut::<UiScript>();
        s.resolve();
        let seen: Vec<String> = s.eval("return SEEN").unwrap();
        s.run("SEEN = {}").unwrap();
        seen.into_iter()
            .filter(|e| e.starts_with("UNIT_PET:") || e.contains("pet"))
            .collect()
    }

    /// What the VM answers at a call, with the `World` lent as a verb reads it.
    fn eval<T: mlua::FromLua>(app: &mut App, code: &str) -> T {
        crate::ui_host::script::safe_world::lend(app.world_mut(), |s| {
            s.eval(&format!("return {code}")).unwrap()
        })
        .expect("a VM")
    }

    /// A number the VM answers, for the getters.
    fn num(app: &mut App, code: &str) -> f64 {
        eval(app, code)
    }

    /// A string or nil the VM answers.
    fn text(app: &mut App, code: &str) -> Option<String> {
        eval(app, code)
    }

    /// A predicate answers the number 1 or nil, never a boolean.
    pub(in crate::windows::party) fn flag(app: &mut App, code: &str) -> Option<f64> {
        eval(app, code)
    }

    /// A pet the object manager holds is a live unit: `UnitExists` and `UnitIsVisible` answer 1,
    /// and the getters read its descriptor and its cached name.
    #[test]
    fn a_held_party_pet_reads_its_own_descriptor() {
        let mut app = app();
        party(&mut app, 1, true);
        stream(&mut app, member(1), &summon(pet(1)));
        stream(
            &mut app,
            pet(1),
            &[(HEALTH, 900), (MAXHEALTH, 1000), (PETNUMBER, 4)],
        );
        app.world_mut()
            .resource_mut::<NameCache>()
            .insert_pet(4, "Fang".into());
        frame(&mut app);

        assert_eq!(flag(&mut app, "UnitExists('partypet1')"), Some(1.0));
        assert_eq!(flag(&mut app, "UnitIsVisible('partypet1')"), Some(1.0));
        assert_eq!(flag(&mut app, "UnitIsConnected('partypet1')"), Some(1.0));
        assert_eq!(
            text(&mut app, "UnitName('partypet1')").as_deref(),
            Some("Fang")
        );
        assert_eq!(num(&mut app, "UnitHealth('partypet1')"), 900.0);
        assert_eq!(num(&mut app, "UnitHealthMax('partypet1')"), 1000.0);
        assert_eq!(
            flag(&mut app, "UnitExists('partypet2')"),
            None,
            "no second member"
        );
        assert_eq!(
            flag(&mut app, "UnitExists('party1')"),
            Some(1.0),
            "the member is unchanged"
        );
    }

    /// A pet the object manager does not hold answers from its online owner's record, as the
    /// getters fall through the party record to the pet record: `UnitExists` is 1 through the
    /// roster fallback with no object, `UnitIsVisible` is nil, and `UnitLevel` has no pet leg.
    #[test]
    fn an_unheld_party_pet_reads_its_online_owners_record() {
        let mut app = app();
        party(&mut app, 1, true);
        // A rage pet: the record's power is raw, and divides at the read as a live unit's does.
        app.world_mut().resource_mut::<GroupState>().apply_stats(
            member(1),
            false,
            PartyMemberStatsInfo {
                pet_power_type: Some(1),
                pet_cur_power: Some(570),
                pet_max_power: Some(1000),
                ..Default::default()
            },
        );
        frame(&mut app);

        assert_eq!(flag(&mut app, "UnitExists('partypet1')"), Some(1.0));
        assert_eq!(
            flag(&mut app, "UnitIsVisible('partypet1')"),
            None,
            "no object"
        );
        assert_eq!(
            text(&mut app, "UnitName('partypet1')").as_deref(),
            Some("Whelp")
        );
        assert_eq!(num(&mut app, "UnitHealth('partypet1')"), 400.0);
        assert_eq!(num(&mut app, "UnitHealthMax('partypet1')"), 500.0);
        assert_eq!(num(&mut app, "UnitPowerType('partypet1')"), 1.0);
        assert_eq!(num(&mut app, "UnitMana('partypet1')"), 57.0);
        assert_eq!(num(&mut app, "UnitManaMax('partypet1')"), 100.0);
        assert_eq!(
            num(&mut app, "UnitLevel('partypet1')"),
            0.0,
            "`UnitLevel` has no pet leg"
        );
        assert_eq!(
            flag(&mut app, "UnitIsConnected('partypet1')"),
            Some(1.0),
            "existence alone"
        );
        assert_eq!(
            flag(&mut app, "UnitPlayerOrPetInParty('partypet1')"),
            Some(1.0),
            "the roster names it by guid alone"
        );
        for dead in ["UnitIsDead", "UnitIsGhost", "UnitIsDeadOrGhost"] {
            assert_eq!(
                flag(&mut app, &format!("{dead}('partypet1')")),
                None,
                "{dead}"
            );
        }
    }

    /// A pet is found only behind its owner's online bit: an offline member's record names nobody.
    #[test]
    fn an_offline_owners_party_pet_is_nobody() {
        let mut app = app();
        party(&mut app, 1, false);
        frame(&mut app);

        assert_eq!(flag(&mut app, "UnitExists('partypet1')"), None);
        assert_eq!(text(&mut app, "UnitName('partypet1')"), None);
        assert_eq!(num(&mut app, "UnitHealth('partypet1')"), 0.0);
        assert_eq!(flag(&mut app, "UnitIsConnected('partypet1')"), None);
    }

    /// The reported shape: a member with a pet logs off out of view, and the server sends the list
    /// again with their status alone moved. The list rewrites the record's online bit, so the pet
    /// is nobody at once and comes back with the next list; no list reaches the stats diff, so
    /// neither fires `UNIT_PET`.
    #[test]
    fn a_status_only_list_takes_an_out_of_view_members_pet_and_fires_no_unit_pet() {
        let mut app = app();
        party(&mut app, 2, true);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitExists('partypet1')"), Some(1.0));

        relist(
            &mut app,
            0,
            &[member_status::OFFLINE, member_status::ONLINE],
        );
        let offline = frame(&mut app);
        assert!(
            !offline.iter().any(|e| e.starts_with("UNIT_PET:")),
            "{offline:?}"
        );
        assert_eq!(flag(&mut app, "UnitExists('partypet1')"), None);
        assert_eq!(text(&mut app, "UnitName('partypet1')"), None);
        assert_eq!(num(&mut app, "UnitHealth('partypet1')"), 0.0);
        assert_eq!(
            flag(&mut app, "UnitExists('partypet2')"),
            Some(1.0),
            "the member still listed online keeps theirs"
        );
        assert_eq!(
            app.world().resource::<GroupState>().stats[&member(1)].pet_guid,
            Some(pet(1)),
            "the list keeps the rest of the record"
        );

        relist(&mut app, 0, &[member_status::ONLINE, member_status::ONLINE]);
        let online = frame(&mut app);
        assert!(
            !online.iter().any(|e| e.starts_with("UNIT_PET:")),
            "{online:?}"
        );
        assert_eq!(flag(&mut app, "UnitExists('partypet1')"), Some(1.0));
        assert_eq!(
            text(&mut app, "UnitName('partypet1')").as_deref(),
            Some("Whelp")
        );
        assert_eq!(num(&mut app, "UnitHealth('partypet1')"), 400.0);
    }

    /// A raid's rows take the same list: the record's bit moves, the offline row's pet does not
    /// exist and its party slot's is nobody, and no `UNIT_PET` fires for either token.
    #[test]
    fn a_status_only_raid_list_takes_an_offline_rows_pet_and_fires_no_unit_pet() {
        let mut app = app();
        party(&mut app, 2, true);
        let (on, off) = (member_status::ONLINE, member_status::OFFLINE);
        relist(&mut app, super::super::GROUPTYPE_RAID, &[on, on]);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitExists('raidpet2')"), Some(1.0));

        relist(&mut app, super::super::GROUPTYPE_RAID, &[on, off]);
        let offline = frame(&mut app);
        assert!(
            !offline.iter().any(|e| e.starts_with("UNIT_PET:")),
            "{offline:?}"
        );
        assert_eq!(flag(&mut app, "UnitExists('raidpet2')"), None);
        assert_eq!(num(&mut app, "UnitHealth('raidpet2')"), 0.0);
        assert_eq!(flag(&mut app, "UnitExists('partypet2')"), None);
        assert_eq!(
            flag(&mut app, "UnitExists('raidpet1')"),
            Some(1.0),
            "the row listed online keeps its pet"
        );

        relist(&mut app, super::super::GROUPTYPE_RAID, &[on, on]);
        let online = frame(&mut app);
        assert!(
            !online.iter().any(|e| e.starts_with("UNIT_PET:")),
            "{online:?}"
        );
        assert_eq!(flag(&mut app, "UnitExists('raidpet2')"), Some(1.0));
        assert_eq!(flag(&mut app, "UnitExists('partypet2')"), Some(1.0));
    }

    /// A raid's pets are its rows': the record leg has no online test at the resolver, but
    /// `UnitExists`' roster fallback has one, so an offline member's pet resolves to a guid the
    /// client never holds and does not exist.
    #[test]
    fn raid_pets_follow_their_rows_and_an_offline_rows_pet_does_not_exist() {
        let mut app = app();
        party(&mut app, 2, true);
        app.world_mut().resource_mut::<GroupState>().apply_list(
            super::super::GROUPTYPE_RAID,
            0,
            (1..=2)
                .map(|i| GroupMemberEntry {
                    name: format!("M{i}"),
                    guid: member(i),
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                })
                .collect(),
            ME,
            None,
            Some(ME),
        );
        // Row 2 has gone offline.
        app.world_mut()
            .resource_mut::<GroupState>()
            .stats
            .get_mut(&member(2))
            .unwrap()
            .status = Some(member_status::OFFLINE.into());
        let first = frame(&mut app);
        assert!(
            !first.iter().any(|e| e.starts_with("UNIT_PET:")),
            "{first:?}"
        );

        assert_eq!(flag(&mut app, "UnitExists('raidpet1')"), Some(1.0));
        assert_eq!(
            text(&mut app, "UnitName('raidpet1')").as_deref(),
            Some("Whelp")
        );
        assert_eq!(num(&mut app, "UnitHealth('raidpet1')"), 400.0);
        assert_eq!(
            flag(&mut app, "UnitExists('raidpet2')"),
            None,
            "an offline row's pet"
        );
        assert_eq!(num(&mut app, "UnitHealth('raidpet2')"), 0.0);
        assert_eq!(
            flag(&mut app, "UnitIsUnit('raidpet1', 'partypet1')"),
            Some(1.0),
            "a row and its party slot name one pet"
        );

        // A raid pet's arrival, the stats dispatch's `UNIT_PET` (`0x6cf876`), goes to the row's
        // token as well as the slot's (`0x60bf10`).
        app.world_mut()
            .resource_mut::<GroupState>()
            .stats
            .get_mut(&member(1))
            .unwrap()
            .pet_guid = Some(pet(9));
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        ui.unit_signal(member(1), "UNIT_PET", Vec::new());
        app.world_mut().insert_resource(ui);
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        let changed = frame(&mut app);
        assert!(
            changed.contains(&"UNIT_PET:party1".to_string()),
            "{changed:?}"
        );
        assert!(
            changed.contains(&"UNIT_PET:raid1".to_string()),
            "{changed:?}"
        );
    }

    /// The stock party frame, loaded whole off the player's own chain, shows a member's pet frame
    /// once `UnitExists("partypet1")` answers (`PartyMemberFrame.lua:73`), and hides it on the
    /// `UNIT_PET` that names the member (`PartyMemberFrame.lua:189`).
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn the_stock_party_frame_shows_and_hides_its_pet_frame() {
        benilla_formats::wow_data_or_skip!();
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let failures = crate::ui_host::script::load_default_ui(&script);
        assert!(failures.is_empty(), "load failures: {failures:?}");
        let mut app = app_with(script);
        assert_eq!(
            text(&mut app, "SHOW_PARTY_PETS").as_deref(),
            Some("1"),
            "the stock default the pet frame gates on"
        );
        assert_eq!(flag(&mut app, "PartyMemberFrame1PetFrame:IsShown()"), None);

        party(&mut app, 1, true);
        frame(&mut app);
        assert_eq!(
            flag(&mut app, "PartyMemberFrame1PetFrame:IsShown()"),
            Some(1.0),
            "an online member with a pet the client does not hold"
        );
        assert_eq!(
            flag(&mut app, "PartyMemberFrame2PetFrame:IsShown()"),
            None,
            "and no other slot's"
        );
        // The frame's portrait binds the token the portrait booths bake for it.
        let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
        script.resolve();
        let bound: Vec<String> = script
            .extract()
            .into_iter()
            .filter_map(|q| match q.content {
                benilla_ui::script::QuadContent::Texture {
                    portrait_unit: Some(unit),
                    ..
                } => Some(unit),
                _ => None,
            })
            .filter(|unit| unit.starts_with("partypet"))
            .collect();
        assert_eq!(
            bound,
            ["partypet1"],
            "the pet frame draws the bake of its own token"
        );

        // The pet is dismissed: `UNIT_PET` names the member, and the frame hides.
        app.world_mut()
            .resource_mut::<GroupState>()
            .stats
            .get_mut(&member(1))
            .unwrap()
            .pet_guid = None;
        frame(&mut app);
        assert_eq!(flag(&mut app, "PartyMemberFrame1PetFrame:IsShown()"), None);
        let errors = app.world().non_send_resource::<UiScript>().errors();
        assert!(errors.is_empty(), "script errors: {errors:?}");
    }

    /// The resolver's inputs for the creature-type tests: Cat Form's row, and entry 69's template
    /// a Demon (an imp), so a pet's type is told from the race's Humanoid.
    fn seed_creature_types(app: &mut App) {
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        spells.forms.insert(
            CAT_FORM,
            benilla_formats::ShapeshiftForm {
                creature_type: 1,
                ..Default::default()
            },
        );
        app.insert_resource(spells);
        app.world_mut().resource_mut::<NameCache>().insert_creature(
            69,
            Some(crate::units::names::CreatureRecord {
                cursor_name: None,
                name: "Imp".into(),
                subname: None,
                creature_type: 3,
                pet_family: 0,
                rank: 0,
                type_flags: 0,
                civilian: false,
                racial_leader: false,
                display_id: 0,
                ..Default::default()
            }),
        );
    }

    /// `UNIT_FIELD_BYTES_0` and `_1`, `OBJECT_FIELD_ENTRY`, a Night Elf and Cat Form.
    const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;
    const BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
    const OBJECT_FIELD_ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;
    const NIGHT_ELF: u32 = 4;
    const CAT_FORM: u32 = 1;

    /// `UnitCreatureType` on the party's tokens goes through the one resolver: a held member in Cat
    /// Form is a Beast and an unshifted one a Humanoid by race, a held pet answers its template's
    /// type, and a member the object manager does not hold answers nil, as the token resolver finds
    /// no object for it.
    #[test]
    fn party_tokens_read_the_creature_type_through_the_resolver() {
        let mut app = app();
        seed_creature_types(&mut app);
        party(&mut app, 2, true);
        let fields = |form: u32| {
            [
                &[(BYTES_0, NIGHT_ELF), (BYTES_2, form << 24)][..],
                &summon(pet(1)),
            ]
            .concat()
        };
        let druid = stream(&mut app, member(1), &fields(CAT_FORM));
        stream(&mut app, pet(1), &[(OBJECT_FIELD_ENTRY, 69)]);
        frame(&mut app);

        let creature_type =
            |app: &mut App, token: &str| text(app, &format!("UnitCreatureType('{token}')"));
        assert_eq!(creature_type(&mut app, "party1").as_deref(), Some("Beast"));
        assert_eq!(
            creature_type(&mut app, "partypet1").as_deref(),
            Some("Demon"),
            "the pet's template"
        );
        assert_eq!(
            creature_type(&mut app, "party2"),
            None,
            "a member the object manager does not hold"
        );

        set_fields(&mut app, druid, &[(BYTES_2, 0)]);
        frame(&mut app);
        assert_eq!(
            creature_type(&mut app, "party1").as_deref(),
            Some("Humanoid"),
            "out of form: the race's type"
        );
    }

    /// The raid rows read the same resolver, our own row off our descriptor.
    #[test]
    fn raid_tokens_read_the_creature_type_through_the_resolver() {
        let mut app = app();
        seed_creature_types(&mut app);
        party(&mut app, 1, true);
        app.world_mut().resource_mut::<GroupState>().apply_list(
            super::super::GROUPTYPE_RAID,
            0,
            vec![GroupMemberEntry {
                name: "M1".into(),
                guid: member(1),
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            }],
            ME,
            None,
            Some(ME),
        );
        let me = app
            .world_mut()
            .spawn((
                benilla_session::net::SelfPlayer,
                Guid(ME),
                store(&[(2, 0x19), (BYTES_0, NIGHT_ELF), (BYTES_2, CAT_FORM << 24)]),
            ))
            .id();
        // Our player is the active guid's object, looked up with the player mask (`0x4d4db0`).
        app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        app.world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        stream(
            &mut app,
            member(1),
            &[(BYTES_0, NIGHT_ELF), (BYTES_2, CAT_FORM << 24)],
        );
        frame(&mut app);

        let creature_type =
            |app: &mut App, token: &str| text(app, &format!("UnitCreatureType('{token}')"));
        assert_eq!(
            creature_type(&mut app, "raid2").as_deref(),
            Some("Beast"),
            "our own row"
        );
        assert_eq!(
            creature_type(&mut app, "raid1").as_deref(),
            Some("Beast"),
            "a held member's row"
        );
        set_fields(&mut app, me, &[(BYTES_2, 0)]);
        frame(&mut app);
        assert_eq!(
            creature_type(&mut app, "raid2").as_deref(),
            Some("Humanoid"),
            "out of form: our race's type"
        );
        // A worldport: our object goes, the active guid stays, so row 1 stays the member
        // (`0x6d9002`) and row 2, ours, reads no unit.
        app.world_mut()
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        app.world_mut().despawn(me);
        frame(&mut app);
        assert_eq!(
            creature_type(&mut app, "raid1").as_deref(),
            Some("Beast"),
            "the member keeps row 1"
        );
        assert_eq!(creature_type(&mut app, "raid2"), None, "our row, unheld");
    }
}
