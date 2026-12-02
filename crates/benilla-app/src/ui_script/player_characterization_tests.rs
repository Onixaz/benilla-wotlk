//! Characterization of the player-side unit state (#1289): the combo points, far sight, languages,
//! macro conditions and name records, each verb read at the call and each event fired from its
//! handler at 12340's step, through whole frames with the stock UI.

use benilla_protocol::field::{
    FIELD_PLAYER_FARSIGHT, FIELD_PLAYER_FLAGS, FIELD_PLAYER_SKILL_INFO_1_1, FIELD_UNIT_BYTES_0,
    FIELD_UNIT_FLAGS_2, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH, FIELD_UNIT_MOUNTDISPLAYID,
    FIELD_UNIT_SUMMON,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, self_values, Rig, Seen, ME, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

/// The pet the pet scenarios hold.
const PET: u64 = 0xF140_0000_0100_0001;
/// A held creature our combo points sit on.
const MOB: u64 = 0xF130_0000_0900_0001;
/// A held stranger whose name is asked.
const STRANGER: u64 = 0x42;

/// A human rogue: `UNIT_FIELD_BYTES_0` race 1, class 4, power 3.
const HUMAN_ROGUE: (u16, u32) = (FIELD_UNIT_BYTES_0, 1 | 4 << 8 | 3 << 24);

/// Run `chunk` with the `World` lent, as a click's script call, and answer what it returns.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// What the observer logged inside the last call, as `Seen` lines.
fn logged(rig: &mut Rig) -> Vec<Seen> {
    let lines: Vec<String> = rig
        .app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .eval("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
        .unwrap();
    lines.iter().map(|l| Seen::parse(l)).collect()
}

/// A unit's create in view of our body.
fn create(
    guid: u64,
    kind: EntityKind,
    object_type: ObjectType,
    extra: &[(u16, u32)],
) -> SessionEvent {
    let mut pairs = vec![(FIELD_UNIT_HEALTH, 500), (FIELD_UNIT_MAXHEALTH, 500)];
    pairs.extend_from_slice(extra);
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&pairs).into_created(object_type),
    }
}

/// Our selection set to `guid`, as the targeting verbs leave it.
fn select(rig: &mut Rig, guid: u64) {
    let world = rig.app.world_mut();
    let entity = world
        .resource::<crate::net::GuidIndex>()
        .0
        .get(&guid)
        .copied();
    let mut selection = world.resource_mut::<crate::target::Selection>();
    selection.guid = Some(guid);
    selection.target = entity;
}

/// A human rogue in the world with a creature held and selected.
fn rogue_on_a_mob() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER, HUMAN_ROGUE])?;
    rig.packets(
        vec![create(MOB, EntityKind::Unit, ObjectType::Unit, &[])],
        2,
    );
    select(&mut rig, MOB);
    rig.take();
    Some(rig)
}

fn combo(target: u64, points: u8) -> SessionEvent {
    SessionEvent::ComboPoints { target, points }
}

/// Our combo packet banks the points, then signals `UNIT_COMBO_POINTS` to every token naming us
/// (`0x519780`: the bank, `0x5197a2`, `0x5197bb`), changed or not; `GetComboPoints` reads the bank
/// at the event. In one frame with the control update the two fire in wire order, each way.
#[test]
fn our_combo_packet_signals_our_tokens_at_its_step() {
    let Some(mut rig) = rogue_on_a_mob() else {
        return;
    };
    let events = &["UNIT_COMBO_POINTS", "PLAYER_CONTROL_LOST"];
    let verbs = &["combo"];
    let control = SessionEvent::ClientControl {
        mover: ME,
        allow_move: false,
    };
    let seen = rig.packets(vec![combo(MOB, 2), combo(MOB, 2)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "UNIT_COMBO_POINTS player | combo=2",
            "UNIT_COMBO_POINTS player | combo=2"
        ],
        "every packet signals, an unchanged bank too"
    );
    let seen = rig.packets(vec![combo(MOB, 3), control.clone()], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "UNIT_COMBO_POINTS player | combo=3",
            "PLAYER_CONTROL_LOST | combo=3"
        ]
    );
    let seen = rig.packets(
        vec![
            SessionEvent::ClientControl {
                mover: ME,
                allow_move: true,
            },
            control,
            combo(MOB, 4),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "PLAYER_CONTROL_LOST | combo=3",
            "UNIT_COMBO_POINTS player | combo=4"
        ],
        "the control update's handler reads the bank before the combo packet"
    );
}

/// With ourselves selected, the signal names both our tokens, `player` then `target` (`0x60bf1f`,
/// in the fan-out's order); a bank on another unit reads 0.
#[test]
fn a_combo_signal_names_every_token_on_our_unit() {
    let Some(mut rig) = rogue_on_a_mob() else {
        return;
    };
    select(&mut rig, ME);
    let seen = rig.packets(vec![combo(MOB, 1)], 2);
    assert_eq!(
        pin(&seen, &["UNIT_COMBO_POINTS"], &["combo"]),
        [
            "UNIT_COMBO_POINTS player | combo=0",
            "UNIT_COMBO_POINTS target | combo=0"
        ]
    );
}

/// The pet's packet is kept for the pet info's pet (`0x5d36ea`): the bank, `UNIT_COMBO_POINTS` to
/// the pet's tokens (`0x5d34fb`), then `PET_BAR_UPDATE_USABLE` (`0x5d3507`). A pet no token names
/// fires the bar's event alone.
#[test]
fn the_pet_combo_packet_signals_the_pet_then_the_bar() {
    let Some(mut rig) = rogue_on_a_mob() else {
        return;
    };
    let events = &["UNIT_COMBO_POINTS", "PET_BAR_UPDATE_USABLE"];
    let verbs = &["petcombo"];
    let bar = |pet: u64| {
        SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
            pet_guid: pet,
            ..Default::default()
        }))
    };
    let pet_combo = |points: u8| SessionEvent::PetComboPoints {
        pet: PET,
        target: MOB,
        points,
    };
    // The bar's pet with no summon field: no `pet` token names it.
    rig.packets(vec![bar(PET)], 2);
    let seen = rig.packets(vec![pet_combo(2)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        ["PET_BAR_UPDATE_USABLE | petcombo=0"],
        "no token names the pet info's pet, and the pet token naming nobody is not it (`0x61173b`)"
    );
    rig.packets(
        vec![
            create(PET, EntityKind::Unit, ObjectType::Unit, &[]),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
        ],
        2,
    );
    let seen = rig.packets(vec![pet_combo(3)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "UNIT_COMBO_POINTS pet | petcombo=3",
            "PET_BAR_UPDATE_USABLE | petcombo=3"
        ]
    );
    // Another pet's packet is dropped (`0x5d36ec`).
    let seen = rig.packets(
        vec![SessionEvent::PetComboPoints {
            pet: PET + 1,
            target: MOB,
            points: 5,
        }],
        2,
    );
    assert!(pin(&seen, events, verbs).is_empty());
}

fn farsight(guid: u64) -> SessionEvent {
    self_values(&[
        (FIELD_PLAYER_FARSIGHT, guid as u32),
        (FIELD_PLAYER_FARSIGHT + 1, (guid >> 32) as u32),
    ])
}

/// Our `PLAYER_FARSIGHT` watch fires `PLAYER_FARSIGHT_FOCUS_CHANGED` inside the values update
/// (`0x6e5056`) on every move, the subject held or not, in wire order with the packets around it.
#[test]
fn far_sight_fires_from_the_values_update_in_wire_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["PLAYER_FARSIGHT_FOCUS_CHANGED", "PLAYER_CONTROL_LOST"];
    let control = |allow_move| SessionEvent::ClientControl {
        mover: ME,
        allow_move,
    };
    let seen = rig.packets(vec![farsight(MOB), control(false)], 2);
    assert_eq!(
        pin(&seen, events, &[]),
        ["PLAYER_FARSIGHT_FOCUS_CHANGED", "PLAYER_CONTROL_LOST"]
    );
    let seen = rig.packets(vec![control(true), control(false), farsight(0)], 2);
    assert_eq!(
        pin(&seen, events, &[]),
        ["PLAYER_CONTROL_LOST", "PLAYER_FARSIGHT_FOCUS_CHANGED"],
        "cleared, behind the control update"
    );
}

/// At or below 0 health the far-sight watch runs the active-player refresh after its event
/// (`0x6e5064` -> `0x520f70`), so `PLAYER_DEAD` follows `PLAYER_FARSIGHT_FOCUS_CHANGED`.
#[test]
fn far_sight_on_a_dead_body_refreshes_it_after_the_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)])], 2);
    let seen = rig.packets(vec![farsight(MOB)], 2);
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_FARSIGHT_FOCUS_CHANGED", "PLAYER_DEAD"],
            &[]
        ),
        ["PLAYER_FARSIGHT_FOCUS_CHANGED", "PLAYER_DEAD"]
    );
}

/// `Language: Common` (spell 668) and its skill line 98.
const LANGUAGE_COMMON: u32 = 668;
const SKILL_COMMON: u32 = 98;

/// A learned language spell signals `LANGUAGE_LIST_CHANGED` from the learn registrar
/// (`0x5420ec`), and the language verbs read the list at that event (`0x500760`, `0x500810`); the
/// default language is our race's at the call (`0x500910`).
#[test]
fn a_learned_language_signals_with_the_list_read_at_the_event() {
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        HUMAN_ROGUE,
        (FIELD_PLAYER_SKILL_INFO_1_1, SKILL_COMMON),
        (FIELD_PLAYER_SKILL_INFO_1_1 + 1, 300 | 300 << 16),
    ]) else {
        return;
    };
    let verbs = &["nlang", "lang1", "deflang"];
    let before = rig.live_now().line(verbs);
    let seen = rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: LANGUAGE_COMMON,
        }],
        2,
    );
    assert_eq!(before, "NOW | nlang=0 lang1=nil deflang=Common");
    assert_eq!(
        pin(&seen, &["LANGUAGE_LIST_CHANGED"], verbs),
        ["LANGUAGE_LIST_CHANGED | nlang=1 lang1=Common deflang=Common"]
    );
}

/// `SMSG_SUPERCEDED_SPELL` runs the registrar on the new spell through the pair (`0x6e7e53` ->
/// `0x542ec6`); our player's add after it skips the registrar (`0x6e7e92`, `0x6e7b3a`), so a new
/// rank that declares a language signals once.
#[test]
fn a_superceding_language_signals_once_from_the_pair() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, HUMAN_ROGUE]) else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::SpellSuperceded {
            old_spell_id: 133,
            new_spell_id: LANGUAGE_COMMON,
        }],
        2,
    );
    assert_eq!(
        pin(&seen, &["LANGUAGE_LIST_CHANGED"], &[]),
        ["LANGUAGE_LIST_CHANGED"]
    );
}

/// Before our object exists the pair's registrar still runs ahead of the stream check
/// (`0x6e7e53` -> `0x542ec6`), so the language signals once there; the buffer's old entry is
/// renamed (`0x6e7ed1`), and our create's init signals again as it replays the new spell
/// (`0x6e7fc5`). The language verb answers nothing at the first (`0x500788`) and reads our object
/// at the second: the create links it before its init runs (`0x4d7137`).
#[test]
fn a_supercede_before_our_object_signals_and_renames_the_buffer() {
    let book = SessionEvent::SpellBook {
        spell_ids: vec![133],
        cooldowns: Vec::new(),
    };
    let supercede = SessionEvent::SpellSuperceded {
        old_spell_id: 133,
        new_spell_id: LANGUAGE_COMMON,
    };
    let Some(mut rig) = Rig::login_after(vec![book, supercede], &[OBJECT_TYPE_PLAYER, HUMAN_ROGUE])
    else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["LANGUAGE_LIST_CHANGED"], &["nlang"]),
        [
            "LANGUAGE_LIST_CHANGED | nlang=nil",
            "LANGUAGE_LIST_CHANGED | nlang=0",
        ]
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::ui_companion::KnownSpellBuffer>()
            .0,
        [LANGUAGE_COMMON]
    );
}

/// Before our object exists the pair still runs whole (`0x6e7e53` -> `0x542eb0`): the removal's
/// book update (`0x5401b8`), then, with notify set, the registrar's book update and tab flash
/// (`0x542cbf` -> `0x542cd4`, `0x542d16`), all ahead of our create's own update (`0x6e7fdb`). The
/// registrar's learn line (`0x54284e`) is queued while the UI is outside the world (`0x509f48`).
#[test]
fn a_supercede_before_our_object_updates_the_book_from_the_pair() {
    let book = SessionEvent::SpellBook {
        spell_ids: vec![133],
        cooldowns: Vec::new(),
    };
    let supercede = SessionEvent::SpellSuperceded {
        old_spell_id: 133,
        new_spell_id: 143,
    };
    let Some(mut rig) = Rig::login_after(vec![book, supercede], &[OBJECT_TYPE_PLAYER, HUMAN_ROGUE])
    else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "SPELLS_CHANGED",
                "LEARNED_SPELL_IN_TAB",
                "PLAYER_ENTERING_WORLD"
            ],
            &[]
        ),
        [
            "SPELLS_CHANGED",
            "SPELLS_CHANGED",
            "LEARNED_SPELL_IN_TAB 1",
            "SPELLS_CHANGED",
            "PLAYER_ENTERING_WORLD",
        ]
    );
}

/// Before our object's init the book holds only what the registrar filed since the world entry's
/// clear (`0x53f26e`), not the initial set, which only fills the buffer (`0x6df0c0`): the pair's
/// removal finds nothing (`0x5401b8`), and with no object the registrar files the new rank in the
/// line-0 tab (`0x542b3a`), so the book its update publishes is that one spell in one tab, and
/// `LEARNED_SPELL_IN_TAB` names that tab (`0x542d16`); the tutorial after it has no bank before
/// the world entry (`0x53084a`). Our create's init then rebuilds the whole book from the buffer
/// (`0x6e7fdb`).
#[test]
fn a_supercede_before_our_object_files_only_its_rank_in_the_line_0_tab() {
    let book = SessionEvent::SpellBook {
        spell_ids: vec![133, 168, 6603, 1752],
        cooldowns: Vec::new(),
    };
    let supercede = SessionEvent::SpellSuperceded {
        old_spell_id: 133,
        new_spell_id: 143,
    };
    let Some(mut rig) = Rig::login_after(vec![book, supercede], &[OBJECT_TYPE_PLAYER, HUMAN_ROGUE])
    else {
        return;
    };
    let seen = rig.take();
    let lines = pin(
        &seen,
        &[
            "SPELLS_CHANGED",
            "LEARNED_SPELL_IN_TAB",
            "TUTORIAL_TRIGGER",
            "PLAYER_ENTERING_WORLD",
        ],
        &["tabs", "book1", "book2"],
    );
    assert_eq!(
        lines[..3],
        [
            "SPELLS_CHANGED | tabs=0 book1=nil book2=nil",
            "SPELLS_CHANGED | tabs=1 book1=Fireball book2=nil",
            "LEARNED_SPELL_IN_TAB 1 | tabs=1 book1=Fireball book2=nil",
        ],
        "{lines:#?}"
    );
    // The init's update publishes the buffer: the renamed rank and the rest of the initial set.
    assert!(
        lines[3].starts_with("SPELLS_CHANGED | tabs=") && !lines[3].contains("tabs=1 "),
        "{lines:#?}"
    );
}

/// With our object the pair's removal updates the book without the old rank (`0x5401b8`; a rogue's
/// Fireball folds into General beside Auto Attack), then the
/// registrar's notify leg updates it with the new one, flashes its tab and triggers tutorial `0x27`
/// (`0x542cd4`, `0x542d16`, `0x542d1d`), ahead of our player's removal's update (`0x6e7e81`).
#[test]
fn a_supercede_flashes_its_tab_then_triggers_the_learn_tutorial() {
    let book = SessionEvent::SpellBook {
        spell_ids: vec![133, 6603],
        cooldowns: Vec::new(),
    };
    let Some(mut rig) = Rig::login_after(
        vec![book, SessionEvent::TutorialFlags(vec![0; 32])],
        &[OBJECT_TYPE_PLAYER, HUMAN_ROGUE],
    ) else {
        return;
    };
    rig.take();
    let seen = rig.packets(
        vec![SessionEvent::SpellSuperceded {
            old_spell_id: 133,
            new_spell_id: 143,
        }],
        3,
    );
    let lines = pin(
        &seen,
        &["SPELLS_CHANGED", "LEARNED_SPELL_IN_TAB", "TUTORIAL_TRIGGER"],
        &["tabs", "book2"],
    );
    assert_eq!(
        lines,
        [
            "SPELLS_CHANGED | tabs=1 book2=nil",
            "SPELLS_CHANGED | tabs=1 book2=Fireball",
            "LEARNED_SPELL_IN_TAB 1 | tabs=1 book2=Fireball",
            "TUTORIAL_TRIGGER 40 | tabs=1 book2=Fireball",
            "SPELLS_CHANGED | tabs=1 book2=Fireball",
        ],
        "{lines:#?}"
    );
}

/// Our flags 2 watch announces a moved comprehend bit (`0x73c650` -> `0x73c66a`); with no language
/// spell the known test reads the bit and an aura naming the language (`0x6e0690`-`0x6e0717`).
#[test]
fn the_comprehend_bit_signals_and_its_aura_teaches_the_language() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, HUMAN_ROGUE]) else {
        return;
    };
    // A shipped spell whose first effect comprehends a language our dwarf has no spell for, and
    // that language's `Languages.dbc` name.
    let (spell, name) = {
        let world = rig.app.world();
        let languages = &world.resource::<crate::ui_unit::LanguagesRes>().0;
        world
            .resource::<crate::ui_action::Spells>()
            .catalog
            .iter()
            .filter(|(_, d)| d.effect_apply_aura[0] == 0xf4 && d.effect_misc_value[0] > 0)
            .min_by_key(|(id, _)| *id)
            .and_then(|(id, d)| {
                let lang = d.effect_misc_value[0] as u32;
                let name = languages.names(0).find(|&(l, _)| l == lang)?.1.to_string();
                Some((id, name))
            })
            .expect("a shipped spell comprehends a language")
    };
    rig.packets(
        vec![SessionEvent::AuraUpdate(
            benilla_protocol::messages::AuraUpdate {
                unit: ME,
                all: false,
                slots: vec![(
                    0,
                    Some(benilla_protocol::messages::AuraRecord {
                        spell_id: spell,
                        flags: 0x1,
                        level: 80,
                        stacks: 0,
                        caster: None,
                        duration_ms: None,
                    }),
                )],
            },
        )],
        2,
    );
    let verbs = &["nlang", "lang1"];
    let on = rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0x8)])], 2);
    let off = rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0)])], 2);
    assert_eq!(
        pin(&on, &["LANGUAGE_LIST_CHANGED"], verbs),
        [format!("LANGUAGE_LIST_CHANGED | nlang=1 lang1={name}")]
    );
    assert_eq!(
        pin(&off, &["LANGUAGE_LIST_CHANGED"], verbs),
        ["LANGUAGE_LIST_CHANGED | nlang=0 lang1=nil"]
    );
}

/// The state conditions read our player at the call (`0x5efb00`, the mount copy), as `IsMounted`
/// does (`0x6125a0`), so a script call between frames sees the update just applied.
#[test]
fn the_mounted_condition_reads_our_player_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let ask =
        "return tostring(SecureCmdOptionParse('[mounted] m; u')) .. '/' .. tostring(IsMounted())";
    assert_eq!(call(&mut rig, ask), "u/nil");
    rig.packets(vec![self_values(&[(FIELD_UNIT_MOUNTDISPLAYID, 2404)])], 1);
    assert_eq!(call(&mut rig, ask), "m/1");
}

/// An unknown condition's line, message 574, a system chat row, shows inside the call that parses
/// its group first (`0x5f011a` -> `0x5216f0`), not a frame later, and a group parsed before shows
/// nothing (`0x5f0ed2`).
#[test]
fn an_unknown_condition_shows_its_line_inside_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.take();
    let lines = |seen: Vec<Seen>| {
        seen.into_iter()
            .filter(|s| s.event == "CHAT_MSG_SYSTEM")
            .map(|s| s.args)
            .collect::<Vec<_>>()
    };
    call(&mut rig, "SecureCmdOptionParse('[zzbogus] a; b') return ''");
    let first = lines(logged(&mut rig));
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(
        first[0].starts_with("Unknown macro option: zzbogus"),
        "{first:?}"
    );
    call(&mut rig, "SecureCmdOptionParse('[zzbogus] a; b') return ''");
    assert!(lines(logged(&mut rig)).is_empty());
}

/// The observer for the name scenario: each `UNIT_NAME_UPDATE` with `GetPlayerInfoByGUID`'s name
/// for the stranger read at the event.
const NAME_OBSERVER: &str = r#"
NAMES = {}
local f = CreateFrame("Frame")
f:RegisterEvent("UNIT_NAME_UPDATE")
f:SetScript("OnEvent", function(_, e, unit)
    NAMES[#NAMES + 1] = e .. " " .. tostring(unit) .. " " .. tostring((select(6, GetPlayerInfoByGUID("0x0000000000000042"))))
end)
return ''
"#;

fn name_queries(rx: &Receiver<ClientCommand>) -> Vec<u64> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::NameQuery { guid } => Some(guid),
            _ => None,
        })
        .collect()
}

fn names_seen(rig: &mut Rig) -> Vec<String> {
    call(
        rig,
        "local t = table.concat(NAMES, ';') NAMES = {} return t",
    )
    .split(';')
    .filter(|s| !s.is_empty())
    .map(str::to_string)
    .collect()
}

fn bob() -> SessionEvent {
    SessionEvent::PlayerName {
        guid: STRANGER,
        name: "Bob".into(),
        realm: String::new(),
        race: 1,
        gender: 0,
        class: 1,
        declensions: None,
    }
}

/// Under our player's name flag `GetPlayerInfoByGUID` asks inside its call on a miss, once while
/// the record pends (`0x614032`, unique); the answer runs its callback, the unit-name update that
/// signals `UNIT_NAME_UPDATE` to the stranger's tokens with the record already readable
/// (`0x608370` -> `0x512b3f`). Without the flag a miss asks nothing (`0x61403c`).
#[test]
fn player_info_asks_in_its_call_and_its_answer_signals_the_tokens() {
    let Some((mut rig, rx)) = Rig::login_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER, (FIELD_PLAYER_FLAGS, 0x8_0000)],
    ) else {
        return;
    };
    rig.packets(
        vec![create(
            STRANGER,
            EntityKind::Player,
            ObjectType::Player,
            &[OBJECT_TYPE_PLAYER],
        )],
        2,
    );
    select(&mut rig, STRANGER);
    call(&mut rig, NAME_OBSERVER);
    rx.try_iter().for_each(drop);
    let asked = call(
        &mut rig,
        "return select('#', GetPlayerInfoByGUID('0x0000000000000042')) .. ',' .. \
         select('#', GetPlayerInfoByGUID('0x0000000000000042'))",
    );
    assert_eq!(asked, "0,0", "a miss answers nothing");
    assert!(
        name_queries(&rx).len() <= 1,
        "at most one ask, inside the call"
    );
    names_seen(&mut rig);
    rig.packets(vec![bob()], 2);
    // The callback's signal in the answer's turn, then the target snapshot's name diff from
    // `feed_units`, the per-field fan-out #1289 moves to the unit's own name callback (`0x728cd7`).
    assert_eq!(
        names_seen(&mut rig),
        ["UNIT_NAME_UPDATE target Bob", "UNIT_NAME_UPDATE target Bob"]
    );
    // Answered: a read asks nothing and the record answers.
    assert_eq!(
        call(
            &mut rig,
            "return (select(6, GetPlayerInfoByGUID('0x0000000000000042')))"
        ),
        "Bob"
    );
    assert!(name_queries(&rx).is_empty());
}

/// Without our player's name flag the record is read with no callback (`0x61403c`): a miss sends
/// nothing and its later answer signals nothing for this verb.
#[test]
fn without_the_flag_a_miss_neither_asks_nor_signals() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(&mut rig, NAME_OBSERVER);
    rx.try_iter().for_each(drop);
    call(
        &mut rig,
        "GetPlayerInfoByGUID('0x0000000000000042') return ''",
    );
    assert!(name_queries(&rx).is_empty(), "no ask");
    rig.packets(vec![bob()], 2);
    assert!(names_seen(&mut rig).is_empty());
}
