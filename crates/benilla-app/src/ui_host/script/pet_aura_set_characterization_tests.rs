//! Characterization of the aura cancels', the companion dismiss's, the equipment sets' and the pet
//! menu's timing (#1392, batch 5): each verb's packet goes out inside its call, read off the
//! `login_full` tap, with the events the call raises and what the companion page's booth holds.

use benilla_protocol::field::{
    FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_OWNER, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
    FIELD_UNIT_BYTES_2, FIELD_UNIT_SUMMON, FIELD_UNIT_SUMMONEDBY,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::messages::{AuraRecord, AuraUpdate, EquipmentSet};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, self_values, Rig, Seen, ME, OBJECT_TYPE_PLAYER};
use crate::ui_host::portrait::CompanionBooth;
use benilla_session::net::ClientCommand;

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
        kill_credits: [0; 2],
        quest_items: [0; 6],
        movement_id: 0,
        other_display_ids: [0; 3],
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

/// `CancelUnitBuff` on a cancelable buff of ours sends `CMSG_CANCEL_AURA` inside the call
/// (`0x804306`, the send at `0x803458`), once.
#[test]
fn cancel_unit_buff_sends_its_cancel() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![own_auras(&[(0, MARK)])], 2);
    sent(&rx);
    lua(&mut rig, r#"CancelUnitBuff("player", 1)"#);
    assert_eq!(sent(&rx), ["cancel 1126"], "sent inside the call");
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "and never from a frame");
}

/// A charmed player's `CancelUnitBuff` sends nothing: the cancel returns at its charm gate
/// (`0x802fbf`).
#[test]
fn a_charmed_players_buff_cancel_sends_nothing() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            own_auras(&[(0, MARK)]),
            self_values(&[(benilla_protocol::field::FIELD_UNIT_CHARMEDBY, 0x77)]),
        ],
        2,
    );
    sent(&rx);
    lua(&mut rig, r#"CancelUnitBuff("player", 1)"#);
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// `CancelUnitBuff` on a listed aura whose spell has no effect id that puts an aura on a unit
/// sends nothing, though the spell names an aura: the cancel tests the three effect ids against
/// its table (`0x80308f` -> `0x7fdf20`, the table at `0x76be40`) and returns (`0x803099`).
#[test]
fn a_buff_with_no_unit_aura_effect_sends_no_cancel() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // The lowest such spell the aura list shows.
    let spell = rig
        .app
        .world()
        .resource::<crate::windows::action::Spells>()
        .catalog
        .iter()
        .filter(|(_, d)| {
            !d.has_unit_aura_effect()
                && d.effect_apply_aura.iter().any(|&a| a != 0)
                && d.shows_aura(false)
                && !d.only_visible_to_caster()
                && d.required_aura_vision == 0
        })
        .map(|(id, _)| id)
        .min()
        .expect("a spell naming an aura under another effect");
    rig.packets(vec![own_auras(&[(0, spell)])], 2);
    sent(&rx);
    let listed = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>(r#"return select(11, UnitAura("player", 1))"#)
    })
    .expect("a VM")
    .expect("the read runs");
    assert_eq!(listed, i64::from(spell), "the aura is listed and found");
    lua(&mut rig, r#"CancelUnitBuff("player", 1)"#);
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "spell {spell}");
}

/// `CancelItemTempEnchantment` on an enchanted main hand, then `CancelUnitBuff`, in one call: each
/// sends inside its own call, so the packets leave in call order (`0x80224a`, `0x804306`).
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
    assert_eq!(
        sent(&rx),
        ["unenchant 15", "cancel 1126"],
        "sent inside the calls, in call order"
    );
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "and never from a frame");
}

/// `SetTracking()` with a tracking spell up cancels its aura inside the call (`0x57f4b8`).
#[test]
fn set_tracking_with_no_argument_cancels_the_tracking_aura() {
    const FIND_MINERALS: u32 = 2580;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::units::unit_auras::TrackingSpell>()
        .0 = FIND_MINERALS;
    sent(&rx);
    lua(&mut rig, "SetTracking()");
    assert_eq!(sent(&rx), ["cancel 2580"], "sent inside the call");
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "and never from a frame");
}

/// `DismissCompanion("MOUNT")` while riding cancels the mount's aura inside the call (`0x53e7a9`).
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
    assert_eq!(sent(&rx), ["cancel 458"], "sent inside the call");
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "and never from a frame");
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

/// The equipment manager's save, use and delete each send inside the call, ahead of the event the
/// call raises (`0x5adfe1` then `0x5adfec`, `0x5addd0` then `0x5addef`, `0x5ae31e` then `0x5ae329`).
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
    assert_eq!(sent(&rx), ["save Tank"], "sent inside the call");

    let inside = lua(&mut rig, r#"UseEquipmentSet("Tank")"#);
    assert_eq!(pin(&inside, events, &[]), ["EQUIPMENT_SWAP_PENDING"]);
    assert_eq!(sent(&rx), ["use"], "sent inside the call");
    let seen = rig.packets(vec![SessionEvent::EquipmentSetUseResult { result: 0 }], 1);
    assert_eq!(
        pin(&seen, events, &[]),
        ["EQUIPMENT_SWAP_FINISHED true Tank"]
    );

    let inside = lua(&mut rig, r#"DeleteEquipmentSet("Tank")"#);
    assert_eq!(pin(&inside, events, &[]), ["EQUIPMENT_SETS_CHANGED"]);
    assert_eq!(sent(&rx), ["delete 0x500"], "sent inside the call");
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "and never from a frame");
}

/// A `/reload`'s new VM holds the server's sets from its load, so `PLAYER_LOGIN` reads them: the
/// reload's interface shutdown (`0x52b03e`) leaves the sets, which only the game's end clears
/// (`0x52923a`).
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
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let at_login: Vec<String> = rig
        .take()
        .iter()
        .filter(|s| s.event == "PLAYER_LOGIN")
        .map(|s| s.verbs.get("sets").cloned().unwrap_or_default())
        .collect();
    assert_eq!(at_login, ["1"], "PLAYER_LOGIN reads the kept sets");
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

/// The stock panes' kinds pick how each dresses a creature (`0x597700` → the frame's `SetModel`,
/// `0x597794`): the companion page's `<DressUpModel>` (`PetPaperDollFrame.xml:679`) by the
/// dressing room's `0x5989e0`, its extra row with a baked texture; the stable's `<PlayerModel>`
/// (`PetStable.xml:173`) by the base `0x9600e0`, its skins alone.
#[test]
fn the_companion_pane_dresses_its_creature_as_a_dressing_room_and_the_stable_pane_by_its_skins() {
    use crate::units::entities::frame_scene::CreatureDress;
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    let world = rig.app.world();
    assert_eq!(
        (
            world.resource::<CompanionBooth>().dress,
            world
                .resource::<crate::ui_host::portrait::StableBooth>()
                .dress,
        ),
        (CreatureDress::Extra, CreatureDress::Skins)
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

/// `SetCreature` naming a creature with no cached record changes nothing and asks nothing: the
/// cache read carries no callback (`0x5979d5`) and a miss leaves the frame as it was (`0x5979dc`).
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
    lua(
        &mut rig,
        &format!("CompanionModelFrame:SetCreature({UNCACHED_CREATURE})"),
    );
    rig.run(2);
    assert_eq!(booth(&rig).0, Some(2404), "the pane keeps the horse");
    assert_eq!(sent(&rx), Vec::<String>::new(), "a miss asks nothing");
}
