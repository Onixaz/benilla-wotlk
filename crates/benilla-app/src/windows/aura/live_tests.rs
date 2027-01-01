//! The aura verbs read the tables at the call, and `UNIT_AURA` waits for the frame's unique-signal
//! flush (`0x614760`), queued by the aura handler (`0x72fde8`), the party stats handler
//! (`0x6cf808`, `0x6cf941`) and the aura vision watch (`0x727bed`).

use benilla_protocol::field::{FIELD_OBJECT_GUID, FIELD_OBJECT_TYPE};
use benilla_protocol::messages::{
    member_status, AuraRecord, AuraUpdate, GroupMemberEntry, ObjectFields, PartyMemberStatsInfo,
    RecordAura, AURA_UPDATE_FLAG_HARMFUL,
};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{TrackingSpell, UiScript};
use bevy::prelude::*;

use crate::target::Selection;
use crate::ui_host::script::live::{flush_unique_signals, with_live_world, UniqueSignals};
use crate::windows::party::GroupState;
use benilla_session::net::{
    Guid, GuidIndex, NetCommands, ObjectStore, Reputations, SelfGuid, SelfPlayer,
};

const ME: u64 = 0x10;
const MOB: u64 = 0xF130_0000_0000_0001;
const MEMBER: u64 = 0x1234;
const MEMBER_PET: u64 = 0xF140_0000_0000_0077;
const HARM: u8 = AURA_UPDATE_FLAG_HARMFUL | 1;
const FIND_MINERALS: u32 = 2580;
const DEVOTION_AURA: u32 = 465;

/// Us, a held mob and a party of one, `MEMBER`, out of range: the aura handler, the stats handler
/// and an observer recording each `UNIT_AURA` with the debuffs its handler reads.
fn app() -> App {
    let (tx, _) = crossbeam_channel::unbounded();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
        .insert_state(benilla_session::char_select::ClientState::InWorld)
        .init_resource::<Selection>()
        .init_resource::<GuidIndex>()
        .init_resource::<Reputations>()
        .init_resource::<GroupState>()
        .insert_resource(SelfGuid(Some(ME)))
        .insert_resource(NetCommands(tx))
        .add_plugins(crate::units::unit_auras::UnitAurasPlugin);
    // The group's handlers, the stats handler among them.
    crate::windows::party::net::register(&mut app);
    app.insert_non_send_resource(UiScript::new().unwrap());
    app.world_mut()
        .non_send_resource::<UiScript>()
        .run(
            r#"
            SEEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("UNIT_AURA")
            f:RegisterEvent("MINIMAP_UPDATE_TRACKING")
            f:SetScript("OnEvent", function(self, event, unit)
                if event == "UNIT_AURA" then
                    local n = 0
                    -- No catalog here, so no names: count by the spell id, the eleventh return.
                    while select(11, UnitDebuff(unit, n + 1)) do n = n + 1 end
                    table.insert(SEEN, unit .. "=" .. n)
                else
                    table.insert(SEEN, event)
                end
            end)
        "#,
        )
        .unwrap();
    spawn(&mut app, ME, 0x19, true);
    spawn(&mut app, MOB, 0x9, false);
    let member = GroupMemberEntry {
        name: "Brisca".into(),
        guid: MEMBER,
        status: member_status::ONLINE,
        flags: 0,
        roles: 0,
    };
    app.world_mut()
        .resource_mut::<GroupState>()
        .apply_list(0, 0, vec![member], ME, None, Some(ME));
    app
}

/// A held unit of typemask `ty`, ours with the player marker.
fn spawn(app: &mut App, guid: u64, ty: u32, ours: bool) {
    let fields = ObjectFields::from_pairs(&[
        (FIELD_OBJECT_TYPE, ty),
        (FIELD_OBJECT_GUID, guid as u32),
        (FIELD_OBJECT_GUID + 1, (guid >> 32) as u32),
    ]);
    let mut e = app.world_mut().spawn((ObjectStore(fields), Guid(guid)));
    if ours {
        e.insert(SelfPlayer);
    }
    let e = e.id();
    app.world_mut()
        .resource_mut::<GuidIndex>()
        .0
        .insert(guid, e);
}

fn aura(spell_id: u32, flags: u8) -> Option<AuraRecord> {
    Some(AuraRecord {
        spell_id,
        flags,
        level: 80,
        stacks: 1,
        caster: Some(MOB),
        duration_ms: None,
    })
}

fn auras(unit: u64, slots: Vec<(u8, Option<AuraRecord>)>) -> SessionEvent {
    SessionEvent::AuraUpdate(AuraUpdate {
        unit,
        all: false,
        slots,
    })
}

fn stats(guid: u64, info: PartyMemberStatsInfo) -> SessionEvent {
    SessionEvent::PartyMemberStats {
        guid,
        full: false,
        info: Box::new(info),
    }
}

/// A record block of `(slot, spell)` debuffs.
fn block(debuffs: &[(u8, u32)]) -> Option<Vec<RecordAura>> {
    Some(
        debuffs
            .iter()
            .map(|&(slot, spell_id)| RecordAura {
                slot,
                spell_id,
                flags: 0x80,
            })
            .collect(),
    )
}

fn packets(app: &mut App, events: Vec<SessionEvent>) {
    crate::net::handlers::dispatch(app.world_mut(), events);
}

fn flush(app: &mut App) {
    flush_unique_signals(app.world_mut());
}

fn seen(app: &mut App) -> Vec<String> {
    app.world_mut()
        .non_send_resource::<UiScript>()
        .eval::<Vec<String>>("local s = SEEN SEEN = {} return s")
        .unwrap()
}

/// The debuff spell ids `token` lists at the call, with the `World` lent.
fn debuffs(app: &mut App, token: &str) -> Vec<u32> {
    with_live_world(app.world_mut(), |s| s.aura_spell_ids(token, false)).expect("a VM")
}

/// The target's debuff spell ids under `filter`, read at the call.
fn filtered(app: &mut App, filter: &str) -> Vec<u32> {
    with_live_world(app.world_mut(), |s| {
        s.eval::<Vec<u32>>(&format!(
            "local t = {{}} local i = 1 while true do \
             local id = select(11, UnitDebuff('target', i, '{filter}')) \
             if not id then return t end t[#t + 1] = id i = i + 1 end"
        ))
        .unwrap()
    })
    .expect("a VM")
}

fn target(app: &mut App, guid: u64) {
    let e = app.world().resource::<GuidIndex>().0[&guid];
    let mut selection = app.world_mut().resource_mut::<Selection>();
    (selection.target, selection.guid) = (Some(e), Some(guid));
}

/// A packet's auras are read at once, before the frame's flush, with nothing fired yet.
#[test]
fn an_aura_packet_is_read_at_once_and_signalled_at_the_flush() {
    let mut app = app();
    target(&mut app, MOB);
    packets(&mut app, vec![auras(MOB, vec![(32, aura(589, HARM))])]);
    assert_eq!(debuffs(&mut app, "target"), [589]);
    assert!(seen(&mut app).is_empty(), "the handler only queues");
    assert_eq!(
        app.world().non_send_resource::<UniqueSignals>().queued(),
        [(MOB, "UNIT_AURA")]
    );
    flush(&mut app);
    assert_eq!(seen(&mut app), ["target=1"]);
    flush(&mut app);
    assert!(seen(&mut app).is_empty(), "the flush empties the queue");
}

/// Two packets for one unit in a frame signal once; the tokens are read at the flush, so a target
/// taken after the packets in the same frame hears it, and a token on no unit hears nothing.
#[test]
fn two_packets_signal_once_for_the_tokens_naming_the_unit_at_the_flush() {
    let mut app = app();
    packets(
        &mut app,
        vec![
            auras(MOB, vec![(32, aura(589, HARM))]),
            auras(MOB, vec![(33, aura(11976, HARM))]),
        ],
    );
    target(&mut app, MOB);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["target=2"]);
    // A packet that moves no slot still signals its unit (`0x72f5d0`).
    packets(&mut app, vec![auras(MOB, Vec::new())]);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["target=2"]);
}

/// Our own packet signals `"player"`, and a unit no token names is queued but heard by nobody.
#[test]
fn our_packet_signals_the_player_and_an_unnamed_unit_nobody() {
    let mut app = app();
    packets(
        &mut app,
        vec![
            auras(ME, vec![(0, aura(6788, HARM))]),
            auras(MOB, vec![(0, aura(589, HARM))]),
        ],
    );
    flush(&mut app);
    assert_eq!(seen(&mut app), ["player=1"]);
}

/// An out-of-range member's aura block moving signals its token at the flush, read off the record;
/// a stats packet that moves no aura signals nothing; the pet's block signals the pet.
#[test]
fn a_members_aura_block_signals_its_token_and_its_pets() {
    let mut app = app();
    let online = PartyMemberStatsInfo {
        status: Some(member_status::ONLINE.into()),
        pet_guid: Some(MEMBER_PET),
        auras: block(&[(0, 589), (1, 770)]),
        ..Default::default()
    };
    packets(&mut app, vec![stats(MEMBER, online)]);
    assert_eq!(debuffs(&mut app, "party1"), [589, 770]);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["party1=2"]);

    let health = PartyMemberStatsInfo {
        cur_hp: Some(7),
        ..Default::default()
    };
    packets(&mut app, vec![stats(MEMBER, health)]);
    flush(&mut app);
    assert!(seen(&mut app).is_empty(), "no aura moved");

    let pet = PartyMemberStatsInfo {
        pet_auras: block(&[(0, 11976)]),
        ..Default::default()
    };
    packets(&mut app, vec![stats(MEMBER, pet)]);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["partypet1=1"]);
}

/// The record walk stops at the first empty slot (`0x614a83`): a hole hides every aura past it.
#[test]
fn the_record_walk_ends_at_the_first_empty_slot() {
    let mut app = app();
    let online = PartyMemberStatsInfo {
        status: Some(member_status::ONLINE.into()),
        auras: block(&[(0, 589), (2, 770)]),
        ..Default::default()
    };
    packets(&mut app, vec![stats(MEMBER, online)]);
    assert_eq!(debuffs(&mut app, "party1"), [589]);
    let fill = PartyMemberStatsInfo {
        auras: block(&[(1, 11976)]),
        ..Default::default()
    };
    packets(&mut app, vec![stats(MEMBER, fill)]);
    assert_eq!(debuffs(&mut app, "party1"), [589, 11976, 770]);
}

/// A book knowing Find Minerals, with its icon.
fn knows_find_minerals(app: &mut App) {
    app.insert_resource(crate::windows::spellbook::SpellBook::with_tracking(vec![
        TrackingSpell {
            spell_id: FIND_MINERALS,
            name: "Find Minerals".into(),
            icon: Some("Interface\\Icons\\Spell_Nature_Earthquake".into()),
            active_icon: None,
        },
    ]));
}

/// Devotion Aura on the stance bar.
fn devotion_on_the_stance_bar(app: &mut App) {
    use crate::windows::action::usable_cache::{SpellUsable, Usable, UsableCaches};
    let mut caches = UsableCaches::default();
    caches.stances.push(SpellUsable {
        spell: DEVOTION_AURA,
        usable: Usable::default(),
    });
    app.insert_resource(caches);
    app.world_mut()
        .non_send_resource::<UiScript>()
        .run(
            r#"local f = CreateFrame("Frame") f:RegisterEvent("UPDATE_SHAPESHIFT_FORM")
                f:SetScript("OnEvent", function(self, event) table.insert(SEEN, event) end)"#,
        )
        .unwrap();
}

/// The engine's tracking global (`0xbeba68`).
fn tracking(app: &mut App) -> u32 {
    app.world()
        .resource::<crate::units::unit_auras::TrackingSpell>()
        .0
}

/// A tracking aura's add sets the tracking spell in the handler and its removal clears it, each
/// queueing `MINIMAP_UPDATE_TRACKING` for the flush ahead of the packet's `UNIT_AURA`.
#[test]
fn a_tracking_aura_sets_and_clears_the_tracking_spell() {
    let mut app = app();
    knows_find_minerals(&mut app);
    packets(&mut app, vec![auras(ME, vec![(5, aura(FIND_MINERALS, 1))])]);
    assert_eq!(tracking(&mut app), FIND_MINERALS);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["MINIMAP_UPDATE_TRACKING", "player=0"]);
    packets(&mut app, vec![auras(ME, vec![(5, None)])]);
    assert_eq!(tracking(&mut app), 0);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["MINIMAP_UPDATE_TRACKING", "player=0"]);
}

/// A stance-bar aura with no shapeshift effect, a paladin's aura, moves no form byte: its add and
/// removal on us fire `UPDATE_SHAPESHIFT_FORM` in the handler's turn (`0x727835`, `0x722144`); an
/// aura off the stance bar fires nothing.
#[test]
fn a_stance_aura_signals_the_form_where_it_is_added_and_removed() {
    let mut app = app();
    devotion_on_the_stance_bar(&mut app);
    packets(&mut app, vec![auras(ME, vec![(3, aura(DEVOTION_AURA, 1))])]);
    assert_eq!(
        seen(&mut app),
        ["UPDATE_SHAPESHIFT_FORM"],
        "before the flush"
    );
    flush(&mut app);
    assert_eq!(seen(&mut app), ["player=0"]);
    packets(&mut app, vec![auras(ME, vec![(3, None)])]);
    assert_eq!(seen(&mut app), ["UPDATE_SHAPESHIFT_FORM"]);
    flush(&mut app);
    let _ = seen(&mut app);
    packets(&mut app, vec![auras(ME, vec![(4, aura(6673, 1))])]);
    assert!(seen(&mut app).is_empty(), "off the stance bar");
}

/// An `ALL` packet that drops our tracking and stance auras runs the removal's core alone
/// (`0x72f803`): no bar update, the tracking spell kept and no form signalled, where a single
/// update's removal does all three (`0x7220ff`, `0x722113`, `0x722144`).
#[test]
fn only_a_single_update_runs_a_tracking_or_stance_auras_removal() {
    for all in [false, true] {
        let mut app = app();
        knows_find_minerals(&mut app);
        devotion_on_the_stance_bar(&mut app);
        let mut bar = crate::windows::action::ActionSlots::default();
        bar.buttons.insert(
            0,
            benilla_protocol::messages::ActionButton {
                slot: 0,
                action: DEVOTION_AURA,
                kind: benilla_protocol::messages::ACTION_KIND_SPELL,
            },
        );
        app.insert_resource(bar);
        app.world_mut()
            .non_send_resource::<UiScript>()
            .run(
                r#"local f = CreateFrame("Frame") f:RegisterEvent("ACTIONBAR_SLOT_CHANGED")
                    f:SetScript("OnEvent", function(self, event) table.insert(SEEN, event) end)"#,
            )
            .unwrap();
        packets(
            &mut app,
            vec![auras(
                ME,
                vec![(3, aura(DEVOTION_AURA, 1)), (5, aura(FIND_MINERALS, 1))],
            )],
        );
        flush(&mut app);
        let _ = seen(&mut app);
        let drop = if all {
            SessionEvent::AuraUpdate(AuraUpdate {
                unit: ME,
                all,
                slots: Vec::new(),
            })
        } else {
            auras(ME, vec![(3, None), (5, None)])
        };
        packets(&mut app, vec![drop]);
        let (kept, at_once, at_flush): (u32, &[&str], &[&str]) = if all {
            (FIND_MINERALS, &[], &["player=0"])
        } else {
            (
                0,
                &["ACTIONBAR_SLOT_CHANGED", "UPDATE_SHAPESHIFT_FORM"],
                &["MINIMAP_UPDATE_TRACKING", "player=0"],
            )
        };
        assert_eq!(tracking(&mut app), kept, "ALL: {all}");
        assert_eq!(seen(&mut app), at_once, "ALL: {all}");
        flush(&mut app);
        assert_eq!(seen(&mut app), at_flush, "ALL: {all}");
    }
}

/// An `ALL` packet's live tracking aura sets the spell, over another one too (`0x72f9b5`), and
/// signals no form.
#[test]
fn an_all_packets_live_tracking_aura_sets_the_tracking_spell() {
    let mut app = app();
    knows_find_minerals(&mut app);
    devotion_on_the_stance_bar(&mut app);
    app.world_mut()
        .resource_mut::<crate::units::unit_auras::TrackingSpell>()
        .0 = 1;
    packets(
        &mut app,
        vec![SessionEvent::AuraUpdate(AuraUpdate {
            unit: ME,
            all: true,
            slots: vec![(3, aura(DEVOTION_AURA, 1)), (5, aura(FIND_MINERALS, 1))],
        })],
    );
    assert_eq!(tracking(&mut app), FIND_MINERALS);
    assert!(
        seen(&mut app).is_empty(),
        "an ALL packet adds through no add site"
    );
    flush(&mut app);
    assert_eq!(seen(&mut app), ["MINIMAP_UPDATE_TRACKING", "player=0"]);
}

/// An `ALL` packet's record with no effect bit runs neither the bar update nor the tracking set
/// (`0x72f8fc`).
#[test]
fn an_all_packets_record_with_no_effect_sets_nothing() {
    let mut app = app();
    knows_find_minerals(&mut app);
    let record = aura(FIND_MINERALS, 1).map(|r| benilla_protocol::messages::AuraRecord {
        flags: r.flags & !7,
        ..r
    });
    packets(
        &mut app,
        vec![SessionEvent::AuraUpdate(AuraUpdate {
            unit: ME,
            all: true,
            slots: vec![(5, record)],
        })],
    );
    assert_eq!(tracking(&mut app), 0);
    flush(&mut app);
    assert_eq!(seen(&mut app), ["player=0"]);
}

/// The tracking spell is the engine's: an aura packet before any UI stands sets it, and a new UI,
/// a login's or a reload's, reads it at the call (`0xbeba68`).
#[test]
fn the_tracking_spell_outlives_the_ui_and_a_new_one_reads_it() {
    let mut app = app();
    knows_find_minerals(&mut app);
    app.world_mut().remove_non_send_resource::<UiScript>();
    packets(&mut app, vec![auras(ME, vec![(5, aura(FIND_MINERALS, 1))])]);
    assert_eq!(tracking(&mut app), FIND_MINERALS);
    app.insert_non_send_resource(UiScript::new().unwrap());
    let texture = with_live_world(app.world_mut(), |s| {
        s.eval::<String>("return GetTrackingTexture()").unwrap()
    });
    assert_eq!(
        texture.as_deref(),
        Some("Interface\\Icons\\Spell_Nature_Earthquake")
    );
    assert_eq!(
        with_live_world(app.world_mut(), |s| s.tracking_spell()),
        Some(FIND_MINERALS)
    );
}

/// A `RAID` debuff read lists what the book update registered the dispel types for, read through
/// the live view: a Magic debuff for Dispel Magic, not a poison, from the unit's next packet on
/// (`0x72f71e`); an unlearn keeps the type, as 12340 only appends at learn (`0x542170`), until the
/// clear at our object's init (`0x6e7f9d`).
#[test]
fn a_raid_debuff_read_follows_the_dispel_types_the_book_registered() {
    let Some(spells) = crate::windows::action::real_spells() else {
        return;
    };
    const DISPEL_MAGIC: u32 = 527;
    const FROSTBOLT: u32 = 42842;
    const DEADLY_POISON: u32 = 57970;
    let mut app = app();
    let update = |app: &mut App, known: &[u32]| {
        let known: std::collections::BTreeSet<u32> = known.iter().copied().collect();
        let spells = app
            .world()
            .resource::<crate::windows::action::Spells>()
            .clone();
        let mut book = app
            .world_mut()
            .remove_resource::<crate::windows::spellbook::SpellBook>()
            .unwrap_or_default();
        book.update(
            &crate::windows::spellbook::BookInputs {
                known: &known,
                spells: Some(&spells),
                summons: &Default::default(),
                skill_lines: None,
            },
            &mut Default::default(),
            &mut Default::default(),
            false,
        );
        app.insert_resource(book);
        app.world_mut()
            .resource_mut::<crate::windows::action::PlayerActions>()
            .spells = known;
    };
    app.insert_resource(spells)
        .init_resource::<crate::windows::action::PlayerActions>();
    target(&mut app, MOB);
    packets(
        &mut app,
        vec![auras(
            MOB,
            vec![(1, aura(FROSTBOLT, HARM)), (2, aura(DEADLY_POISON, HARM))],
        )],
    );
    let raid = |app: &mut App| filtered(app, "RAID");
    let apply = |app: &mut App| {
        packets(
            app,
            vec![auras(
                MOB,
                vec![(1, aura(FROSTBOLT, HARM)), (2, aura(DEADLY_POISON, HARM))],
            )],
        )
    };
    // Display order, as the index rebuild sorts them (`0x72c510`).
    assert_eq!(debuffs(&mut app, "target"), [DEADLY_POISON, FROSTBOLT]);
    assert!(
        raid(&mut app).is_empty(),
        "nothing registered, nothing listed"
    );
    update(&mut app, &[DISPEL_MAGIC]);
    assert!(raid(&mut app).is_empty(), "the lists wait for a packet");
    apply(&mut app);
    assert_eq!(raid(&mut app), [FROSTBOLT], "Magic, not the poison");
    update(&mut app, &[]);
    packets(&mut app, vec![auras(MOB, vec![(1, None)])]);
    assert!(raid(&mut app).is_empty());
    apply(&mut app);
    assert_eq!(raid(&mut app), [FROSTBOLT], "an unlearn keeps the type");
    app.world_mut()
        .resource_mut::<crate::windows::spellbook::SpellBook>()
        .clear_registered();
    update(&mut app, &[]);
    packets(&mut app, vec![auras(MOB, vec![(1, None)])]);
    assert!(raid(&mut app).is_empty());
    apply(&mut app);
    assert!(raid(&mut app).is_empty(), "the init's clear drops it");
}

/// A unit of `guid` with `fields` over its type and guid, to cast auras.
fn caster(app: &mut App, guid: u64, fields: &[(u16, u64)], entry: u32) {
    use benilla_protocol::field::FIELD_OBJECT_ENTRY;
    let mut pairs = vec![
        (FIELD_OBJECT_TYPE, 0x9),
        (FIELD_OBJECT_GUID, guid as u32),
        (FIELD_OBJECT_GUID + 1, (guid >> 32) as u32),
        (FIELD_OBJECT_ENTRY, entry),
    ];
    for &(at, value) in fields {
        pairs.extend([(at, value as u32), (at + 1, (value >> 32) as u32)]);
    }
    let e = app
        .world_mut()
        .spawn((ObjectStore(ObjectFields::from_pairs(&pairs)), Guid(guid)))
        .id();
    app.world_mut()
        .resource_mut::<GuidIndex>()
        .0
        .insert(guid, e);
}

/// Rows `1..=99`, each an aura spell of dispel type 1, but `rows`' own.
fn catalog(app: &mut App, rows: &[(u32, [u32; 3], i32)]) {
    let displays = (1..100).map(|id| {
        let row = rows.iter().find(|r| r.0 == id);
        let display = benilla_formats::SpellDisplay {
            id,
            dispel: 1,
            effects: row.map_or([6, 0, 0], |r| r.1),
            effect_misc_value: [row.map_or(0, |r| r.2), 0, 0],
            ..Default::default()
        };
        (id, display)
    });
    app.insert_resource(crate::windows::action::Spells {
        catalog: benilla_formats::SpellCatalog::from_displays(displays.collect()),
        ..crate::windows::action::Spells::empty_for_tests()
    });
}

fn knows(app: &mut App, spells: &[u32]) {
    app.insert_resource(crate::windows::action::PlayerActions {
        spells: spells.iter().copied().collect(),
        ..Default::default()
    });
}

/// Applies `spell` cast by `by` on the mob, in its own packet and the next free slot.
fn cast(app: &mut App, slot: u8, spell: u32, by: u64) {
    let record = aura(spell, HARM).map(|r| AuraRecord {
        caster: Some(by),
        ..r
    });
    packets(app, vec![auras(MOB, vec![(slot, record)])]);
}

/// Ours go right after the last of ours, ahead of everything; one we could apply after the last
/// that is ours or applicable; any other at the end (`0x727c00`). The `RAID` list orders alike.
#[test]
fn the_list_holds_ours_first_then_those_we_could_apply() {
    let mut app = app();
    target(&mut app, MOB);
    catalog(&mut app, &[(7, [2, 0, 0], 0)]);
    knows(&mut app, &[2, 7]);
    let mut pet = crate::windows::pet::PetBar::default();
    pet.spells.spells = vec![benilla_protocol::messages::PetActionEntry { packed: 5 }];
    app.insert_resource(pet);
    let mut book = crate::windows::spellbook::SpellBook::default();
    book.dispel_types = vec![1];
    app.insert_resource(book);
    cast(&mut app, 0, 1, MOB);
    cast(&mut app, 1, 2, MOB); // a spell we know
    assert_eq!(debuffs(&mut app, "target"), [2, 1]);
    cast(&mut app, 2, 3, MOB);
    cast(&mut app, 3, 4, ME);
    assert_eq!(debuffs(&mut app, "target"), [4, 2, 1, 3]);
    cast(&mut app, 4, 5, MOB); // a spell our pet knows
    cast(&mut app, 5, 6, ME);
    cast(&mut app, 6, 7, MOB); // known, with no aura effect
    assert_eq!(debuffs(&mut app, "target"), [4, 6, 2, 5, 1, 3, 7]);
    assert_eq!(filtered(&mut app, "RAID"), [4, 6, 2, 5, 1, 3, 7]);
}

/// Auras no read came between list as one batch, highest slot first (`0x72c9d4`-`0x72c9e0`,
/// `0x72c6e9`); read after each packet, the same ones list as they came.
#[test]
fn auras_that_came_before_the_first_read_list_highest_slot_first() {
    let mut app = app();
    target(&mut app, MOB);
    for slot in 0..3u8 {
        cast(&mut app, slot, u32::from(slot) + 1, MOB);
    }
    assert_eq!(debuffs(&mut app, "target"), [3, 2, 1]);
    for slot in 3..5u8 {
        cast(&mut app, slot, u32::from(slot) + 1, MOB);
        debuffs(&mut app, "target");
    }
    assert_eq!(debuffs(&mut app, "target"), [3, 2, 1, 4, 5]);
}

/// The caster is read at the rebuild: one that comes into view after its aura's packet and before
/// the first read ranks as ours, one that comes after the read leaves the order alone.
#[test]
fn a_caster_that_arrives_before_the_first_read_ranks_its_aura() {
    use benilla_protocol::field::FIELD_UNIT_SUMMON;
    const FIRST: u64 = 0x2001;
    const LATE: u64 = 0x2002;
    let mut app = app();
    target(&mut app, MOB);
    cast(&mut app, 0, 1, FIRST);
    cast(&mut app, 1, 2, MOB);
    cast(&mut app, 2, 3, LATE);
    caster(&mut app, FIRST, &[(FIELD_UNIT_SUMMON, ME)], 0);
    assert_eq!(debuffs(&mut app, "target"), [1, 3, 2]);
    caster(&mut app, LATE, &[(FIELD_UNIT_SUMMON, ME)], 0);
    assert_eq!(debuffs(&mut app, "target"), [1, 3, 2]);
}

/// An aura that joins the `RAID` list late goes where that list's own content puts it.
#[test]
fn an_aura_that_joins_the_raid_list_late_is_placed_by_that_list() {
    let mut app = app();
    target(&mut app, MOB);
    catalog(&mut app, &[]);
    app.init_resource::<crate::windows::spellbook::SpellBook>();
    cast(&mut app, 0, 1, MOB);
    assert_eq!(debuffs(&mut app, "target"), [1]);
    cast(&mut app, 1, 2, MOB);
    assert_eq!(debuffs(&mut app, "target"), [1, 2]);
    app.world_mut()
        .resource_mut::<crate::windows::spellbook::SpellBook>()
        .dispel_types = vec![1];
    cast(&mut app, 2, 3, ME);
    assert_eq!(debuffs(&mut app, "target"), [3, 1, 2]);
    assert_eq!(filtered(&mut app, "RAID"), [3, 2, 1]);
}

/// `PLAYER` keeps the casts of a unit tied to us too (`0x53bd70`, from `0x72cac0`), and a roster
/// record's walk does not know it (`0x614a6a`-`0x614b3f`).
#[test]
fn the_player_filter_keeps_our_pets_auras_and_skips_a_roster_record() {
    use benilla_protocol::field::FIELD_UNIT_SUMMON;
    const PET: u64 = 0x2001;
    let mut app = app();
    target(&mut app, MOB);
    caster(&mut app, PET, &[(FIELD_UNIT_SUMMON, ME)], 0);
    cast(&mut app, 0, 1, MOB);
    cast(&mut app, 1, 2, PET);
    cast(&mut app, 2, 3, ME);
    assert_eq!(filtered(&mut app, "PLAYER"), [3, 2]);
    let online = PartyMemberStatsInfo {
        status: Some(member_status::ONLINE.into()),
        auras: block(&[(0, 589), (1, 770)]),
        ..Default::default()
    };
    packets(&mut app, vec![stats(MEMBER, online)]);
    let second = with_live_world(app.world_mut(), |s| {
        s.eval::<u32>("return (select(11, UnitDebuff('party1', 2, 'PLAYER')))")
            .unwrap()
    });
    assert_eq!(second, Some(770));
}

/// Ours is also the cast of a unit that charms or summons us, or whose charmer, else creator, is
/// us (`0x53bd70`).
#[test]
fn an_aura_of_a_unit_tied_to_us_lists_as_ours() {
    use benilla_protocol::field::{
        FIELD_UNIT_CHARM, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_CREATEDBY, FIELD_UNIT_SUMMON,
    };
    let mut app = app();
    target(&mut app, MOB);
    let ties: [&[(u16, u64)]; 5] = [
        &[(FIELD_UNIT_CHARM, ME)],
        &[(FIELD_UNIT_SUMMON, ME)],
        &[(FIELD_UNIT_CHARMEDBY, ME)],
        &[(FIELD_UNIT_CREATEDBY, ME)],
        // A charmer other than us hides the creator.
        &[(FIELD_UNIT_CHARMEDBY, MEMBER), (FIELD_UNIT_CREATEDBY, ME)],
    ];
    cast(&mut app, 0, 1, MOB);
    for (slot, tie) in (1u8..).zip(ties) {
        let guid = 0x2000 + u64::from(slot);
        caster(&mut app, guid, tie, 0);
        cast(&mut app, slot, u32::from(slot) + 1, guid);
    }
    assert_eq!(debuffs(&mut app, "target"), [5, 4, 3, 2, 6, 1]);
}

/// A controlled creature of a kind our spells summon casts an aura we could apply (`0x53d750`),
/// once its creature record is held (`0x53d830`).
#[test]
fn an_aura_of_a_controlled_creature_we_could_summon_lists_before_strangers() {
    use benilla_protocol::field::FIELD_UNIT_CREATEDBY;
    const SUMMON: u32 = 8;
    let mut app = app();
    target(&mut app, MOB);
    catalog(&mut app, &[(SUMMON, [28, 0, 0], 510)]);
    let known = std::collections::BTreeSet::from([SUMMON]);
    let mut book = crate::windows::spellbook::SpellBook::default();
    let spells = app
        .world()
        .resource::<crate::windows::action::Spells>()
        .clone();
    book.update(
        &crate::windows::spellbook::BookInputs {
            known: &known,
            spells: Some(&spells),
            summons: &Default::default(),
            skill_lines: None,
        },
        &mut Default::default(),
        &mut Default::default(),
        false,
    );
    app.insert_resource(book);
    const THEIRS: u64 = 0x2001;
    const LOOSE: u64 = 0x2002;
    caster(&mut app, THEIRS, &[(FIELD_UNIT_CREATEDBY, MEMBER)], 510);
    caster(&mut app, LOOSE, &[], 510);
    cast(&mut app, 0, 1, MOB);
    cast(&mut app, 1, 2, LOOSE);
    cast(&mut app, 2, 3, THEIRS);
    cast(&mut app, 3, 4, MOB);
    assert_eq!(debuffs(&mut app, "target"), [4, 3, 2, 1], "no record");
    let mut names = crate::units::names::NameCache::default();
    names.insert_creature(510, Some(crate::units::names::CreatureRecord::default()));
    app.insert_resource(names);
    packets(&mut app, vec![auras(MOB, vec![(2, None)])]);
    assert_eq!(debuffs(&mut app, "target"), [4, 2, 1]);
    cast(&mut app, 2, 3, THEIRS);
    assert_eq!(debuffs(&mut app, "target"), [3, 4, 2, 1]);
}
