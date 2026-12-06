//! Characterization of the aura cancels', the companion dismiss's, the equipment sets' and the pet
//! menu's timing (#1392, batch 5): in which frame each verb's packet goes out, read off the
//! `login_full` tap, the events its call raises, and what the companion page's booth holds.

use benilla_protocol::field::{
    FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_OWNER, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
    FIELD_UNIT_BYTES_2, FIELD_UNIT_SUMMON, FIELD_UNIT_SUMMONEDBY,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::messages::{AuraRecord, AuraUpdate, EquipmentSet};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, self_values, Rig, Seen, ME, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;
use crate::portrait::CompanionBooth;

/// Mark of the Wild, a cancelable buff.
const MARK: u32 = 1126;
/// Brown Horse (458) rides creature 284.
const HORSE: u32 = 458;
const HORSE_CREATURE: u32 = 284;
/// A creature no record names.
const UNCACHED_CREATURE: u32 = 7385;
/// Our main-hand weapon and our pet.
const BLADE: u64 = 0x4000_0000_0000_0701;
const PET: u64 = 0xF140_0000_0100_0003;

/// Run `chunk` with the `World` lent, as a script call between frames runs, and what the observer
/// saw inside it.
fn lua(rig: &mut Rig, chunk: &str) -> Vec<Seen> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(chunk)?;
        s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
    })
    .expect("a VM")
    .expect("the chunk runs")
    .iter()
    .map(|l| Seen::parse(l))
    .collect()
}

/// A short name for each command this file's verbs send, in the order sent; the rest are dropped.
fn sent(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::CancelAura { spell_id } => Some(format!("cancel {spell_id}")),
            ClientCommand::CancelTempEnchantment { slot } => Some(format!("unenchant {slot}")),
            ClientCommand::DismissCritter { .. } => Some("dismiss critter".into()),
            ClientCommand::EquipmentSetSave(set) => Some(format!("save {}", set.name)),
            ClientCommand::EquipmentSetDelete { guid } => Some(format!("delete {guid:#x}")),
            ClientCommand::EquipmentSetUse { .. } => Some("use".into()),
            ClientCommand::PetAbandon { .. } => Some("abandon".into()),
            ClientCommand::PetRename { name, .. } => Some(format!("rename {name}")),
            ClientCommand::PetAction { packed, .. } => Some(format!("pet action {packed:#010x}")),
            ClientCommand::CreatureQuery { entry, .. } => Some(format!("ask creature {entry}")),
            _ => None,
        })
        .collect()
}

/// Our own auras, each cancelable.
fn own_auras(slots: &[(u8, u32)]) -> SessionEvent {
    SessionEvent::AuraUpdate(AuraUpdate {
        unit: ME,
        all: false,
        slots: slots
            .iter()
            .map(|&(slot, spell_id)| {
                (
                    slot,
                    (spell_id != 0).then_some(AuraRecord {
                        spell_id,
                        flags: 0x11,
                        level: 80,
                        stacks: 1,
                        caster: None,
                        duration_ms: None,
                    }),
                )
            })
            .collect(),
    })
}

/// A weapon in our main hand carrying a temporary enchant (enchantment slot 1).
fn enchanted_main_hand() -> [SessionEvent; 2] {
    let main_hand = FIELD_PLAYER_INV_SLOT_HEAD + 15 * 2;
    [
        SessionEvent::ItemCreate {
            guid: BLADE,
            container: false,
            fields: ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, 25),
                (FIELD_ITEM_OWNER, ME as u32),
                (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
                (benilla_protocol::field::FIELD_ITEM_CONTAINED, ME as u32),
                (
                    benilla_protocol::field::FIELD_ITEM_CONTAINED + 1,
                    (ME >> 32) as u32,
                ),
                (FIELD_ITEM_ENCHANTMENT_1_1 + 3, 40),
            ])
            .into_created(ObjectType::Item),
        },
        self_values(&[
            (main_hand, BLADE as u32),
            (main_hand + 1, (BLADE >> 32) as u32),
        ]),
    ]
}

fn creature_answer(entry: u32, name: &str, display_id: u32) -> SessionEvent {
    SessionEvent::CreatureName {
        entry,
        name: Some(name.into()),
        subname: None,
        cursor_name: None,
        creature_type: None,
        pet_family: 0,
        rank: 0,
        type_flags: 0,
        display_id,
        civilian: false,
        racial_leader: false,
        modifiers: (0.0, 0.0),
        movement_id: 0,
    }
}

/// A tamed pet of ours, abandonable and renameable.
fn hunter_pet() -> [SessionEvent; 2] {
    [
        SessionEvent::ObjectCreate {
            guid: PET,
            kind: EntityKind::Unit,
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
                (2, 0x9),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 500),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 500),
                (benilla_protocol::field::FIELD_UNIT_LEVEL, 80),
                (benilla_protocol::field::FIELD_UNIT_PETNUMBER, 42),
                (FIELD_UNIT_SUMMONEDBY, ME as u32),
                (FIELD_UNIT_SUMMONEDBY + 1, (ME >> 32) as u32),
                (FIELD_UNIT_BYTES_2, 0x03 << 16),
            ])
            .into_created(ObjectType::Unit),
        },
        self_values(&[
            (FIELD_UNIT_SUMMON, PET as u32),
            (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
        ]),
    ]
}

/// The pet bar's packet, which seats the pet list's head.
fn pet_spells() -> SessionEvent {
    SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
        pet_guid: PET,
        ..Default::default()
    }))
}

/// `CancelUnitBuff` on a cancelable buff of ours: when `CMSG_CANCEL_AURA` goes out.
#[test]
fn cancel_unit_buff_sends_its_cancel() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![own_auras(&[(0, MARK)])], 2);
    sent(&rx);
    lua(&mut rig, r#"CancelUnitBuff("player", 1)"#);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["cancel 1126"], "sent by the frame's drain");
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// `CancelItemTempEnchantment` on an enchanted main hand, then `CancelUnitBuff`, in one call: when
/// each goes out and in which order.
#[test]
fn a_temp_enchant_cancel_and_a_buff_cancel_in_one_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut packets = enchanted_main_hand().to_vec();
    packets.push(own_auras(&[(0, MARK)]));
    rig.packets(packets, 2);
    sent(&rx);
    lua(
        &mut rig,
        r#"CancelItemTempEnchantment(1) CancelUnitBuff("player", 1)"#,
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        ["cancel 1126", "unenchant 15"],
        "the drain sends the aura cancels ahead of the enchant cancels"
    );
}

/// `SetTracking()` with a tracking spell up: when its aura cancel goes out.
#[test]
fn set_tracking_with_no_argument_cancels_the_tracking_aura() {
    const FIND_MINERALS: u32 = 2580;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::unit_auras::TrackingSpell>()
        .0 = FIND_MINERALS;
    sent(&rx);
    lua(&mut rig, "SetTracking()");
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["cancel 2580"]);
}

/// `DismissCompanion("MOUNT")` while riding: when the mount's aura cancel goes out.
#[test]
fn dismiss_companion_cancels_the_ridden_mount() {
    let book = SessionEvent::SpellBook {
        spell_ids: vec![HORSE],
        cooldowns: Vec::new(),
    };
    let Some((mut rig, rx)) = Rig::login_tapped(vec![book], &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            creature_answer(HORSE_CREATURE, "Brown Horse", 2404),
            own_auras(&[(3, HORSE)]),
        ],
        2,
    );
    sent(&rx);
    lua(&mut rig, r#"DismissCompanion("MOUNT")"#);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["cancel 458"]);
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// The server's set list, one set named by the server.
fn set_list() -> SessionEvent {
    let mut items = [0u64; 19];
    items[15] = BLADE;
    SessionEvent::EquipmentSetList(vec![EquipmentSet {
        guid: 0x500,
        id: 0,
        name: "Tank".into(),
        icon: "INV_Sword_04".into(),
        items,
    }])
}

/// The equipment manager's save, use and delete: when each packet goes out, against the events its
/// call raises.
#[test]
fn the_equipment_set_verbs_send_their_packets() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut packets = enchanted_main_hand().to_vec();
    packets.push(set_list());
    rig.packets(packets, 2);
    lua(&mut rig, r#"SetCVar("equipmentManager", "1")"#);
    rig.run(1);
    sent(&rx);
    let events = &[
        "EQUIPMENT_SETS_CHANGED",
        "EQUIPMENT_SWAP_PENDING",
        "EQUIPMENT_SWAP_FINISHED",
    ];

    let inside = lua(&mut rig, r#"SaveEquipmentSet("Tank", 1)"#);
    assert_eq!(pin(&inside, events, &[]), ["EQUIPMENT_SETS_CHANGED"]);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["save Tank"]);

    let inside = lua(&mut rig, r#"UseEquipmentSet("Tank")"#);
    assert_eq!(pin(&inside, events, &[]), ["EQUIPMENT_SWAP_PENDING"]);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["use"]);
    let seen = rig.packets(vec![SessionEvent::EquipmentSetUseResult { result: 0 }], 1);
    assert_eq!(
        pin(&seen, events, &[]),
        ["EQUIPMENT_SWAP_FINISHED true Tank"]
    );

    let inside = lua(&mut rig, r#"DeleteEquipmentSet("Tank")"#);
    assert_eq!(pin(&inside, events, &[]), ["EQUIPMENT_SETS_CHANGED"]);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["delete 0x500"]);
}

/// The sets a `/reload`'s new VM holds: the list the server sent before it.
#[test]
fn a_reload_keeps_the_equipment_sets() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![set_list()], 2);
    let sets = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>(
                "return GetNumEquipmentSets() .. ' ' .. tostring((GetEquipmentSetInfo(1)))",
            )
        })
        .expect("a VM")
        .expect("the read runs")
    };
    assert_eq!(sets(&mut rig), "1 Tank");
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run("ReloadUI()")
        .unwrap();
    rig.run(4);
    let at_login: Vec<String> = rig
        .take()
        .iter()
        .filter(|s| s.event == "PLAYER_LOGIN")
        .map(|s| s.verbs.get("sets").cloned().unwrap_or_default())
        .collect();
    assert_eq!(
        at_login,
        ["0"],
        "PLAYER_LOGIN runs ahead of the drain's reseed"
    );
    assert_eq!(sets(&mut rig), "1 Tank");
}

/// The pet menu's verbs with the `World` lent: each sends inside its call, the dismiss raising
/// `PET_DISMISS_START` there (`0x5d4900`, `0x5d46f0`, `0x5d5670`).
#[test]
fn the_pet_menu_verbs_send_inside_their_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut packets = hunter_pet().to_vec();
    packets.push(pet_spells());
    rig.packets(packets, 3);
    sent(&rx);
    let inside = lua(&mut rig, r#"PetRename("Rex") PetDismiss() PetAbandon()"#);
    assert_eq!(
        pin(&inside, &["PET_DISMISS_START"], &[]),
        ["PET_DISMISS_START 10000"]
    );
    assert_eq!(
        sent(&rx),
        ["rename Rex", "pet action 0x07000003", "abandon"],
        "sent inside the call, in call order"
    );
    rig.run(2);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "and never again from a frame"
    );
}

/// The companion page's booth: the display and facing it holds.
fn booth(rig: &Rig) -> (Option<u32>, f32) {
    let b = rig.app.world().resource::<CompanionBooth>();
    (b.display_id, b.yaw)
}

/// `SetCreature` on the companion pane with the creature's record cached: when the booth takes its
/// display and the pane's facing.
#[test]
fn the_companion_booth_follows_set_creature() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![creature_answer(HORSE_CREATURE, "Brown Horse", 2404)],
        2,
    );
    sent(&rx);
    lua(
        &mut rig,
        "CompanionModelFrame:SetCreature(284) CompanionModelFrame:SetFacing(1.25)",
    );
    assert_eq!(booth(&rig), (None, 0.61), "the booth reads in the frame");
    rig.run(1);
    assert_eq!(booth(&rig), (Some(2404), 1.25));
    // A turn made by an `OnUpdate` reaches the booth in that frame.
    lua(
        &mut rig,
        "local f = CreateFrame('Frame') \
         f:SetScript('OnUpdate', function(self) CompanionModelFrame:SetFacing(2.5) self:Hide() end)",
    );
    rig.run(1);
    assert_eq!(booth(&rig), (Some(2404), 2.5));
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "a cached record asks nothing"
    );
}

/// `SetCreature` naming a creature with no cached record, over a pane showing a cached one.
#[test]
fn set_creature_with_no_cached_record() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![creature_answer(HORSE_CREATURE, "Brown Horse", 2404)],
        2,
    );
    lua(&mut rig, "CompanionModelFrame:SetCreature(284)");
    rig.run(1);
    assert_eq!(booth(&rig).0, Some(2404));
    sent(&rx);
    lua(&mut rig, "CompanionModelFrame:SetCreature(7385)");
    rig.run(2);
    assert_eq!(booth(&rig).0, None, "the pane drops the horse");
    assert_eq!(
        sent(&rx),
        [format!("ask creature {UNCACHED_CREATURE}")],
        "the booth's feed asks for the record"
    );
}
