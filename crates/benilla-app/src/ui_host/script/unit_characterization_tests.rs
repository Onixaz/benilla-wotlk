//! Characterization of the unit verbs read live (#1289): each `Unit*` getter resolves its token at
//! the call and reads that guid's object then (`0x60c1f0`), the focus clears at its handler's step
//! (`0x524350`, `0x73c5b4`), and the player verbs send inside their call, through whole frames with
//! the stock UI.

use benilla_protocol::field::{
    FIELD_PLAYER_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH,
    FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH, FIELD_UNIT_TARGET,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};

use super::characterization_tests::{pin, self_values, Rig, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

/// A held creature, our focus and target.
const MOB: u64 = 0xF130_0000_0A00_0001;
/// A held player the creature targets.
const OTHER: u64 = 0x51;

/// `UNIT_FLAG_NOT_SELECTABLE`.
const NOT_SELECTABLE: u32 = 0x0200_0000;
/// `UNIT_FLAG_IN_COMBAT`, a bit whose move fires `UNIT_FLAGS` for us from our flags watch.
const IN_COMBAT: u32 = 0x0008_0000;

/// A held unit's create in view of our body.
fn create(
    guid: u64,
    kind: EntityKind,
    object_type: ObjectType,
    extra: &[(u16, u32)],
) -> SessionEvent {
    let mut pairs = vec![
        (FIELD_UNIT_HEALTH, 500),
        (FIELD_UNIT_MAXHEALTH, 500),
        (FIELD_UNIT_LEVEL, 80),
    ];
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

/// A held unit's values delta.
fn values(guid: u64, pairs: &[(u16, u32)]) -> SessionEvent {
    SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(pairs),
    }
}

/// Logged in with `MOB` (targeting `OTHER`) held, selected and focused.
fn focused() -> Option<Rig> {
    focused_tapped().map(|(rig, _)| rig)
}

/// [`focused`] with every command the client sends.
fn focused_tapped() -> Option<(Rig, crossbeam_channel::Receiver<ClientCommand>)> {
    let (mut rig, rx) = Rig::login_around_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![
            create(OTHER, EntityKind::Player, ObjectType::Player, &[(2, 0x19)]),
            create(
                MOB,
                EntityKind::Unit,
                ObjectType::Unit,
                &[
                    (2, 0x9),
                    (FIELD_UNIT_TARGET, OTHER as u32),
                    (FIELD_UNIT_TARGET + 1, (OTHER >> 32) as u32),
                ],
            ),
        ],
    )?;
    let mob = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&MOB];
    *rig.app
        .world_mut()
        .resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(mob),
        guid: Some(MOB),
        ..Default::default()
    };
    super::live::with_live_world(rig.app.world_mut(), |s| s.set_focus_guid(MOB));
    rig.run(2);
    rig.take();
    Some((rig, rx))
}

/// Run `lua` with the `World` lent and return `BREAK_LOG`, cleared.
fn break_log(rig: &mut Rig, lua: &str) -> Vec<String> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(lua).unwrap();
        let log = s
            .eval::<Option<Vec<String>>>("local l = BREAK_LOG BREAK_LOG = {} return l")
            .unwrap();
        log.unwrap_or_default()
    })
    .expect("a VM")
}

/// A frame logging `events` as `"<event> mo=<UnitGUID(\"mouseover\")>"`.
const BREAK_LOGGER: &str = "BREAK_LOG = {} local f = CreateFrame('Frame') \
    for _, e in ipairs({'STOP_AUTOREPEAT_SPELL', 'PLAYER_TARGET_CHANGED', 'PLAYER_FOCUS_CHANGED'}) do f:RegisterEvent(e) end \
    f:SetScript('OnEvent', function(_, e) BREAK_LOG[#BREAK_LOG + 1] = e .. ' mo=' .. tostring(UnitGUID('mouseover')) end)";

/// The break on our target runs the auto-repeat cancel with its send first (`0x524358`-`0x52436e`
/// -> `0x807560`), then the target's clear (`0x52437a`): `STOP_AUTOREPEAT_SPELL` ahead of
/// `PLAYER_TARGET_CHANGED`, `CMSG_CANCEL_AUTO_REPEAT_SPELL` ahead of `CMSG_SET_SELECTION` 0. A
/// break of a unit that is not our target leaves the repeat running.
#[test]
fn a_break_of_our_target_cancels_the_auto_repeat_first() {
    let Some((mut rig, rx)) = focused_tapped() else {
        return;
    };
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::AutoRepeatActive>()
        .0 = Some(75);
    break_log(&mut rig, BREAK_LOGGER);
    rx.try_iter().count();
    let wire = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<String> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::CancelAutoRepeat => Some("cancel auto repeat".to_string()),
                ClientCommand::SetSelection { guid } => Some(format!("selection {guid:#x}")),
                _ => None,
            })
            .collect()
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![SessionEvent::BreakTarget { guid: OTHER }],
    );
    assert_eq!(break_log(&mut rig, ""), Vec::<String>::new());
    assert!(wire(&rx).is_empty());
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::spell::AutoRepeatActive>()
            .0,
        Some(75)
    );
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![SessionEvent::BreakTarget { guid: MOB }],
    );
    assert_eq!(
        break_log(&mut rig, ""),
        [
            "STOP_AUTOREPEAT_SPELL mo=nil",
            "PLAYER_TARGET_CHANGED mo=nil",
            "PLAYER_FOCUS_CHANGED mo=nil"
        ]
    );
    assert_eq!(wire(&rx), ["cancel auto repeat", "selection 0x0"]);
}

/// The world frame's hit test finding `unit` and `object` (`0x4fa13a` -> `0x4f9da0`) on every frame
/// from here: written after the pick, which a rig with no camera clears, and before the object
/// track reads it (`0x4fa329`).
fn hold_pick(
    rig: &mut Rig,
    unit: Option<crate::target::Hovered>,
    object: Option<crate::target::HoveredObject>,
) {
    use bevy::prelude::*;
    #[derive(Resource)]
    struct HeldPick(
        Option<crate::target::Hovered>,
        Option<crate::target::HoveredObject>,
    );
    fn write_pick(
        held: Res<HeldPick>,
        mut unit: ResMut<crate::target::Hovered>,
        mut object: ResMut<crate::target::HoveredObject>,
    ) {
        if let Some(h) = held.0 {
            *unit = h;
        }
        if let Some(h) = held.1 {
            *object = h;
        }
    }
    let first = !rig.app.world().contains_resource::<HeldPick>();
    rig.app.insert_resource(HeldPick(unit, object));
    if let Some(h) = unit {
        *rig.app.world_mut().resource_mut::<crate::target::Hovered>() = h;
    }
    if let Some(h) = object {
        *rig.app
            .world_mut()
            .resource_mut::<crate::target::HoveredObject>() = h;
    }
    if first {
        rig.app.add_systems(
            crate::game_loop::WorldFrameWork,
            write_pick
                .after(crate::target::WorldPick)
                .before(crate::windows::tooltip::MouseoverTrackSet),
        );
    }
}

/// The break drops the mouseover track where it names the unit (`0x5243d8`-`0x5243f4` ->
/// `0x4f5980`), after the target's clear and before the focus's: `PLAYER_TARGET_CHANGED` still
/// reads the hovered unit, `PLAYER_FOCUS_CHANGED` reads none (`0x51f7eb`).
#[test]
fn a_break_drops_the_mouseover_between_the_target_and_the_focus() {
    let Some(mut rig) = focused() else {
        return;
    };
    let mob = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&MOB];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(mob),
            guid: Some(MOB),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::target::MouseoverGuid>()
        .0 = Some(MOB);
    break_log(&mut rig, BREAK_LOGGER);
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![SessionEvent::BreakTarget { guid: MOB }],
    );
    assert_eq!(
        break_log(&mut rig, ""),
        [
            format!("PLAYER_TARGET_CHANGED mo=0x{MOB:016X}"),
            "PLAYER_FOCUS_CHANGED mo=nil".to_string()
        ]
    );
    assert_eq!(
        rig.app.world().resource::<crate::target::MouseoverGuid>().0,
        None
    );
    assert_eq!(
        rig.app.world().resource::<crate::target::Hovered>().guid,
        None
    );
}

/// Our own `UNIT_FLAGS` lines, the events a packet behind another reads the world at.
fn ours(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|l| !l.starts_with("UNIT_FLAGS ") || l.starts_with("UNIT_FLAGS player"))
        .collect()
}

/// The getters read the object at the call (`0x60c1f0`): a creature's health written by one packet
/// is what the next packet's event reads, in the same frame, for `"target"` and `"focus"`, and the
/// chain `"targettarget"` resolves through the creature's target field as it stands then.
#[test]
fn the_unit_getters_read_the_object_at_each_event() {
    let Some(mut rig) = focused() else {
        return;
    };
    let events = &["UNIT_FLAGS"];
    let verbs = &["tgthp", "focushp", "ttname"];
    let seen = rig.packets(
        vec![
            values(MOB, &[(FIELD_UNIT_HEALTH, 250)]),
            self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)]),
            values(
                MOB,
                &[
                    (FIELD_UNIT_HEALTH, 100),
                    (FIELD_UNIT_TARGET, 0),
                    (FIELD_UNIT_TARGET + 1, 0),
                ],
            ),
            self_values(&[(FIELD_UNIT_FLAGS, 0)]),
        ],
        2,
    );
    let lines: Vec<String> = pin(&seen, events, verbs)
        .into_iter()
        .filter(|l| l.starts_with("UNIT_FLAGS player"))
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].starts_with("UNIT_FLAGS player | tgthp=250 focushp=250 ttname="),
        "{lines:?}"
    );
    assert_ne!(
        lines[0],
        "UNIT_FLAGS player | tgthp=250 focushp=250 ttname=nil"
    );
    assert_eq!(
        lines[1],
        "UNIT_FLAGS player | tgthp=100 focushp=100 ttname=nil"
    );
}

/// The focus and target pins' events and verbs.
const BREAK_EVENTS: &[&str] = &[
    "PLAYER_TARGET_CHANGED",
    "PLAYER_FOCUS_CHANGED",
    "UNIT_FLAGS",
];
const BREAK_VERBS: &[&str] = &["tgt", "focus"];

/// `packets` behind `focused`'s login, pinned to the break's events, ours only.
fn break_pins(packets: Vec<SessionEvent>) -> Option<Vec<String>> {
    let mut rig = focused()?;
    let seen = rig.packets(packets, 2);
    Some(ours(pin(&seen, BREAK_EVENTS, BREAK_VERBS)))
}

/// The target break's events, target first (`0x52437a`) then focus (`0x524413`), as a packet
/// behind the break reads them.
fn broken() -> Vec<String> {
    vec![
        format!("PLAYER_TARGET_CHANGED | tgt=nil focus=0x{MOB:016X}"),
        "PLAYER_FOCUS_CHANGED | tgt=nil focus=nil".to_string(),
        "UNIT_FLAGS player | tgt=nil focus=nil".to_string(),
    ]
}

/// The same break behind a packet that reads the world before it.
fn broken_after() -> Vec<String> {
    vec![
        format!("UNIT_FLAGS player | tgt=0x{MOB:016X} focus=0x{MOB:016X}"),
        format!("PLAYER_TARGET_CHANGED | tgt=nil focus=0x{MOB:016X}"),
        "PLAYER_FOCUS_CHANGED | tgt=nil focus=nil".to_string(),
    ]
}

/// `SMSG_BREAK_TARGET` breaks the target inside its handler (`0x526586` -> `0x524350`): the
/// target's clear fires `PLAYER_TARGET_CHANGED` (`0x52437a`), then the focus's
/// `PLAYER_FOCUS_CHANGED` (`0x524413` -> `0x51ff20`), so a packet behind it reads neither and one
/// ahead reads both.
#[test]
fn a_break_target_clears_the_target_then_the_focus_at_its_step_in_both_orders() {
    let flags = || self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)]);
    let Some(lines) = break_pins(vec![SessionEvent::BreakTarget { guid: MOB }, flags()]) else {
        return;
    };
    assert_eq!(lines, broken());
    let lines = break_pins(vec![flags(), SessionEvent::BreakTarget { guid: MOB }]).unwrap();
    assert_eq!(lines, broken_after());
}

/// The unit teardown breaks a departed stranger inside its handler (`0x734fd0` -> `0x735164`),
/// target then focus, in both orders.
#[test]
fn a_unit_teardown_breaks_the_target_then_the_focus_at_its_step_in_both_orders() {
    let flags = || self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)]);
    let Some(lines) = break_pins(vec![SessionEvent::ObjectDestroyed(MOB), flags()]) else {
        return;
    };
    assert_eq!(lines, broken());
    let lines = break_pins(vec![flags(), SessionEvent::ObjectDestroyed(MOB)]).unwrap();
    assert_eq!(lines, broken_after());
}

/// The focused unit turning unselectable breaks it from its flags watch (`0x73c330` ->
/// `0x73c5b4`), inside the values update, in both orders.
#[test]
fn an_unselectable_unit_breaks_inside_the_values_update_in_both_orders() {
    let flags = || self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)]);
    let gone = || values(MOB, &[(FIELD_UNIT_FLAGS, NOT_SELECTABLE)]);
    let Some(lines) = break_pins(vec![gone(), flags()]) else {
        return;
    };
    assert_eq!(lines, broken());
    let lines = break_pins(vec![flags(), gone()]).unwrap();
    assert_eq!(lines, broken_after());
}

/// The break forgets the last-target, last-enemy and last-friend memories that name the broken
/// unit (`0x524384`-`0x5243d2`) and keeps one that names another.
#[test]
fn a_break_target_forgets_the_last_target_memories_naming_it() {
    let Some(mut rig) = focused() else {
        return;
    };
    let world = rig.app.world_mut();
    world.resource_mut::<crate::target::Selection>().last = Some(MOB);
    world.resource_mut::<crate::target::LastEnemy>().0 = Some(MOB);
    world.resource_mut::<crate::target::LastFriend>().0 = Some(OTHER);
    rig.packets(vec![SessionEvent::BreakTarget { guid: MOB }], 1);
    let world = rig.app.world();
    assert_eq!(world.resource::<crate::target::Selection>().last, None);
    assert_eq!(world.resource::<crate::target::LastEnemy>().0, None);
    assert_eq!(world.resource::<crate::target::LastFriend>().0, Some(OTHER));
}

/// A party member's pet, held and focused.
const PARTY_PET: u64 = 0xF140_0000_0000_0099;

/// Logged in grouped with `OTHER`, whose summon is `PARTY_PET`, held and focused.
fn pet_focused() -> Option<Rig> {
    let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
    let mut rig = Rig::login_around(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![
            create(
                OTHER,
                EntityKind::Player,
                ObjectType::Player,
                &[
                    (2, 0x19),
                    (summon, PARTY_PET as u32),
                    (summon + 1, (PARTY_PET >> 32) as u32),
                ],
            ),
            create(PARTY_PET, EntityKind::Unit, ObjectType::Unit, &[(2, 0x9)]),
        ],
    )?;
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::party::GroupState>()
        .apply_list(
            0,
            0,
            vec![benilla_protocol::messages::GroupMemberEntry {
                name: "Other".into(),
                guid: OTHER,
                status: benilla_protocol::messages::member_status::ONLINE,
                flags: 0,
                roles: 0,
            }],
            super::characterization_tests::ME,
            None,
            Some(super::characterization_tests::ME),
        );
    super::live::with_live_world(rig.app.world_mut(), |s| s.set_focus_guid(PARTY_PET));
    rig.run(2);
    rig.take();
    Some(rig)
}

/// A party member's pet is kept by the teardown's group gate (`0x735127`) and cleared by the
/// pet-change handler when the member's summon moves off it (`0x6d1970`: no object at `0x6d1a0e`,
/// the focus at `0x6d1a57`); with the summon moved first, the pet is held at the watch and the
/// teardown, no longer gated, breaks it (`0x735164`).
#[test]
fn a_departed_party_pet_clears_the_focus_at_the_step_that_finds_it_gone() {
    let flags = |f: u32| self_values(&[(FIELD_UNIT_FLAGS, f)]);
    let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
    let moved = || values(OTHER, &[(summon, 0), (summon + 1, 0)]);
    let events = &["PLAYER_FOCUS_CHANGED", "UNIT_FLAGS"];
    let verbs = &["focus"];
    let held = format!("UNIT_FLAGS player | focus=0x{PARTY_PET:016X}");
    let Some(mut rig) = pet_focused() else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::ObjectDestroyed(PARTY_PET),
            flags(IN_COMBAT),
            moved(),
            flags(0),
        ],
        2,
    );
    assert_eq!(
        ours(pin(&seen, events, verbs)),
        vec![
            held.clone(),
            "PLAYER_FOCUS_CHANGED | focus=nil".to_string(),
            "UNIT_FLAGS player | focus=nil".to_string(),
        ]
    );
    drop(rig);

    let mut rig = pet_focused().unwrap();
    let seen = rig.packets(
        vec![
            moved(),
            flags(IN_COMBAT),
            SessionEvent::ObjectDestroyed(PARTY_PET),
            flags(0),
        ],
        2,
    );
    assert_eq!(
        ours(pin(&seen, events, verbs)),
        vec![
            held,
            "PLAYER_FOCUS_CHANGED | focus=nil".to_string(),
            "UNIT_FLAGS player | focus=nil".to_string(),
        ]
    );
}

/// The pet-change handler clears the target and the focus alone (`0x6d1a30`, `0x6d1a57`): unlike
/// the target break, it leaves the last-target and last-enemy memories naming the departed pet.
#[test]
fn a_departed_pet_keeps_the_last_target_memories() {
    let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
    let Some(mut rig) = pet_focused() else {
        return;
    };
    let world = rig.app.world_mut();
    world.resource_mut::<crate::target::Selection>().last = Some(PARTY_PET);
    world.resource_mut::<crate::target::LastEnemy>().0 = Some(PARTY_PET);
    rig.packets(
        vec![
            SessionEvent::ObjectDestroyed(PARTY_PET),
            values(OTHER, &[(summon, 0), (summon + 1, 0)]),
        ],
        1,
    );
    let focus = super::live::with_live_world(rig.app.world_mut(), |s| s.focus_guid());
    assert_eq!(focus, Some(0), "the focus cleared");
    let world = rig.app.world();
    assert_eq!(
        world.resource::<crate::target::Selection>().last,
        Some(PARTY_PET)
    );
    assert_eq!(
        world.resource::<crate::target::LastEnemy>().0,
        Some(PARTY_PET)
    );
}

/// `TogglePVP`, `SetPVP`, `ShowHelm`, `ShowCloak` and `SetActionBarToggles` send inside their call
/// (`0x516840`, `0x5168b0`, `0x6dd0f0`, `0x6dd1b0`, `0x5a8290`), before any frame runs; the helm
/// and cloak send their state only while our `PLAYER_FLAGS` bit says otherwise (`0x6e0e5c`).
#[test]
fn the_player_verbs_send_inside_their_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    while rx.try_recv().is_ok() {}
    let shape = |c: ClientCommand| match c {
        ClientCommand::TogglePvp => Some("toggle pvp".to_string()),
        ClientCommand::SetPvp { state } => Some(format!("set pvp {state}")),
        ClientCommand::ShowingHelm { show } => Some(format!("helm {show}")),
        ClientCommand::ShowingCloak { show } => Some(format!("cloak {show}")),
        ClientCommand::SetActionBarToggles { toggles } => Some(format!("bars {toggles}")),
        _ => None,
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "TogglePVP() SetPVP(1) ShowHelm(0) ShowCloak(1) ShowCloak('0') \
             SetActionBarToggles(1, nil, 1)",
        )
        .unwrap()
    })
    .expect("a VM");
    let sent: Vec<String> = rx.try_iter().filter_map(shape).collect();
    assert_eq!(
        sent,
        [
            "toggle pvp",
            "set pvp 1",
            "helm false",
            "cloak false",
            "bars 5"
        ]
    );
    // Our model re-dressed at each call, whatever the send (`0x6e0e49`, `0x6dd10e`): the last
    // asks win, against the bits clear.
    let worn = *rig
        .app
        .world()
        .resource::<crate::units::entities::LocalWornDisplay>();
    assert_eq!(
        (worn.guid, worn.helm, worn.cloak),
        (
            super::characterization_tests::ME,
            Some((false, false)),
            Some((false, false))
        )
    );
    // Our helm hidden on the wire: the hide sends nothing, the show sends, and the getter keeps
    // the server's bit.
    rig.packets(vec![self_values(&[(FIELD_PLAYER_FLAGS, 0x400)])], 2);
    while rx.try_recv().is_ok() {}
    let shown = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Option<i64>>("ShowHelm(0) ShowHelm(1) return ShowingHelm()")
            .unwrap()
    })
    .expect("a VM");
    assert_eq!(shown, None);
    let sent: Vec<String> = rx.try_iter().filter_map(shape).collect();
    assert_eq!(sent, ["helm true"]);
}

/// `ShowHelm` and `ShowCloak` with a true argument look our helm or cloak up inside the call,
/// asking for an uncached one, before the bit's test and the form gate (`0x51c0eb` -> `0x6e0e1a`,
/// `0x51c13b` -> `0x6e0f10`): so a call while it is already shown, morphed, asks too. A hide looks
/// nothing up (`0x51c0f5` -> `0x6dd0f0`, `0x51c145` -> `0x6dd1b0`).
#[test]
fn showing_our_helm_or_cloak_asks_for_it_inside_the_call() {
    let item = benilla_protocol::field::player_visible_item_entry_field;
    // A gnome (native 1563) in a human man's display (49), as `.morph 49` leaves it, so its own
    // load asks for nothing; its helm 130 and cloak 230 uncached, and shown.
    let fields = [
        OBJECT_TYPE_PLAYER,
        (benilla_protocol::field::FIELD_UNIT_DISPLAYID, 49),
        (benilla_protocol::field::FIELD_UNIT_NATIVEDISPLAYID, 1563),
        (item(0), 130),
        (item(14), 230),
    ];
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &fields) else {
        return;
    };
    rig.run(2);
    let asked = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<u32> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemQuery { entry, .. } => Some(entry),
                _ => None,
            })
            .filter(|e| [130, 230].contains(e))
            .collect()
    };
    assert_eq!(
        asked(&rx),
        Vec::<u32>::new(),
        "neither asked before the calls"
    );
    let mut call = |lua: &str| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.run(lua).unwrap()).expect("a VM");
        asked(&rx)
    };
    // Each step asks for entries no step asked before, which a pending ask would hide.
    assert_eq!(
        call("ShowHelm(1)"),
        [130],
        "the helm, already shown, and not the cloak"
    );
    assert_eq!(
        call("ShowCloak(0)"),
        Vec::<u32>::new(),
        "a hide asks nothing"
    );
    assert_eq!(call("ShowCloak()"), [230], "the cloak shown");
}

/// The guild record's callback (`0x61ddd0`) builds the tooltip again on the guid it holds
/// (`0x61de0d`), no token involved: a guilded player's tooltip set through `"target"` gets its
/// guild line after the target is cleared, while the object is held, and hides once the object is
/// gone (`0x621206`).
#[test]
fn the_guild_answer_rebuilds_the_held_guid_no_token_names() {
    const GUILD: u32 = 9;
    let guilded = || {
        create(
            OTHER,
            EntityKind::Player,
            ObjectType::Player,
            &[
                (2, 0x19),
                (benilla_protocol::field::FIELD_PLAYER_GUILDID, GUILD),
            ],
        )
    };
    let answer = || {
        SessionEvent::GuildQueryResponse(benilla_protocol::messages::GuildQueryResponse {
            guild_id: GUILD,
            name: "Legacy".into(),
            ..Default::default()
        })
    };
    let lines = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>(
                r#"local t = { GameTooltip:IsShown() and "shown" or "hidden" }
                   for i = 1, GameTooltip:NumLines() do
                     t[#t + 1] = _G["GameTooltipTextLeft" .. i]:GetText() or "nil"
                   end
                   return table.concat(t, "/")"#,
            )
        })
        .expect("a VM")
        .expect("the chunk runs")
    };
    for gone in [false, true] {
        let Some(mut rig) = Rig::login_around(Vec::new(), &[OBJECT_TYPE_PLAYER], vec![guilded()])
        else {
            return;
        };
        let other = rig
            .app
            .world()
            .resource::<benilla_session::net::GuidIndex>()
            .0[&OTHER];
        *rig.app
            .world_mut()
            .resource_mut::<crate::target::Selection>() = crate::target::Selection {
            target: Some(other),
            guid: Some(OTHER),
            ..Default::default()
        };
        rig.run(2);
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run(
                r#"GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
                   GameTooltip:SetUnit("target")
                   ClearTarget()"#,
            )
        })
        .expect("a VM")
        .expect("the chunk runs");
        let before = lines(&mut rig);
        assert!(
            before.starts_with("shown/") && !before.contains("Legacy"),
            "no record yet: {before}"
        );
        if gone {
            rig.packets(vec![SessionEvent::ObjectDestroyed(OTHER)], 2);
        }
        rig.packets(vec![answer()], 2);
        let after = lines(&mut rig);
        if gone {
            assert!(after.starts_with("hidden"), "no object, hidden: {after}");
        } else {
            assert_eq!(
                after.split('/').nth(2),
                Some("Legacy"),
                "built again on the held guid with its guild: {after}"
            );
            assert!(after.starts_with("shown/"), "{after}");
        }
    }
}

/// A hovered creature no other token names keeps its plate's bar on its health: the plate's
/// `UNIT_FIELD_HEALTH` watcher (registered at `0x6212e5`) runs inside the values update
/// (`0x61bf10`), setting the bar and firing its `OnValueChanged` (FrameXML's
/// `HealthBar_OnValueChanged`) at the handler's step, with no frame between; a `MAXHEALTH` move
/// alone runs no watcher.
#[test]
fn a_hovered_units_health_moves_its_plate_bar_at_the_values_step() {
    const WOLF: u64 = 0xF130_0000_0B00_0002;
    let Some(mut rig) = focused() else {
        return;
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![create(
            WOLF,
            EntityKind::Unit,
            ObjectType::Unit,
            &[(2, 0x9)],
        )],
    );
    rig.run(1);
    let wolf = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&WOLF];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(wolf),
            guid: Some(WOLF),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.run(1);
    let bar = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<(Option<String>, f64, f64, Vec<f64>)>(
                r#"local _, mx = GameTooltipStatusBar:GetMinMaxValues()
                   local log = BAR_LOG or {} BAR_LOG = {}
                   return UnitGUID("mouseover"), GameTooltipStatusBar:GetValue(), mx, log"#,
            )
            .unwrap()
        })
        .expect("a VM")
    };
    assert_eq!(
        bar(&mut rig),
        (Some(format!("0x{WOLF:016X}")), 500.0, 500.0, Vec::new()),
        "the plate holds the wolf"
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "BAR_LOG = {} GameTooltipStatusBar:HookScript('OnValueChanged', \
             function(_, v) BAR_LOG[#BAR_LOG + 1] = v end)",
        )
        .unwrap();
    });
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(WOLF, &[(FIELD_UNIT_HEALTH, 200)])],
    );
    let (_, value, max, log) = bar(&mut rig);
    assert_eq!(
        (value, max, log),
        (200.0, 500.0, vec![200.0]),
        "at the step"
    );
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(WOLF, &[(FIELD_UNIT_MAXHEALTH, 1000)])],
    );
    let (_, value, max, log) = bar(&mut rig);
    assert_eq!((value, max, log), (200.0, 500.0, Vec::new()), "no watcher");
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(WOLF, &[(FIELD_UNIT_HEALTH, 300)])],
    );
    let (_, value, max, log) = bar(&mut rig);
    assert_eq!(
        (value, max, log),
        (300.0, 1000.0, vec![300.0]),
        "the watcher reads both"
    );
}

/// The world frame's update runs its own `OnUpdate` first (`0x4fa052` -> `0x490770`), then its hit
/// test and object track (`0x4fa13a`, `0x4fa329`): in the frame a unit comes under the cursor, a
/// hooked `WorldFrame` `OnUpdate` (a nameplate addon's scan) still reads no mouseover, and
/// `UPDATE_MOUSEOVER_UNIT` fires after it; the next frame's reads the unit.
#[test]
fn the_world_frames_on_update_reads_the_mouseover_before_its_track() {
    const WOLF: u64 = 0xF130_0000_0B00_0003;
    let Some(mut rig) = focused() else {
        return;
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![create(
            WOLF,
            EntityKind::Unit,
            ObjectType::Unit,
            &[(2, 0x9)],
        )],
    );
    rig.run(1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"WF_LOG = {}
               WorldFrame:HookScript("OnUpdate", function()
                   WF_LOG[#WF_LOG + 1] = "OnUpdate " .. tostring(UnitGUID("mouseover"))
               end)
               local f = CreateFrame("Frame")
               f:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
               f:SetScript("OnEvent", function(_, e)
                   WF_LOG[#WF_LOG + 1] = e .. " " .. tostring(UnitGUID("mouseover"))
               end)"#,
        )
        .unwrap();
    });
    let log = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<Vec<String>>("local t = WF_LOG WF_LOG = {} return t")
                .unwrap()
        })
        .expect("a VM")
    };
    rig.run(1);
    assert_eq!(log(&mut rig), ["OnUpdate nil"], "nothing hovered");
    let wolf = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&WOLF];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(wolf),
            guid: Some(WOLF),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.run(1);
    let guid = format!("0x{WOLF:016X}");
    assert_eq!(
        log(&mut rig),
        [
            "OnUpdate nil".to_string(),
            format!("UPDATE_MOUSEOVER_UNIT {guid}")
        ],
        "the frame the wolf comes under the cursor"
    );
    rig.run(1);
    assert_eq!(
        log(&mut rig),
        [format!("OnUpdate {guid}")],
        "the next frame"
    );
}

/// The plate's health watcher sets the bar through its own setters (`0x61bf51` -> `0x961800`,
/// `0x61bf6d` -> `0x961890`): a new range runs `OnMinMaxChanged` (`0x961859`), a value past the
/// range clamps (`0x9618ae`-`0x9618d2`), and the watcher shows nothing (`0x61bf10`-`0x61bf77`), so a
/// bar Lua hid stays hidden.
#[test]
fn the_plates_health_watcher_uses_the_bars_own_setters_and_shows_nothing() {
    const WOLF: u64 = 0xF130_0000_0B00_0004;
    let Some(mut rig) = focused() else {
        return;
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![create(
            WOLF,
            EntityKind::Unit,
            ObjectType::Unit,
            &[(2, 0x9)],
        )],
    );
    rig.run(1);
    let wolf = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&WOLF];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(wolf),
            guid: Some(WOLF),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.run(1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "BAR_LOG = {}              GameTooltipStatusBar:HookScript('OnValueChanged',                function(_, v) BAR_LOG[#BAR_LOG + 1] = 'value ' .. v end)              GameTooltipStatusBar:HookScript('OnMinMaxChanged',                function(_, lo, hi) BAR_LOG[#BAR_LOG + 1] = 'range ' .. lo .. '-' .. hi end)              GameTooltipStatusBar:Hide()",
        )
        .unwrap();
    });
    let read = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<(f64, bool, Vec<String>)>(
                r#"local log = BAR_LOG BAR_LOG = {}
                   return GameTooltipStatusBar:GetValue(), GameTooltipStatusBar:IsShown(), log"#,
            )
            .unwrap()
        })
        .expect("a VM")
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(
            WOLF,
            &[(FIELD_UNIT_MAXHEALTH, 800), (FIELD_UNIT_HEALTH, 300)],
        )],
    );
    assert_eq!(
        read(&mut rig),
        (
            300.0,
            false,
            vec!["range 0-800".to_string(), "value 300".to_string()]
        ),
        "the range first, then the value; the hidden bar stays hidden"
    );
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(WOLF, &[(FIELD_UNIT_HEALTH, 900)])],
    );
    assert_eq!(
        read(&mut rig),
        (800.0, false, vec!["value 800".to_string()]),
        "clamped to the range, which did not move"
    );
}

/// The values walk runs its field handlers up the field index (`0x4d5620`-`0x4d56d7`): on our
/// hovered pet, the plate's `UNIT_FIELD_HEALTH` watcher (index `0x18`, `0x6212e5`) runs its bar's
/// `OnValueChanged` (`0x96192c`) before the flags callback (index `0x3b`) fires
/// `PET_ATTACK_START` (`0x73c503` -> `0x5d30a0`), in one values block.
#[test]
fn a_hovered_pets_health_watch_runs_before_its_flags_callback() {
    use super::characterization_tests::ME;
    use benilla_protocol::field::{FIELD_UNIT_SUMMON, FIELD_UNIT_SUMMONEDBY};
    const PET: u64 = 0xF140_0000_0D00_0005;
    let Some(mut rig) = focused() else {
        return;
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![
            create(
                PET,
                EntityKind::Unit,
                ObjectType::Unit,
                &[
                    (2, 0x9),
                    (FIELD_UNIT_SUMMONEDBY, ME as u32),
                    (FIELD_UNIT_SUMMONEDBY + 1, (ME >> 32) as u32),
                ],
            ),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
        ],
    );
    rig.run(1);
    let pet = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&PET];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(pet),
            guid: Some(PET),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.run(1);
    let log = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "ORDER = {}              GameTooltipStatusBar:HookScript('OnValueChanged',                function(_, v) ORDER[#ORDER + 1] = 'bar ' .. v end)              local f = CreateFrame('Frame') f:RegisterEvent('PET_ATTACK_START')              f:SetScript('OnEvent', function(_, e) ORDER[#ORDER + 1] = e end)",
        )
        .unwrap();
        s.eval::<Option<String>>("return UnitGUID('mouseover')")
            .unwrap()
    })
    .expect("a VM");
    assert_eq!(
        log,
        Some(format!("0x{PET:016X}")),
        "the plate holds the pet"
    );
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(
            PET,
            &[(FIELD_UNIT_FLAGS, 0x800), (FIELD_UNIT_HEALTH, 200)],
        )],
    );
    let order = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("return ORDER").unwrap()
    })
    .expect("a VM");
    assert_eq!(order, ["bar 200", "PET_ATTACK_START"]);
}

/// A hovered destructible building's plate carries its health on the bar (`0x626d50`-`0x626d99`),
/// and the plate's `GAMEOBJECT_BYTES_1` byte-3 watcher runs inside the values update (`0x61bf80`):
/// the bar moves to `byte / 255` with its `OnValueChanged` at the handler's step; a move of the
/// other bytes runs no watcher (`0x626d85`).
#[test]
fn a_hovered_buildings_health_moves_its_plate_bar_at_the_values_step() {
    use benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
    const WALL: u64 = 0xF110_0000_0C00_0003;
    const BUILDING: u32 = 33 << 8;
    let Some(mut rig) = focused() else {
        return;
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![SessionEvent::ObjectCreate {
            guid: WALL,
            kind: EntityKind::GameObject,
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
            fields: ObjectFields::from_pairs(&[
                (2, 0x21),
                (FIELD_GAMEOBJECT_BYTES_1, BUILDING | 255 << 24),
            ])
            .into_created(ObjectType::GameObject),
        }],
    );
    rig.run(1);
    let wall = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&WALL];
    hold_pick(
        &mut rig,
        None,
        Some(crate::target::HoveredObject {
            target: Some(wall),
            guid: Some(WALL),
            distance: 10.0,
        }),
    );
    rig.run(1);
    let bar = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<(bool, f64, Vec<f64>)>(
                r#"local log = BAR_LOG or {} BAR_LOG = {}
                   return GameTooltipStatusBar:IsShown(), GameTooltipStatusBar:GetValue(), log"#,
            )
            .unwrap()
        })
        .expect("a VM")
    };
    assert_eq!(bar(&mut rig), (true, 1.0, Vec::new()), "the plate's bar");
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "BAR_LOG = {} GameTooltipStatusBar:HookScript('OnValueChanged', \
             function(_, v) BAR_LOG[#BAR_LOG + 1] = v end)",
        )
        .unwrap();
    });
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(
            WALL,
            &[(FIELD_GAMEOBJECT_BYTES_1, BUILDING | 51 << 24)],
        )],
    );
    let (_, value, log) = bar(&mut rig);
    assert!((value - 0.2).abs() < 1e-6, "at the step: {value}");
    assert_eq!(log.len(), 1);
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(
            WALL,
            &[(FIELD_GAMEOBJECT_BYTES_1, BUILDING | 1 << 16 | 51 << 24)],
        )],
    );
    assert_eq!(bar(&mut rig).2, Vec::<f64>::new(), "no watcher");
}

/// The unit plate sets its bar from the raw `MAXHEALTH` (`0x6212fa`) and sets 0 while
/// `UNIT_DYNAMIC_FLAGS` has the dead bit `0x20` (`0x62132f`-`0x62133d`), which feign death also
/// sets: a feigning unit's plate shows an empty bar over its full health.
#[test]
fn a_feigning_units_plate_shows_an_empty_bar() {
    const FEIGN: u64 = 0xF130_0000_0B00_0006;
    let Some(mut rig) = focused() else {
        return;
    };
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![create(
            FEIGN,
            EntityKind::Unit,
            ObjectType::Unit,
            &[(2, 0x9), (FIELD_UNIT_DYNAMIC_FLAGS, 0x20)],
        )],
    );
    rig.run(1);
    let unit = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&FEIGN];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(unit),
            guid: Some(FEIGN),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.run(1);
    let read = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<(Option<String>, f64, f64, f64)>(
            r#"local lo, hi = GameTooltipStatusBar:GetMinMaxValues()
               return UnitGUID("mouseover"), GameTooltipStatusBar:GetValue(), lo, hi"#,
        )
        .unwrap()
    })
    .expect("a VM");
    assert_eq!(
        read,
        (Some(format!("0x{FEIGN:016X}")), 0.0, 0.0, 500.0),
        "the dead bit empties the bar; the range is the raw max"
    );
}

/// A field's type handlers are linked ahead of its object's own (`0x4d5661`, `0x4d567b`): when one
/// values block drops a hovered player's health to 0, its health handler's death logs `UNIT_DIED`
/// (`0x73f330`, logged at `0x72929d`) before the plate's watcher on the same field (`0x61bf10`) runs the
/// bar's `OnValueChanged`.
#[test]
fn a_hovered_units_death_logs_before_its_plate_bar_moves() {
    let Some(mut rig) = focused() else {
        return;
    };
    // A named victim: the log holds an entry whose name is not cached (`0x74f720`).
    rig.app
        .world_mut()
        .resource_mut::<crate::units::names::NameCache>()
        .insert_player(OTHER, "Other".into(), None);
    let other = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&OTHER];
    hold_pick(
        &mut rig,
        Some(crate::target::Hovered {
            target: Some(other),
            guid: Some(OTHER),
            distance: 10.0,
            ..Default::default()
        }),
        None,
    );
    rig.run(1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"ORDER = {}
               GameTooltipStatusBar:HookScript('OnValueChanged',
                 function(_, v) ORDER[#ORDER + 1] = 'bar ' .. v end)
               local f = CreateFrame('Frame')
               f:RegisterEvent('COMBAT_LOG_EVENT_UNFILTERED')
               f:SetScript('OnEvent', function(_, _, _, sub)
                 if sub == 'UNIT_DIED' then ORDER[#ORDER + 1] = sub end
               end)"#,
        )
        .unwrap();
    });
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(OTHER, &[(FIELD_UNIT_HEALTH, 0)])],
    );
    let order = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("return ORDER").unwrap()
    })
    .expect("a VM");
    assert_eq!(order, vec!["UNIT_DIED".to_string(), "bar 0".to_string()]);
}

/// The field watch events' pins and verbs.
const WATCH_EVENTS: &[&str] = &[
    "UNIT_HEALTH",
    "UNIT_LEVEL",
    "UNIT_FLAGS",
    "UNIT_FACTION",
    "UNIT_DYNAMIC_FLAGS",
];
const WATCH_VERBS: &[&str] = &["tgthp", "focushp"];

/// One values block on our target and focus runs its script watches in field order
/// (`0x4d5620`-`0x4d56d7`), each event once per token naming the unit, target then focus
/// (`0x60bf10`, `0x60bb70`), inside the handler: the next packet's event follows them, in either
/// order. The dynamic flags watcher's tapped arm (`0x740686`), a type handler, signals
/// `UNIT_FACTION` ahead of the field's own `UNIT_DYNAMIC_FLAGS` (`0x4d5661`, `0x4d567b`).
#[test]
fn a_units_field_watches_fire_per_token_in_field_order_at_the_values_step() {
    let block = || {
        values(
            MOB,
            &[
                (FIELD_UNIT_HEALTH, 250),
                (FIELD_UNIT_LEVEL, 81),
                (FIELD_UNIT_FLAGS, IN_COMBAT),
                (FIELD_UNIT_DYNAMIC_FLAGS, 0x4),
            ],
        )
    };
    let mob_lines = vec![
        "UNIT_HEALTH target | tgthp=250 focushp=250",
        "UNIT_HEALTH focus | tgthp=250 focushp=250",
        "UNIT_LEVEL target | tgthp=250 focushp=250",
        "UNIT_LEVEL focus | tgthp=250 focushp=250",
        "UNIT_FLAGS target | tgthp=250 focushp=250",
        "UNIT_FLAGS focus | tgthp=250 focushp=250",
        "UNIT_FACTION target | tgthp=250 focushp=250",
        "UNIT_FACTION focus | tgthp=250 focushp=250",
        "UNIT_DYNAMIC_FLAGS target | tgthp=250 focushp=250",
        "UNIT_DYNAMIC_FLAGS focus | tgthp=250 focushp=250",
    ];
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![block(), self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)])],
        2,
    );
    let mut first = mob_lines.clone();
    first.push("UNIT_FLAGS player | tgthp=250 focushp=250");
    assert_eq!(pin(&seen, WATCH_EVENTS, WATCH_VERBS), first);
    // One rig at a time: each holds the rig lock until it drops.
    drop(rig);

    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)]), block()],
        2,
    );
    let mut second = vec!["UNIT_FLAGS player | tgthp=500 focushp=500"];
    second.extend(mob_lines);
    assert_eq!(pin(&seen, WATCH_EVENTS, WATCH_VERBS), second);
}

/// A create runs no script watch, and a held unit no token names fires nothing (`0x60bf1f`).
#[test]
fn a_create_and_an_unnamed_unit_fire_no_field_watch_event() {
    const WOLF: u64 = 0xF130_0000_0B00_0003;
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![
            create(WOLF, EntityKind::Unit, ObjectType::Unit, &[(2, 0x9)]),
            values(WOLF, &[(FIELD_UNIT_HEALTH, 10), (FIELD_UNIT_LEVEL, 2)]),
        ],
        2,
    );
    assert_eq!(pin(&seen, WATCH_EVENTS, WATCH_VERBS), Vec::<String>::new());
}

/// Another player's flags watcher signals `PLAYER_FLAGS_CHANGED` for any bit (`0x6e107a`), and its
/// quest log window's watch `UNIT_QUEST_LOG_CHANGED` once over the window (`0x60c280`), each to the
/// tokens naming it, in field order.
#[test]
fn another_players_flags_and_quest_log_watches_fire_per_token() {
    use benilla_protocol::field::FIELD_PLAYER_QUEST_LOG_1_1;
    let Some(mut rig) = focused() else {
        return;
    };
    let other = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&OTHER];
    *rig.app
        .world_mut()
        .resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(other),
        guid: Some(OTHER),
        ..Default::default()
    };
    rig.run(2);
    rig.take();
    let seen = rig.packets(
        vec![values(
            OTHER,
            &[
                (FIELD_PLAYER_FLAGS, 0x2),
                (FIELD_PLAYER_QUEST_LOG_1_1, 7),
                (FIELD_PLAYER_QUEST_LOG_1_1 + 5, 9),
            ],
        )],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_FLAGS_CHANGED", "UNIT_QUEST_LOG_CHANGED"],
            &["tgt"]
        ),
        vec![
            format!("PLAYER_FLAGS_CHANGED target | tgt=0x{OTHER:016X}"),
            format!("UNIT_QUEST_LOG_CHANGED target | tgt=0x{OTHER:016X}"),
        ]
    );
}

/// Our own player's watches in one values block, in field order (`0x4d5620`-`0x4d56d7`): the
/// player flags watcher's signal then its resting arm (`0x6e107a`, `0x6e112d`), the rest state's
/// argless `UPDATE_EXHAUSTION` (`0x6da63a`), the XP watch's and the rested pool's events with
/// `"player"` (`0x6e5524`, `0x6e54fb` -> `0x6cdde1`), each reading the whole block at the call:
/// `UnitXP` (`0x60ea60`), `GetXPExhaustion` (`0x51b960`) and `IsResting` (`0x60dd40`).
#[test]
fn our_rest_and_xp_watches_fire_in_field_order_reading_the_block() {
    use benilla_protocol::field::{
        FIELD_PLAYER_BYTES_2, FIELD_PLAYER_REST_STATE_EXPERIENCE, FIELD_PLAYER_XP,
    };
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_FLAGS, 0x20),
            (FIELD_PLAYER_BYTES_2, 0x0100_0000),
            (FIELD_PLAYER_XP, 1234),
            (FIELD_PLAYER_REST_STATE_EXPERIENCE, 300),
        ])],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &[
                "PLAYER_FLAGS_CHANGED",
                "PLAYER_UPDATE_RESTING",
                "UPDATE_EXHAUSTION",
                "PLAYER_XP_UPDATE",
            ],
            &["pxp", "exh", "resting"]
        ),
        vec![
            "PLAYER_FLAGS_CHANGED player | pxp=1234 exh=600 resting=1",
            "PLAYER_UPDATE_RESTING | pxp=1234 exh=600 resting=1",
            "UPDATE_EXHAUSTION | pxp=1234 exh=600 resting=1",
            "PLAYER_XP_UPDATE player | pxp=1234 exh=600 resting=1",
            "UPDATE_EXHAUSTION player | pxp=1234 exh=600 resting=1",
        ]
    );
}

/// The stats dispatch (`0x6cf740`) after the record's store: an unheld member's health and level
/// move signal `UNIT_LEVEL` then `UNIT_HEALTH` to the member's token (`0x6cf777`, `0x6cf788`), its
/// pet guid's move `UNIT_PET` (`0x6cf876`), each reading the record at the call.
#[test]
fn an_unheld_members_stats_signal_its_token_from_the_handler() {
    use benilla_protocol::messages::PartyMemberStatsInfo;
    const MATE: u64 = 0x77;
    let Some(mut rig) = focused() else {
        return;
    };
    let list = super::characterization_tests::group_list(
        0,
        &[("Mate", MATE)],
        super::characterization_tests::ME,
        2,
    );
    let stats = |hp: u32, level: u16, pet: u64| SessionEvent::PartyMemberStats {
        guid: MATE,
        full: false,
        info: Box::new(PartyMemberStatsInfo {
            cur_hp: Some(hp),
            level: Some(level),
            pet_guid: Some(pet),
            ..Default::default()
        }),
    };
    rig.packets(vec![list, stats(100, 10, 0)], 2);
    let seen = rig.packets(vec![stats(50, 11, 0xF140_0000_0000_0099)], 2);
    assert_eq!(
        pin(
            &seen,
            &["UNIT_LEVEL", "UNIT_HEALTH", "UNIT_PET"],
            &["party1"]
        ),
        vec![
            "UNIT_LEVEL party1 | party1=Mate",
            "UNIT_HEALTH party1 | party1=Mate",
            "UNIT_PET party1 | party1=Mate",
        ]
    );
}

/// A `SMSG_PARTY_MEMBER_STATS` delta whose mask high bit toggles with the STATUS bit clear moves
/// only the record's status bit `0x20` (`0x6cfad2`): the dispatch tests the packet mask
/// (`0x6cf743`), so no `UNIT_HEALTH` or power event fires.
#[test]
fn a_stats_mask_high_bit_toggle_fires_no_unit_health() {
    use benilla_protocol::messages::PartyMemberStatsInfo;
    const MATE: u64 = 0x77;
    let Some(mut rig) = focused() else {
        return;
    };
    let list = super::characterization_tests::group_list(
        0,
        &[("Mate", MATE)],
        super::characterization_tests::ME,
        2,
    );
    let stats =
        |full: bool, status: Option<u16>, bit_20: Option<bool>| SessionEvent::PartyMemberStats {
            guid: MATE,
            full,
            info: Box::new(PartyMemberStatsInfo {
                status,
                status_bit_20: bit_20,
                ..Default::default()
            }),
        };
    rig.packets(vec![list, stats(true, Some(1), Some(false))], 2);
    let seen = rig.packets(vec![stats(false, None, Some(true))], 2);
    assert_eq!(
        pin(
            &seen,
            &["UNIT_HEALTH", "UNIT_MANA", "UNIT_DISPLAYPOWER"],
            &["party1"]
        ),
        Vec::<String>::new(),
        "a bit-31-only delta fires no status signal"
    );
}

/// The unit script watch exists only for a registered unit (`0x614190` from `0x720960`): the
/// target and focus hear their health (`0x60c240`), a player only `"npc"` names hears none. The
/// player flags type handler is no watch (`0x6e1c20` -> `0x6e107a`): it signals `"npc"` too.
#[test]
fn a_unit_only_npc_names_hears_no_watch_but_its_player_flags() {
    let Some(mut rig) = focused() else {
        return;
    };
    rig.app
        .world_mut()
        .insert_resource(crate::windows::session::InteractTarget(
            Some(OTHER),
            Vec::new(),
        ));
    let seen = rig.packets(
        vec![
            values(MOB, &[(FIELD_UNIT_HEALTH, 400)]),
            values(
                OTHER,
                &[(FIELD_UNIT_HEALTH, 300), (FIELD_PLAYER_FLAGS, 0x2)],
            ),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, &["UNIT_HEALTH", "PLAYER_FLAGS_CHANGED"], &[]),
        vec![
            "UNIT_HEALTH target",
            "UNIT_HEALTH focus",
            "PLAYER_FLAGS_CHANGED npc",
        ]
    );
}

/// A flags change (`0x73c567`) shares one queued `UNIT_AURA` with an aura update (`0x72fde8`).
#[test]
fn flags_queue_one_unit_aura_at_the_flush() {
    let Some(mut rig) = focused() else {
        return;
    };
    for flags in [0x0800_0000, 0] {
        let world = rig.app.world_mut();
        crate::net::handlers::dispatch(world, vec![values(MOB, &[(FIELD_UNIT_FLAGS, flags)])]);
        assert!(world
            .non_send_resource::<super::live::UniqueSignals>()
            .queued()
            .contains(&(MOB, "UNIT_AURA")));
        if flags == 0 {
            crate::net::handlers::dispatch(
                world,
                vec![SessionEvent::AuraUpdate(
                    benilla_protocol::messages::AuraUpdate {
                        unit: MOB,
                        all: true,
                        slots: vec![],
                    },
                )],
            );
        }
        rig.run(1);
        let seen = pin(&rig.take(), &["UNIT_AURA"], &[]);
        assert_eq!(seen, ["UNIT_AURA target", "UNIT_AURA focus"]);
    }
}

/// Our flags field's step (`0x73c330`): the own flags arm's regen edge first (`0x73c36f` ->
/// `0x728fc5`), then the reaction update's `UNIT_FACTION` (`0x73c4fe`), then the script watch's
/// `UNIT_FLAGS`.
#[test]
fn our_flags_step_runs_the_regen_edge_then_the_reaction_then_unit_flags() {
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT | 0x100)])],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_REGEN_DISABLED", "UNIT_FACTION", "UNIT_FLAGS"],
            &[]
        )
        .into_iter()
        .filter(|l| !l.starts_with("UNIT_FACTION ") || l == "UNIT_FACTION player")
        .collect::<Vec<_>>(),
        vec![
            "PLAYER_REGEN_DISABLED",
            "UNIT_FACTION player",
            "UNIT_FLAGS player"
        ]
    );
}

/// Our level's type handler ahead of its script watch (`0x6d66e0`): `SPELLS_CHANGED` (`0x6d66fd`)
/// and `PVPQUEUE_ANYWHERE_UPDATE_AVAILABLE` (`0x6d6715`) ahead of `UNIT_LEVEL`.
#[test]
fn our_level_watch_runs_ahead_of_unit_level() {
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_LEVEL, 70)])], 2);
    assert_eq!(
        pin(
            &seen,
            &[
                "SPELLS_CHANGED",
                "PVPQUEUE_ANYWHERE_UPDATE_AVAILABLE",
                "UNIT_LEVEL"
            ],
            &[]
        ),
        vec![
            "SPELLS_CHANGED",
            "PVPQUEUE_ANYWHERE_UPDATE_AVAILABLE",
            "UNIT_LEVEL player",
        ]
    );
}

/// The PvP byte's handler runs the reaction (`0x728d20` -> `0x724dad`) ahead of the form byte's
/// watch (`0x6da130`), so one block moving both fires `UNIT_FACTION` before
/// `UPDATE_SHAPESHIFT_FORM`.
#[test]
fn the_pvp_bytes_reaction_runs_ahead_of_the_form_watch() {
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[(
            benilla_protocol::field::FIELD_UNIT_BYTES_2,
            0x0100_0100,
        )])],
        2,
    );
    assert_eq!(
        pin(&seen, &["UNIT_FACTION", "UPDATE_SHAPESHIFT_FORM"], &[])
            .into_iter()
            .filter(|l| !l.starts_with("UNIT_FACTION ") || l == "UNIT_FACTION player")
            .collect::<Vec<_>>(),
        vec!["UNIT_FACTION player", "UPDATE_SHAPESHIFT_FORM"]
    );
}

/// The chosen title's name update (`0x6cdd87`) runs at its field, never ahead of `PLAYER_FLAGS`'
/// signal (`0x6e107a`).
#[test]
fn our_title_name_update_runs_at_its_field() {
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[
            (benilla_protocol::field::FIELD_PLAYER_CHOSEN_TITLE, 1),
            (FIELD_PLAYER_FLAGS, 0x2),
        ])],
        2,
    );
    assert_eq!(
        pin(&seen, &["PLAYER_FLAGS_CHANGED", "UNIT_NAME_UPDATE"], &[])
            .into_iter()
            .filter(|l| l != "UNIT_NAME_UPDATE target" && l != "UNIT_NAME_UPDATE focus")
            .collect::<Vec<_>>(),
        vec!["PLAYER_FLAGS_CHANGED player", "UNIT_NAME_UPDATE player"]
    );
}

/// `GetBillingTimeRested` reads the session's value at the call (`0x511c40`), and
/// `IsXPUserDisabled` our object's `PLAYER_FLAGS` bit 25 (`0x614140`).
#[test]
fn the_billing_and_xp_flag_verbs_read_at_the_call() {
    let Some(mut rig) = focused() else {
        return;
    };
    let ask = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>("return GetBillingTimeRested() .. '/' .. tostring(IsXPUserDisabled())")
                .unwrap()
        })
        .expect("a VM")
    };
    assert_eq!(ask(&mut rig), "0/false");
    rig.app
        .world_mut()
        .insert_resource(benilla_session::net::BillingTimeRested(90));
    rig.packets(vec![self_values(&[(FIELD_PLAYER_FLAGS, 0x0200_0000)])], 2);
    assert_eq!(ask(&mut rig), "90/true");
}

/// The stats dispatch's pet model arm (`0x6cf8a8` -> `0x512b50` -> `0x618110`): unique
/// `UNIT_PORTRAIT_UPDATE` (`0x61814e`) then `UNIT_MODEL_CHANGED` (`0x618161`) to the pet's token.
#[test]
fn a_members_pet_model_signals_portrait_then_model() {
    use benilla_protocol::messages::PartyMemberStatsInfo;
    const MATE: u64 = 0x77;
    const MATE_PET: u64 = 0xF140_0000_0000_0099;
    let Some(mut rig) = focused() else {
        return;
    };
    let list = super::characterization_tests::group_list(
        0,
        &[("Mate", MATE)],
        super::characterization_tests::ME,
        2,
    );
    let stats = |model: u16| SessionEvent::PartyMemberStats {
        guid: MATE,
        full: false,
        info: Box::new(PartyMemberStatsInfo {
            pet_guid: Some(MATE_PET),
            pet_model_id: Some(model),
            ..Default::default()
        }),
    };
    rig.packets(vec![list, stats(100)], 2);
    let seen = rig.packets(vec![stats(200)], 2);
    assert_eq!(
        pin(&seen, &["UNIT_PORTRAIT_UPDATE", "UNIT_MODEL_CHANGED"], &[]),
        vec![
            "UNIT_PORTRAIT_UPDATE partypet1",
            "UNIT_MODEL_CHANGED partypet1",
        ]
    );
}

/// `SMSG_UPDATE_INSTANCE_ENCOUNTER_UNIT`'s engage fires `INSTANCE_ENCOUNTER_ENGAGE_UNIT` inside its
/// handler (`0x5eddd0` -> `0x5ed863`), ahead of a packet behind it in the same frame.
#[test]
fn an_encounter_engage_fires_inside_its_handler() {
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::EncounterUnit {
                update: benilla_protocol::messages::EncounterUnitUpdate::Engage {
                    guid: MOB,
                    priority: 0,
                },
            },
            self_values(&[(FIELD_UNIT_FLAGS, IN_COMBAT)]),
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["INSTANCE_ENCOUNTER_ENGAGE_UNIT", "UNIT_FLAGS"],
            &[]
        )
        .into_iter()
        .filter(|l| l == "INSTANCE_ENCOUNTER_ENGAGE_UNIT" || l == "UNIT_FLAGS player")
        .collect::<Vec<_>>(),
        vec!["INSTANCE_ENCOUNTER_ENGAGE_UNIT", "UNIT_FLAGS player"]
    );
}

/// Our AFK bit and our rest byte in one block (an AFK player entering an inn): the player flags
/// watcher's signal, then the rest state's `UPDATE_EXHAUSTION` (`0x6e107a`, `0x6da63a`), and the
/// frames after it return, though the exhaustion tick's offset is `0 / 0` with no next-level XP.
#[test]
fn our_afk_and_rest_byte_in_one_block_fire_in_field_order_and_settle() {
    use benilla_protocol::field::FIELD_PLAYER_BYTES_2;
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_BYTES_2, 0x0100_0000),
            (FIELD_PLAYER_FLAGS, 0x2),
        ])],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_FLAGS_CHANGED", "UPDATE_EXHAUSTION"],
            &["resting"]
        ),
        vec![
            "PLAYER_FLAGS_CHANGED player | resting=nil",
            "UPDATE_EXHAUSTION | resting=nil",
        ]
    );
}

/// The player block's watches run ahead of the quest log window's: the rest state's
/// `UPDATE_EXHAUSTION` (`PLAYER_BYTES_2`, `0x6da63a`) before `UNIT_QUEST_LOG_CHANGED` (`0x60c280`).
#[test]
fn our_rest_state_watch_runs_ahead_of_the_quest_log_watch() {
    use benilla_protocol::field::{FIELD_PLAYER_BYTES_2, FIELD_PLAYER_QUEST_LOG_1_1};
    let Some(mut rig) = focused() else {
        return;
    };
    let seen = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_BYTES_2, 0x0100_0000),
            (FIELD_PLAYER_QUEST_LOG_1_1, 7),
        ])],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["UPDATE_EXHAUSTION", "UNIT_QUEST_LOG_CHANGED"],
            &["resting"]
        ),
        vec![
            "UPDATE_EXHAUSTION | resting=nil",
            "UNIT_QUEST_LOG_CHANGED player | resting=nil",
        ]
    );
}

/// A frame logging `PLAYER_TARGET_CHANGED` with `UnitGUID("target")` at the event, and `UNIT_HEALTH`
/// with its unit.
const TARGET_LOGGER: &str = "TARGET_LOG = {} if not TARGET_LOGGER then     TARGET_LOGGER = CreateFrame('Frame')     for _, e in ipairs({'PLAYER_TARGET_CHANGED', 'UNIT_HEALTH'}) do TARGET_LOGGER:RegisterEvent(e) end     TARGET_LOGGER:SetScript('OnEvent', function(_, e, u)     TARGET_LOG[#TARGET_LOG + 1] = e .. ' ' .. tostring(u or UnitGUID('target')) end) end";

/// `UnitGUID`'s string for `guid`.
fn guid_text(guid: u64) -> String {
    format!("0x{guid:016X}")
}

/// What [`TARGET_LOGGER`] saw while `write` ran, the writer alone, with no frame around it.
fn at_the_write(rig: &mut Rig, write: impl FnOnce(&mut bevy::prelude::World)) -> Vec<String> {
    break_log(rig, TARGET_LOGGER);
    write(rig.app.world_mut());
    super::live::with_live_world(rig.app.world_mut(), |s| {
        let log = s
            .eval::<Option<Vec<String>>>("local l = TARGET_LOG TARGET_LOG = {} return l")
            .unwrap();
        log.unwrap_or_default()
    })
    .expect("a VM")
}

/// `entity`'s pick under the cursor, as the press latched it.
fn press_on(
    world: &mut bevy::prelude::World,
    entity: Option<bevy::prelude::Entity>,
    guid: Option<u64>,
) {
    world.insert_resource(crate::target::PressPick {
        hovered: crate::target::Hovered {
            target: entity,
            guid,
            distance: 6.0,
            ..Default::default()
        },
        ..Default::default()
    });
}

/// The world click's select runs the setter's tail at its write (`0x524bf0` -> `0x524f54`): the
/// event has fired, reading the new target, when the click's step returns; a click on empty world
/// deselects through the same tail.
#[test]
fn a_world_click_fires_player_target_changed_inside_its_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    let other = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&OTHER];
    let log = at_the_write(&mut rig, |world| {
        press_on(world, Some(other), Some(OTHER));
        world.write_message(benilla_world::interact::WorldClick);
        crate::target::click::select_on_click(world);
    });
    assert_eq!(
        log,
        vec![format!("PLAYER_TARGET_CHANGED {}", guid_text(OTHER))]
    );
    let log = at_the_write(&mut rig, |world| {
        press_on(world, None, None);
        world.write_message(benilla_world::interact::WorldClick);
        crate::target::click::select_on_click(world);
    });
    assert_eq!(log, vec!["PLAYER_TARGET_CHANGED nil"]);
}

/// A plate's left click selects its unit through the setter, its tail inside the click's step.
#[test]
fn a_plate_click_fires_player_target_changed_inside_its_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    let other = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&OTHER];
    let log = at_the_write(&mut rig, |world| {
        crate::target::click::plate_click(world, other, false);
    });
    assert_eq!(
        log,
        vec![format!("PLAYER_TARGET_CHANGED {}", guid_text(OTHER))]
    );
}

/// A live plate bound to `guid` in the VM, as the plate driver's sync binds it, laid out at the
/// screen's middle; the plate's frame is the global `PLATE`.
fn bind_plate(rig: &mut Rig, guid: u64) {
    sync_plate(rig, guid, 12);
}

/// The plate driver's sync of `guid`'s plate, its state's level at `level`; binds it the first time.
fn sync_plate(rig: &mut Rig, guid: u64, level: u32) {
    use benilla_ui::script::{PlateGeometry, PlateState, PlateVisit};
    super::live::with_live_world(rig.app.world_mut(), |s| {
        let geometry = PlateGeometry {
            width: 128.0,
            height: 32.0,
            bar_off_x: 4.0,
            bar_off_y: 4.0,
            bar_width: 103.0,
            bar_height: 9.0,
            level_off_x: 11.8,
            level_off_y: 9.1,
            skull_size: 12.8,
            raid_size: 25.6,
            flash_width: 140.8,
            flash_height: 37.1,
            flash_off_x: -1.3,
            flash_off_y: -8.3,
            elite_width: 37.6,
            elite_height: 27.5,
            elite_off_x: 3.8,
            elite_off_y: -1.3,
            cast_off: 4.0,
            cast_icon_size: 12.8,
            name_height: 12.8,
            level_height: 11.0,
            shadow_offset: 1.0,
        };
        let state = PlateState {
            key: guid,
            top_centre: (400.0, 400.0),
            health: 30.0,
            max_health: 40.0,
            bar_colour: [1.0, 0.0, 0.0],
            name: "Other".into(),
            level: Some(level),
            skull: false,
            level_colour: [1.0, 1.0, 0.0],
            elite: false,
            raid_icon: None,
            alpha: 1.0,
            lit: false,
            target: false,
            depth: 10.0,
            cast: None,
            threat: 0,
        };
        let walk = [PlateVisit {
            key: guid,
            state: Some(0),
        }];
        s.sync_nameplates(geometry, &walk, &[state]);
        s.resolve();
        s.run(
            r#"PLATE = nil
               for _, p in ipairs({ WorldFrame:GetChildren() }) do
                   local r = select(2, p:GetRegions())
                   if p:IsShown() and r and r.GetTexture
                       and r:GetTexture() == [[Interface\Tooltips\Nameplate-Border]] then
                       PLATE = p
                   end
               end
               assert(PLATE, "the bound plate is a shown WorldFrame child")"#,
        )
        .unwrap();
    })
    .expect("a VM");
}

/// The level text of the plate `PLATE`, with the world lent.
fn plate_level_text(rig: &mut Rig) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("return (select(8, PLATE:GetRegions()):GetText())")
            .unwrap()
    })
    .expect("a VM")
}

/// Another unit's level handler (`0x72e3a0`) rewrites its plate's level inside the values update
/// (`0x72e425` -> `0x98ef10`), with no walk between; a walk alone keeps the seat as written.
#[test]
fn a_units_level_move_rewrites_its_plates_level_at_the_values_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    bind_plate(&mut rig, OTHER);
    assert_eq!(plate_level_text(&mut rig), "12");
    sync_plate(&mut rig, OTHER, 40);
    assert_eq!(plate_level_text(&mut rig), "12", "a walk keeps the seat");
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(OTHER, &[(FIELD_UNIT_LEVEL, 75)])],
    );
    assert_eq!(plate_level_text(&mut rig), "75", "at the step");
}

/// Our level's handler sets the levels flag (`0x6d6709` -> `0x7153a0`): the driver's next walk
/// rewrites every held plate's level from its state (`0x72576e` -> `0x725778`) and clears the flag
/// after the walk (`0x4f90bb` -> `0x7153a0`), so the walk after writes none.
#[test]
fn our_level_move_refreshes_every_held_plate_at_the_next_walk() {
    let Some(mut rig) = focused() else {
        return;
    };
    let world = rig.app.world_mut();
    aim_plate_camera(world);
    drive_plates(world);
    // Every shown plate's level seat overwritten by a script, then read back.
    let mark = |world: &mut bevy::prelude::World| {
        super::live::with_live_world(world, |s| {
            s.run(
                "for _, p in ipairs({ WorldFrame:GetChildren() }) do
                     local r = select(8, p:GetRegions())
                     if p:IsShown() and r and r.SetText then r:SetText('x') end
                 end",
            )
            .unwrap();
        })
        .expect("a VM");
    };
    let read = |world: &mut bevy::prelude::World| {
        super::live::with_live_world(world, |s| {
            s.eval::<Vec<String>>(
                "local t = {}
                 for _, p in ipairs({ WorldFrame:GetChildren() }) do
                     local r = select(8, p:GetRegions())
                     if p:IsShown() and r and r.GetText then t[#t + 1] = r:GetText() end
                 end
                 return t",
            )
            .unwrap()
        })
        .expect("a VM")
    };
    let due = |world: &mut bevy::prelude::World| {
        super::live::with_live_world(world, |s| s.nameplate_levels()).expect("a VM")
    };
    assert_eq!(read(world).len(), 2, "the driver bound both plates");
    mark(world);
    // Within ten levels of both units, so neither plate skulls.
    crate::net::handlers::dispatch(world, vec![self_values(&[(FIELD_UNIT_LEVEL, 75)])]);
    assert!(due(world), "our level move sets the flag");
    assert_eq!(read(world), ["x", "x"], "no write before the walk");
    drive_plates(world);
    assert_eq!(read(world), ["80", "80"], "the walk under the flag");
    assert!(!due(world), "the driver cleared the flag after its walk");
    mark(world);
    drive_plates(world);
    assert_eq!(read(world), ["x", "x"], "the walk after writes none");
}

/// The level type handler (`0x730050` -> `0x72e3a0`) runs ahead of the object's own watches
/// (`0x4d5661` before `0x4d567b`): the unit's `UNIT_LEVEL` handler reads its plate's new level.
#[test]
fn a_units_plate_holds_its_new_level_when_unit_level_fires() {
    let Some(mut rig) = focused() else {
        return;
    };
    bind_plate(&mut rig, MOB);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "SEEN = nil
             local f = CreateFrame('Frame')
             f:RegisterEvent('UNIT_LEVEL')
             f:SetScript('OnEvent', function(_, _, unit)
                 if unit == 'target' then
                     SEEN = (select(8, PLATE:GetRegions()):GetText())
                 end
             end)",
        )
        .unwrap();
    })
    .expect("a VM");
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(MOB, &[(FIELD_UNIT_LEVEL, 75)])],
    );
    let seen = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Option<String>>("return SEEN").unwrap()
    })
    .expect("a VM");
    assert_eq!(
        seen.as_deref(),
        Some("75"),
        "UNIT_LEVEL read the written seat"
    );
}

/// A world camera 12 yards off the held units, looking at them, so the plate driver walks both.
fn aim_plate_camera(world: &mut bevy::prelude::World) {
    use bevy::prelude::*;
    let other = world.resource::<benilla_session::net::GuidIndex>().0[&OTHER];
    let at = world.get::<Transform>(other).expect("placed").translation;
    let mut camera = Camera::default();
    camera.computed.clip_from_view = Mat4::perspective_infinite_reverse_rh(1.0, 800.0 / 600.0, 0.1);
    camera.computed.target_info = Some(bevy::camera::RenderTargetInfo {
        physical_size: UVec2::new(800, 600),
        scale_factor: 1.0,
    });
    let pose = Transform::from_translation(at + Vec3::new(0.0, 2.0, 12.0))
        .looking_at(at + Vec3::Y * 2.0, Vec3::Y);
    let held: Vec<Entity> = world
        .query_filtered::<Entity, With<benilla_world::view::WorldCamera>>()
        .iter(world)
        .collect();
    for entity in held {
        world.despawn(entity);
    }
    world.spawn((camera, pose, benilla_world::view::WorldCamera));
    let mut mode = world.resource_mut::<crate::units::vplates::VPlateMode>();
    (mode.enemies, mode.friends) = (true, true);
}

/// The plate driver's frame.
fn drive_plates(world: &mut bevy::prelude::World) {
    world
        .run_system_cached(crate::units::vplates::drive_vplates)
        .expect("the driver runs");
}

/// The plate driver lends the `World` around the plates' handlers: a plate's `OnShow` and `OnHide`
/// run at the show and the hide inside the world render's plate step (`0x7256f9`, `0x725870`), so
/// a verb one calls acts before the driver returns.
#[test]
fn the_plate_driver_runs_a_plates_handlers_with_the_world_lent() {
    use bevy::prelude::*;
    let Some(mut rig) = focused() else {
        return;
    };
    let world = rig.app.world_mut();
    aim_plate_camera(world);
    let live = |world: &mut World| {
        super::live::with_live_world(world, |s| s.nameplates_live()).expect("a VM")
    };
    let selected = |world: &mut World| world.resource::<crate::target::Selection>().guid;
    let mode = |world: &mut World, on: bool| {
        let mut mode = world.resource_mut::<crate::units::vplates::VPlateMode>();
        (mode.enemies, mode.friends) = (on, on);
    };
    let drive = |world: &mut World| {
        world
            .run_system_cached(crate::units::vplates::drive_vplates)
            .expect("the driver runs");
    };
    mode(world, true);
    drive(world);
    assert!(live(world), "the driver bound a plate");
    assert_eq!(selected(world), Some(MOB));
    super::live::with_live_world(world, |s| {
        s.run(
            "for _, p in ipairs({ WorldFrame:GetChildren() }) do                  p:SetScript('OnHide', function() ClearTarget() HID = UnitExists('target') or 'none' end)                  p:SetScript('OnShow', function() ClearTarget() SHOWN = UnitExists('target') or 'none' end)              end",
        )
        .unwrap();
    });
    // Plates off: the driver's retire hides each plate, and the handler's verb acts inside it.
    mode(world, false);
    drive(world);
    assert!(!live(world));
    assert_eq!(
        selected(world),
        None,
        "OnHide cleared the target in its call"
    );
    let mob = world.resource::<benilla_session::net::GuidIndex>().0[&MOB];
    *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(mob),
        guid: Some(MOB),
        ..Default::default()
    };
    // Plates on again: the driver's sync shows a pooled plate, its handler inside the sync.
    mode(world, true);
    drive(world);
    assert!(live(world));
    assert_eq!(
        selected(world),
        None,
        "OnShow cleared the target in its call"
    );
    let read = super::live::with_live_world(world, |s| {
        s.eval::<(String, String)>("return HID, SHOWN").unwrap()
    })
    .expect("a VM");
    assert_eq!(
        read,
        ("none".to_string(), "none".to_string()),
        "each read the cleared target"
    );
}

/// A right-click's interact selects first (`0x524bf0`), its tail inside the click's step.
#[test]
fn a_right_click_fires_player_target_changed_inside_its_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    let other = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&OTHER];
    let log = at_the_write(&mut rig, |world| {
        press_on(world, Some(other), Some(OTHER));
        world.write_message(benilla_world::interact::WorldRightClick);
        bevy::ecs::system::RunSystemOnce::run_system_once(
            world,
            crate::target::click::act_on_right_click,
        )
        .unwrap();
    });
    assert_eq!(
        log,
        vec![format!("PLAYER_TARGET_CHANGED {}", guid_text(OTHER))]
    );
}

/// A loot close's queued deselect clears through the targeted clear and its tail (`0x5241b0`,
/// `0x524321`) inside the drain's step, and the targeted clear at a caller's step fires there.
#[test]
fn the_targeted_clears_fire_player_target_changed_inside_their_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    let log = at_the_write(&mut rig, |world| {
        world.write_message(crate::target::DeselectGuid(MOB));
        crate::target::click::clear_target_requests(world);
    });
    assert_eq!(log, vec!["PLAYER_TARGET_CHANGED nil"]);
    // One rig at a time holds the process.
    drop(rig);
    let Some(mut rig) = focused() else {
        return;
    };
    let log = at_the_write(&mut rig, |world| {
        assert!(crate::target::deselect_guid_now(world, MOB));
    });
    assert_eq!(log, vec!["PLAYER_TARGET_CHANGED nil"]);
}

/// `SMSG_CLEAR_TARGET` clears inside its handler (`0x5241b0`, argument 1): its
/// `PLAYER_TARGET_CHANGED` precedes the next packet's events, here the focus's `UNIT_HEALTH`.
#[test]
fn a_server_clear_target_fires_at_its_handler_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    break_log(&mut rig, TARGET_LOGGER);
    rig.packets(
        vec![
            SessionEvent::ClearTarget { guid: MOB },
            values(MOB, &[(FIELD_UNIT_HEALTH, 400)]),
        ],
        1,
    );
    let log = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("return TARGET_LOG").unwrap()
    })
    .expect("a VM");
    assert_eq!(log, vec!["PLAYER_TARGET_CHANGED nil", "UNIT_HEALTH focus"]);
}

/// A guid-only target the group no longer names is cleared by the ring's roster follow, its tail at
/// that step.
#[test]
fn a_roster_clear_fires_player_target_changed_inside_its_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    let log = at_the_write(&mut rig, |world| {
        *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
            target: None,
            guid: Some(0x0777),
            ..Default::default()
        };
        crate::target::ring::update_ring(world);
    });
    assert_eq!(log, vec!["PLAYER_TARGET_CHANGED nil"]);
}

/// `/assist` selects the target's target through the setter, its tail inside the ask's step.
#[test]
fn an_assist_fires_player_target_changed_inside_its_step() {
    let Some(mut rig) = focused() else {
        return;
    };
    let log = at_the_write(&mut rig, |world| {
        world.write_message(crate::target::AssistRequest { name: None });
        crate::target::assist_requests(world);
    });
    assert_eq!(
        log,
        vec![format!("PLAYER_TARGET_CHANGED {}", guid_text(OTHER))]
    );
}

/// Registers a spy that keeps, in the CVar `charzShutdown`, each shutdown event with whether a
/// target is held, so the log outlives its VM.
const SHUTDOWN_SPY: &str = "RegisterCVar('charzShutdown', '') local f = CreateFrame('Frame') \
    for _, e in ipairs({'PLAYER_TARGET_CHANGED', 'STOP_AUTOREPEAT_SPELL', 'PLAYER_FOCUS_CHANGED', \
      'TRADE_SKILL_CLOSE', 'PLAYER_LEAVING_WORLD', 'PLAYER_LOGOUT'}) do f:RegisterEvent(e) end \
    f:SetScript('OnEvent', function(_, e) SetCVar('charzShutdown', GetCVar('charzShutdown') .. e .. \
      (UnitExists('target') and '+' or '-') .. ' ') end)";

/// What [`SHUTDOWN_SPY`] kept.
fn shutdown_log(rig: &Rig) -> String {
    rig.app
        .world()
        .resource::<crate::host::cvars::Cvars>()
        .get("charzShutdown")
        .unwrap_or_default()
        .to_string()
}

/// A `/reload` opens its UI shutdown with the target clear (`0x528f63` -> `0x5241b0`), sending and
/// firing with the object manager up, then cancels a running auto-repeat (`0x528f76`), ahead of the
/// focus clear (`0x528f89`), the trade cancel (`0x528f91`) and the trade skill close (`0x528f96`);
/// its world leave zeroes the last target (`0x528e7a`). With no target the leg is skipped, the
/// auto-repeat's cancel with it (`0x528f52`).
#[test]
fn a_reload_clears_the_target_ahead_of_the_focus() {
    for targeted in [true, false] {
        let Some((mut rig, rx)) = focused_tapped() else {
            return;
        };
        let world = rig.app.world_mut();
        if !targeted {
            super::live::with_live_world(world, |s| s.run("ClearTarget()"))
                .expect("a VM")
                .expect("the clear runs");
        }
        let me = world.resource::<benilla_session::net::GuidIndex>().0
            [&super::characterization_tests::ME];
        if targeted {
            world
                .entity_mut(me)
                .insert(crate::units::creature_anim::Engaged(MOB));
        }
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(5019);
        super::live::with_live_world(world, |s| s.run(SHUTDOWN_SPY))
            .expect("a VM")
            .expect("the spy loads");
        rx.try_iter().count();
        rig.reload();
        let sent: Vec<String> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::SetSelection { guid } => Some(format!("selection {guid:#x}")),
                ClientCommand::AttackStop => Some("attack stop".to_string()),
                ClientCommand::CancelAutoRepeat => Some("cancel auto repeat".to_string()),
                ClientCommand::CancelTrade => Some("cancel trade".to_string()),
                _ => None,
            })
            .collect();
        let rest = "PLAYER_FOCUS_CHANGED- TRADE_SKILL_CLOSE- PLAYER_LEAVING_WORLD- PLAYER_LOGOUT- ";
        let world = rig.app.world();
        let repeat = world.resource::<crate::spell::AutoRepeatActive>().0;
        if targeted {
            assert_eq!(
                shutdown_log(&rig),
                format!("PLAYER_TARGET_CHANGED- STOP_AUTOREPEAT_SPELL- {rest}")
            );
            // 12340 stops the attack ahead of the select (`0x5242b4`, `0x524311`): the shared
            // clear's order, not this step's.
            let mut clear = sent[..2].to_vec();
            clear.sort();
            assert_eq!(clear, ["attack stop", "selection 0x0"]);
            assert_eq!(sent[2..4], ["cancel auto repeat", "cancel trade"]);
            assert_eq!(repeat, None);
        } else {
            assert_eq!(shutdown_log(&rig), rest);
            assert!(sent.iter().all(|c| c == "cancel trade"), "{sent:?}");
            assert_eq!(repeat, Some(5019), "no target, no cancel");
        }
        let selection = world.resource::<crate::target::Selection>();
        assert_eq!((selection.guid, selection.last), (None, None));
        let held = super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<bool>("TargetLastTarget() return UnitExists('target') ~= nil")
        });
        assert!(!held.expect("a VM").expect("the chunk runs"));
    }
}

/// A `/reload`'s shutdown ends the repeat's pending record first (`0x528f76` -> `0x8075e2` ->
/// `0x806440` -> `0x806200`), its quiet end still reading the repeat on, then clears and stops it
/// (`0x8075fb`, `0x807609`) ahead of the focus clear (`0x528f89`); the target's
/// `PLAYER_TARGET_CHANGED` (`0x528f63` -> `0x5241b0`) comes first with the repeat still on.
#[test]
fn a_reload_ends_the_repeats_pending_record_before_the_stop() {
    const AUTO_SHOT: u32 = 75;
    const SHUTDOWN_REPEAT_SPY: &str = "RegisterCVar('charzShutdown', '') local f = CreateFrame('Frame') \
        for _, e in ipairs({'PLAYER_TARGET_CHANGED', 'UNIT_SPELLCAST_FAILED_QUIET', \
          'STOP_AUTOREPEAT_SPELL', 'PLAYER_FOCUS_CHANGED'}) do f:RegisterEvent(e) end \
        f:SetScript('OnEvent', function(_, e) SetCVar('charzShutdown', GetCVar('charzShutdown') .. e .. \
          (IsAutoRepeatAction(1) and '+' or '-') .. ' ') end)";
    let Some((mut rig, _rx)) = focused_tapped() else {
        return;
    };
    let world = rig.app.world_mut();
    world
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            0,
            benilla_protocol::messages::ActionButton {
                slot: 0,
                action: AUTO_SHOT,
                kind: benilla_protocol::messages::ACTION_KIND_SPELL,
            },
        );
    world
        .resource_mut::<crate::windows::action::PlayerActions>()
        .spells = [AUTO_SHOT].into();
    world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(AUTO_SHOT);
    world
        .resource_mut::<crate::spell::PendingCast>()
        .file(crate::spell::PendingRecord {
            target: MOB,
            ..crate::spell::PendingRecord::player(AUTO_SHOT, 4, super::characterization_tests::ME)
        });
    super::live::with_live_world(world, |s| s.run(SHUTDOWN_REPEAT_SPY))
        .expect("a VM")
        .expect("the spy loads");
    rig.reload();
    let world = rig.app.world();
    let log = world
        .resource::<crate::host::cvars::Cvars>()
        .get("charzShutdown")
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        log,
        "PLAYER_TARGET_CHANGED+ UNIT_SPELLCAST_FAILED_QUIET+ STOP_AUTOREPEAT_SPELL- \
         PLAYER_FOCUS_CHANGED- "
    );
    assert_eq!(world.resource::<crate::spell::AutoRepeatActive>().0, None);
    assert!(!world
        .resource::<crate::spell::PendingCast>()
        .records()
        .iter()
        .any(|r| r.spell_id == AUTO_SHOT));
}

/// The world leave keeps a group member targeted (`0x528de5`), so a logout's UI shutdown still
/// finds it: with the object manager gone (`0x406601`) its clear keeps it as the last target
/// (`0x528f58`), zeroes the target, and neither sends nor fires (`0x52428b`).
#[test]
fn a_logout_zeroes_a_group_members_target_silently() {
    let Some(mut rig) = pet_focused() else {
        return;
    };
    let world = rig.app.world_mut();
    let (tx, rx) = crossbeam_channel::unbounded();
    world.insert_resource(benilla_session::net::NetCommands(tx));
    let other = world.resource::<benilla_session::net::GuidIndex>().0[&OTHER];
    *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(other),
        guid: Some(OTHER),
        ..Default::default()
    };
    rig.run(1);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(SHUTDOWN_SPY))
        .expect("a VM")
        .expect("the spy loads");
    rx.try_iter().count();
    super::lifecycle::end_ui_session(rig.app.world_mut());
    let selection = rig.app.world().resource::<crate::target::Selection>();
    assert_eq!((selection.guid, selection.last), (None, Some(OTHER)));
    assert!(!rx
        .try_iter()
        .any(|c| matches!(c, ClientCommand::SetSelection { .. })));
    assert!(!shutdown_log(&rig).contains("PLAYER_TARGET_CHANGED"));
}

/// The hidden UI retires every plate (`0x72b0a0`), and shows them again with the flag.
#[test]
fn a_hidden_ui_retires_the_plates() {
    let Some(mut rig) = focused() else {
        return;
    };
    let world = rig.app.world_mut();
    aim_plate_camera(world);
    for shown in [true, false, true] {
        world.resource_mut::<super::WorldUiShown>().0 = shown;
        drive_plates(world);
        let live = super::live::with_live_world(world, |s| s.nameplates_live()).expect("a VM");
        assert_eq!(live, shown);
    }
}
