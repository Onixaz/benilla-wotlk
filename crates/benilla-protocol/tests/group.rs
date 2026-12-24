//! The group wire: invites, leadership, loot method, the roster, member stats, minimap pings, raid
//! subgroups, target icons, ready checks and raid info, laid out per vmangos.

mod common;

use benilla_protocol::events::{decode, SessionEvent};
use benilla_protocol::messages::{
    self, member_status, opcode, party_member_mask, party_operation, party_result, patch_auras,
    GroupDifficulties, GroupLootInfo, GroupMemberEntry, PartyMemberStatsInfo, RecordAura,
    GROUP_MEMBER_ASSISTANT,
};
use benilla_protocol::ServerPacket;
use common::hx;

/// A 3.3.5a `SMSG_GROUP_LIST` header with no LFG pair.
fn list_header(group_type: u8, subgroup: u8, flags: u8, count: u32) -> Vec<u8> {
    let mut body = vec![group_type, subgroup, flags, 0];
    body.extend_from_slice(&0x1f50_0000_0000_0001u64.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&count.to_le_bytes());
    body
}

#[test]
fn cmsg_bodies_golden() {
    let guid = 0x1234_5678_9abc_def0u64;
    let guid_hex = "f0debc9a78563412";

    // CMSG_GROUP_INVITE (`0x6d4300`): the name, then the u32 flags. CMSG_GROUP_UNINVITE: a cstring.
    assert_eq!(
        messages::group_invite("Bob", 0),
        hx("426f620000000000"),
        "CMSG_GROUP_INVITE body"
    );
    assert_eq!(
        messages::group_invite("Bob", 0x0a),
        hx("426f62000a000000"),
        "InviteUnit's flag bits ride the u32"
    );
    assert_eq!(
        messages::group_uninvite("Bob"),
        hx("426f6200"),
        "CMSG_GROUP_UNINVITE body"
    );

    // ACCEPT, DECLINE, DISBAND and RAID_CONVERT are empty (vmangos Opcodes.cpp: NullClientPacket).
    // CMSG_GROUP_ACCEPT (`0x6d4450`): the u32 role bits.
    assert_eq!(
        messages::group_accept(0),
        hx("00000000"),
        "CMSG_GROUP_ACCEPT body"
    );
    assert_eq!(
        messages::group_accept(2 | 8),
        hx("0a000000"),
        "the role bits"
    );
    assert_eq!(
        messages::group_decline(),
        Vec::<u8>::new(),
        "CMSG_GROUP_DECLINE body"
    );
    assert_eq!(
        messages::group_disband(),
        Vec::<u8>::new(),
        "CMSG_GROUP_DISBAND body"
    );
    assert_eq!(
        messages::group_raid_convert(),
        Vec::<u8>::new(),
        "CMSG_GROUP_RAID_CONVERT body"
    );

    // UNINVITE_GUID (`0x6d43c0`): a full guid, then the reason cstring, empty without one.
    assert_eq!(
        messages::group_uninvite_guid(guid, ""),
        hx(&format!("{guid_hex}00")),
        "CMSG_GROUP_UNINVITE_GUID body"
    );
    assert_eq!(
        messages::group_uninvite_guid(guid, "afk"),
        hx(&format!("{guid_hex}61666b00")),
        "CMSG_GROUP_UNINVITE_GUID body with a reason"
    );
    // SET_LEADER and REQUEST_PARTY_MEMBER_STATS: a full guid.
    assert_eq!(
        messages::group_set_leader(guid),
        hx(guid_hex),
        "CMSG_GROUP_SET_LEADER body"
    );
    assert_eq!(
        messages::request_party_member_stats(guid),
        hx(guid_hex),
        "CMSG_REQUEST_PARTY_MEMBER_STATS body"
    );

    // CMSG_LOOT_METHOD (Group.cpp:26-31): u32 method, full guid lootMaster, u32 threshold.
    assert_eq!(
        messages::loot_method(2, guid, 3),
        hx(concat!("02000000", "f0debc9a78563412", "03000000")),
        "CMSG_LOOT_METHOD body"
    );

    // CMSG_GROUP_CHANGE_SUB_GROUP (Group.cpp:45-49): cstring name + u8 groupNr.
    assert_eq!(
        messages::group_change_sub_group("Bar", 5),
        hx("4261720005"),
        "CMSG_GROUP_CHANGE_SUB_GROUP body"
    );

    // CMSG_GROUP_SWAP_SUB_GROUP (Group.cpp:51-55): cstring name + cstring nameSwapWith.
    assert_eq!(
        messages::group_swap_sub_group("A", "B"),
        hx("41004200"),
        "CMSG_GROUP_SWAP_SUB_GROUP body"
    );

    // CMSG_GROUP_ASSISTANT_LEADER (Group.cpp:66-74, 1.12 guid branch): full guid + u8 flag.
    assert_eq!(
        messages::group_assistant_leader(guid, true),
        hx(concat!("f0debc9a78563412", "01")),
        "CMSG_GROUP_ASSISTANT_LEADER body, grant"
    );
    assert_eq!(
        messages::group_assistant_leader(guid, false),
        hx(concat!("f0debc9a78563412", "00")),
        "CMSG_GROUP_ASSISTANT_LEADER body, revoke"
    );

    // MSG_MINIMAP_PING, outbound (Group.cpp:33-37): f32 x, f32 y, no guid.
    assert_eq!(
        messages::minimap_ping(1.0, 2.0),
        hx("0000803f00000040"),
        "MSG_MINIMAP_PING outbound body"
    );

    // MSG_RAID_TARGET_UPDATE (Group.cpp:77-82): icon and guid set or clear one icon; a lone 0xFF
    // requests the current set.
    assert_eq!(
        messages::raid_target_set(3, guid),
        hx(concat!("03", "f0debc9a78563412")),
        "raid_target_set body"
    );
    assert_eq!(
        messages::raid_target_set(1, 0),
        hx(concat!("01", "0000000000000000")),
        "raid_target_set clear (guid 0) body"
    );
    assert_eq!(
        messages::raid_target_request(),
        hx("ff"),
        "raid_target_request body"
    );

    // MSG_RAID_READY_CHECK, client bodies (Group.cpp:84-92): empty to start, one byte to answer.
    assert_eq!(
        messages::ready_check_start(),
        Vec::<u8>::new(),
        "ready_check_start body"
    );
    assert_eq!(
        messages::ready_check_answer(true),
        hx("01"),
        "ready_check_answer(true) body"
    );
    assert_eq!(
        messages::ready_check_answer(false),
        hx("00"),
        "ready_check_answer(false) body"
    );
}

#[test]
fn group_notification_smsg_wire() {
    // SMSG_GROUP_INVITE (`0x6df1a0`): can-accept, name, u32, u8 count of u32 dungeons, u32.
    let (p, tail) = messages::parse_server_with_tail(
        opcode::SMSG_GROUP_INVITE,
        &hx(concat!("01", "426f6200", "00000000", "00", "00000000")),
    )
    .unwrap();
    assert_eq!(tail, 0, "the whole body is read");
    match &p {
        ServerPacket::GroupInvite {
            can_accept,
            inviter,
        } => {
            assert!(*can_accept);
            assert_eq!(inviter, "Bob");
        }
        other => panic!("expected GroupInvite, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::GroupInvite {
            can_accept: true,
            inviter,
        }] => assert_eq!(inviter, "Bob"),
        other => panic!("group invite decode: {other:?}"),
    }
    // Already grouped: status 0, and a dungeon list the reader steps over.
    let (p, tail) = messages::parse_server_with_tail(
        opcode::SMSG_GROUP_INVITE,
        &hx(concat!(
            "00", "426f6200", "00000000", "02", "01000000", "02000000", "00000000"
        )),
    )
    .unwrap();
    assert_eq!(tail, 0, "the dungeon ids are read");
    assert!(matches!(
        p,
        ServerPacket::GroupInvite {
            can_accept: false,
            ..
        }
    ));

    // SMSG_GROUP_DECLINE (Group.cpp:112-115): one cstring, the declining player's name.
    let p = messages::parse_server(opcode::SMSG_GROUP_DECLINE, &hx("416c69636500")).unwrap();
    match &p {
        ServerPacket::GroupDecline { name } => assert_eq!(name, "Alice"),
        other => panic!("expected GroupDecline, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::GroupDecline { name }] => assert_eq!(name, "Alice"),
        other => panic!("group decline decode: {other:?}"),
    }

    // SMSG_GROUP_SET_LEADER (Group.cpp:150-153): one cstring, the new leader's name.
    let p = messages::parse_server(opcode::SMSG_GROUP_SET_LEADER, &hx("426f6200")).unwrap();
    match &p {
        ServerPacket::GroupLeaderChanged { name } => assert_eq!(name, "Bob"),
        other => panic!("expected GroupLeaderChanged, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::GroupLeaderChanged { name }] => assert_eq!(name, "Bob"),
        other => panic!("group leader changed decode: {other:?}"),
    }

    // SMSG_GROUP_UNINVITE (Group.cpp:117-119): empty; we were removed or left.
    let p = messages::parse_server(opcode::SMSG_GROUP_UNINVITE, &[]).unwrap();
    assert!(matches!(p, ServerPacket::GroupUninvited));
    assert!(matches!(
        decode(p).as_slice(),
        [SessionEvent::GroupUninvited]
    ));

    // SMSG_GROUP_DESTROYED (Group.cpp:121-123): empty; the group disbanded.
    let p = messages::parse_server(opcode::SMSG_GROUP_DESTROYED, &[]).unwrap();
    assert!(matches!(p, ServerPacket::GroupDestroyed));
    assert!(matches!(
        decode(p).as_slice(),
        [SessionEvent::GroupDestroyed]
    ));
}

/// `SMSG_GROUP_LIST`, party shape, master loot: `looterGuid` carries the master looter.
#[test]
fn group_list_party_two_members_master_loot() {
    // `0x6d8870`: header, member rows, leader, then the loot tail only with members.
    let mut body = list_header(0x00, 0, 0, 2);

    body.extend_from_slice(b"Alice\0");
    body.extend_from_slice(&0x1111u64.to_le_bytes());
    body.extend_from_slice(&[member_status::ONLINE, 0, 0, 0]);

    body.extend_from_slice(b"Carol\0");
    body.extend_from_slice(&0x3333u64.to_le_bytes());
    body.extend_from_slice(&[member_status::ONLINE | member_status::DEAD, 0, 0, 0]);

    body.extend_from_slice(&0x1111u64.to_le_bytes()); // leaderGuid: Alice

    body.push(2); // lootMethod: master loot
    body.extend_from_slice(&0x3333u64.to_le_bytes()); // looterGuid: Carol is master looter
    body.push(3); // lootThreshold
    body.extend_from_slice(&[1, 0, 0]); // dungeon (heroic), raid and dynamic difficulty

    let p = messages::parse_server(opcode::SMSG_GROUP_LIST, &body).unwrap();
    match &p {
        ServerPacket::GroupList {
            group_type,
            own_flags,
            own_assignments,
            own_roles,
            members,
            leader,
            loot,
            difficulties,
            lfg_restricted,
            lfg_status,
            lfg_slot,
            battleground,
            group_guid,
            counter,
        } => {
            assert_eq!(*group_type, 0);
            assert_eq!(
                (*group_guid, *counter),
                (0x1f50_0000_0000_0001, 1),
                "the group and its counter, which tell a stale list apart (`0x6d88ed`)"
            );
            assert!(!battleground);
            assert!(!lfg_restricted);
            assert_eq!(
                (*lfg_status, *lfg_slot),
                (0, 0),
                "no LFG bit, no LFG fields"
            );
            assert_eq!(
                *difficulties,
                Some(GroupDifficulties {
                    dungeon: 1,
                    raid: 0,
                    dynamic: 0,
                })
            );
            assert_eq!((*own_flags, *own_assignments), (0, 0));
            assert_eq!(*own_roles, 0);
            assert_eq!(
                members,
                &vec![
                    GroupMemberEntry {
                        name: "Alice".into(),
                        guid: 0x1111,
                        status: member_status::ONLINE,
                        flags: 0x00,
                        roles: 0,
                    },
                    GroupMemberEntry {
                        name: "Carol".into(),
                        guid: 0x3333,
                        status: member_status::ONLINE | member_status::DEAD,
                        flags: 0x00,
                        roles: 0,
                    },
                ]
            );
            assert_eq!(*leader, 0x1111);
            assert_eq!(
                *loot,
                Some(GroupLootInfo {
                    method: 2,
                    master: 0x3333,
                    threshold: 3,
                })
            );
        }
        other => panic!("expected GroupList, got {}", other.name()),
    }

    match decode(p).as_slice() {
        [SessionEvent::GroupList {
            group_type: 0,
            members,
            leader: 0x1111,
            loot: Some(loot),
            ..
        }] => {
            assert_eq!(members.len(), 2);
            assert_eq!(loot.master, 0x3333);
        }
        other => panic!("group list decode: {other:?}"),
    }
}

/// `SMSG_GROUP_LIST`: a restricted raid LFG list, its assistant flag (`0x01`) folded to `0x80`,
/// round-robin loot.
#[test]
fn group_list_raid_with_assistant_flag() {
    let mut body = vec![0x02 | 0x04 | 0x08, 2, 0x85, 0x04]; // raid, LFG restricted, LFG; healer
    body.push(0); // LFG status
    body.extend_from_slice(&261u32.to_le_bytes()); // LFG slot
    body.extend_from_slice(&0x1f50_0000_0000_0001u64.to_le_bytes()); // group guid
    body.extend_from_slice(&7u32.to_le_bytes()); // counter
    body.extend_from_slice(&1u32.to_le_bytes()); // memberCount

    body.extend_from_slice(b"Dave\0");
    body.extend_from_slice(&0x4444u64.to_le_bytes());
    body.extend_from_slice(&[member_status::ONLINE, 1, 0x01, 0x02]); // subgroup 1, assistant, tank

    body.extend_from_slice(&0x4444u64.to_le_bytes()); // leaderGuid: Dave

    body.push(1); // lootMethod: round-robin
    body.extend_from_slice(&0u64.to_le_bytes()); // looterGuid: 0 (not master loot)
    body.push(2); // lootThreshold
    body.extend_from_slice(&[0, 1, 2]); // dungeon, raid and dynamic difficulty

    let p = messages::parse_server(opcode::SMSG_GROUP_LIST, &body).unwrap();
    match &p {
        ServerPacket::GroupList {
            group_type,
            own_flags,
            own_assignments,
            own_roles,
            members,
            leader,
            loot,
            difficulties,
            lfg_restricted,
            lfg_status,
            lfg_slot,
            ..
        } => {
            assert_eq!(*group_type, 1);
            assert!(lfg_restricted, "type bit 0x04");
            assert_eq!(
                (*lfg_status, *lfg_slot),
                (0, 261),
                "type bit 0x08's status and slot"
            );
            assert_eq!(
                *difficulties,
                Some(GroupDifficulties {
                    dungeon: 0,
                    raid: 1,
                    dynamic: 2,
                })
            );
            assert_eq!((*own_flags, *own_assignments), (0x92, 0x85));
            assert_eq!(*own_roles, 0x04, "the header's role bits are ours");
            assert_eq!(
                members,
                &vec![GroupMemberEntry {
                    name: "Dave".into(),
                    guid: 0x4444,
                    status: member_status::ONLINE,
                    flags: GROUP_MEMBER_ASSISTANT | 0x01,
                    roles: 0x02,
                }]
            );
            assert!(members[0].flags & GROUP_MEMBER_ASSISTANT != 0);
            assert_eq!(*leader, 0x4444);
            assert_eq!(
                *loot,
                Some(GroupLootInfo {
                    method: 1,
                    master: 0,
                    threshold: 2,
                })
            );
        }
        other => panic!("expected GroupList, got {}", other.name()),
    }
}

/// The "you left the group" shape (no members): the 20-byte header, a 0 leader, no loot tail.
#[test]
fn group_list_empty_you_left_shape_is_28_bytes() {
    let mut body = list_header(0x10, 0, 0, 0);
    body.extend_from_slice(&0u64.to_le_bytes());
    assert_eq!(body.len(), 28);
    let (_, tail) = messages::parse_server_with_tail(opcode::SMSG_GROUP_LIST, &body).unwrap();
    assert_eq!(tail, 0, "the parser reads all 28 bytes");
    assert!(
        messages::parse_server(opcode::SMSG_GROUP_LIST, &body[..27]).is_err(),
        "27 bytes is a short read"
    );

    let p = messages::parse_server(opcode::SMSG_GROUP_LIST, &body).unwrap();
    match &p {
        ServerPacket::GroupList {
            group_type,
            own_flags,
            own_roles,
            members,
            leader,
            loot,
            difficulties,
            ..
        } => {
            assert_eq!(*group_type, 0);
            assert_eq!((*own_flags, *own_roles), (0, 0));
            assert!(difficulties.is_none(), "no tail, no difficulties");
            assert!(members.is_empty());
            assert_eq!(*leader, 0);
            assert!(loot.is_none(), "empty member list carries no loot tail");
        }
        other => panic!("expected GroupList, got {}", other.name()),
    }

    match decode(p).as_slice() {
        [SessionEvent::GroupList {
            members,
            loot: None,
            ..
        }] => assert!(members.is_empty()),
        other => panic!("empty group list decode: {other:?}"),
    }
}

/// `SMSG_PARTY_COMMAND_RESULT` (`GroupHandler.cpp:47-54`): a named result, and one with an empty
/// name, as the raid-convert confirmation sends (`GroupHandler.cpp:466`).
#[test]
fn party_command_result_wire() {
    let mut body = party_operation::INVITE.to_le_bytes().to_vec();
    body.extend_from_slice(b"Bob\0");
    body.extend_from_slice(&party_result::ALREADY_IN_GROUP.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes()); // the LFG boot duration (`0x6cbef6`)
    let (p, tail) =
        messages::parse_server_with_tail(opcode::SMSG_PARTY_COMMAND_RESULT, &body).unwrap();
    assert_eq!(tail, 0, "the trailing u32 is read");
    match &p {
        ServerPacket::PartyCommandResult {
            operation,
            member,
            result,
            value,
        } => {
            assert_eq!(*operation, party_operation::INVITE);
            assert_eq!(member, "Bob");
            assert_eq!(*result, party_result::ALREADY_IN_GROUP);
            assert_eq!(*value, 0);
        }
        other => panic!("expected PartyCommandResult, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::PartyCommandResult { member, .. }] => assert_eq!(member, "Bob"),
        other => panic!("party command result decode: {other:?}"),
    }

    let mut body = party_operation::LEAVE.to_le_bytes().to_vec();
    body.push(0); // empty cstring: no member named
    body.extend_from_slice(&party_result::IGNORING_YOU.to_le_bytes());
    body.extend_from_slice(&(-5i32).to_le_bytes()); // signed, as `0x6cc107` tests it
    let p = messages::parse_server(opcode::SMSG_PARTY_COMMAND_RESULT, &body).unwrap();
    match &p {
        ServerPacket::PartyCommandResult {
            operation,
            member,
            result,
            value,
        } => {
            assert_eq!(*operation, party_operation::LEAVE);
            assert!(member.is_empty());
            assert_eq!(*result, party_result::IGNORING_YOU);
            assert_eq!(*value, -5);
        }
        other => panic!("expected PartyCommandResult, got {}", other.name()),
    }
}

/// Parse a member stats body, which must decode to its last byte.
fn parse_stats(opcode: u16, body: &[u8]) -> ServerPacket {
    let (p, tail) = messages::parse_server_with_tail(opcode, body).unwrap();
    assert_eq!(tail, 0, "every byte read");
    p
}

/// `SMSG_PARTY_MEMBER_STATS` (delta) with mask `0xFF`: every field from `STATUS` to `ZONE`, in
/// 12340's widths (`0x6cf9b0`): a `u16` status and `u32` health.
#[test]
fn party_member_stats_delta_status_through_zone() {
    let body = hx(concat!(
        "012a",     // packed guid 0x2A (mask 0x01, one nonzero byte)
        "ff000000", // mask: STATUS|CUR_HP|MAX_HP|POWER_TYPE|CUR_POWER|MAX_POWER|LEVEL|ZONE
        "0100",     // status: ONLINE
        "a0860100", // cur_hp 100000, past a u16
        "f0490200", // max_hp 150000
        "00",       // power_type: mana
        "c800",     // cur_power 200
        "fa00",     // max_power 250
        "5000",     // level 80
        "ef05",     // zone 1519
    ));
    let p = parse_stats(opcode::SMSG_PARTY_MEMBER_STATS, &body);
    match &p {
        ServerPacket::PartyMemberStats { guid, full, info } => {
            assert_eq!(*guid, 0x2A);
            assert!(!*full);
            assert_eq!(
                **info,
                PartyMemberStatsInfo {
                    status: Some(member_status::ONLINE.into()),
                    status_bit_20: Some(false),
                    cur_hp: Some(100_000),
                    max_hp: Some(150_000),
                    power_type: Some(0),
                    cur_power: Some(200),
                    max_power: Some(250),
                    level: Some(80),
                    zone: Some(1519),
                    ..Default::default()
                }
            );
        }
        other => panic!("expected PartyMemberStats, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::PartyMemberStats {
            guid: 0x2A,
            full: false,
            info,
        }] => assert_eq!(info.level, Some(80)),
        other => panic!("party member stats delta decode: {other:?}"),
    }
}

/// The mask's high bit is no field: it sets the record's status bit `0x20` (`0x6cfad2`).
#[test]
fn party_member_stats_mask_high_bit_sets_the_status_20_bit() {
    let body = hx(concat!(
        "012a",     // packed guid 0x2A
        "01000080", // mask: STATUS | 0x80000000
        "0100",     // status: ONLINE
    ));
    let p = parse_stats(opcode::SMSG_PARTY_MEMBER_STATS, &body);
    let ServerPacket::PartyMemberStats { info, .. } = &p else {
        panic!("expected PartyMemberStats, got {}", p.name());
    };
    assert_eq!(info.status, Some(member_status::ONLINE.into()));
    assert_eq!(info.status_bit_20, Some(true));

    let body = hx(concat!(
        "012a",     // packed guid 0x2A
        "01000000", // mask: STATUS
        "0100",     // status: ONLINE
    ));
    let p = parse_stats(opcode::SMSG_PARTY_MEMBER_STATS, &body);
    let ServerPacket::PartyMemberStats { info, .. } = &p else {
        panic!("expected PartyMemberStats, got {}", p.name());
    };
    assert_eq!(info.status_bit_20, Some(false));
}

/// `SMSG_PARTY_MEMBER_STATS_FULL` with position, auras, the whole pet block and the vehicle seat:
/// every field the delta test does not cover, after `_FULL`'s leading arena byte (`0x6cf9d2`).
#[test]
fn party_member_stats_full_position_auras_pet_block_and_seat() {
    let mask = party_member_mask::POSITION
        | party_member_mask::AURAS
        | party_member_mask::PET_GUID
        | party_member_mask::PET_NAME
        | party_member_mask::PET_MODEL_ID
        | party_member_mask::PET_CUR_HP
        | party_member_mask::PET_MAX_HP
        | party_member_mask::PET_POWER_TYPE
        | party_member_mask::PET_CUR_POWER
        | party_member_mask::PET_MAX_POWER
        | party_member_mask::PET_AURAS
        | party_member_mask::VEHICLE_SEAT;
    assert_eq!(mask, 0x000F_FF00, "sanity: the hand-picked bit set");

    let mut body = vec![0x00]; // arena byte: not an arena opponent
    body.extend_from_slice(&[0x01, 0x7F]); // packed guid 0x7F (mask 0x01, one nonzero byte)
    body.extend_from_slice(&mask.to_le_bytes());

    // POSITION: i16 x, i16 y (negative, to prove the signed cast).
    body.extend_from_slice(&1234i16.to_le_bytes());
    body.extend_from_slice(&(-5678i16).to_le_bytes());
    // AURAS: u64 slot mask, bits 0, 5 and 40, each a u32 spell id and a u8 flags byte.
    body.extend_from_slice(&((1u64 << 0) | (1 << 5) | (1 << 40)).to_le_bytes());
    for (spell, flags) in [(48469u32, 0x19u8), (116, 0x09), (770, 0x81)] {
        body.extend_from_slice(&spell.to_le_bytes());
        body.push(flags);
    }
    body.extend_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
    body.extend_from_slice(b"Fido\0");
    // PET_MODEL_ID (u16), PET_CUR_HP and PET_MAX_HP (u32).
    body.extend_from_slice(&618u16.to_le_bytes());
    body.extend_from_slice(&70_000u32.to_le_bytes());
    body.extend_from_slice(&80_000u32.to_le_bytes());
    // PET_POWER_TYPE: focus.
    body.push(2);
    // PET_CUR_POWER, PET_MAX_POWER.
    body.extend_from_slice(&80u16.to_le_bytes());
    body.extend_from_slice(&100u16.to_le_bytes());
    // PET_AURAS: bit 63 alone.
    body.extend_from_slice(&(1u64 << 63).to_le_bytes());
    body.extend_from_slice(&1126u32.to_le_bytes());
    body.push(0x11);
    // VEHICLE_SEAT.
    body.extend_from_slice(&321u32.to_le_bytes());

    let p = parse_stats(opcode::SMSG_PARTY_MEMBER_STATS_FULL, &body);
    let aura = |slot, spell_id, flags| RecordAura {
        slot,
        spell_id,
        flags,
    };
    match &p {
        ServerPacket::PartyMemberStats { guid, full, info } => {
            assert_eq!(*guid, 0x7F);
            assert!(*full);
            assert_eq!(info.position, Some((1234, -5678)));
            assert_eq!(
                info.auras,
                Some(vec![
                    aura(0, 48469, 0x19),
                    aura(5, 116, 0x09),
                    aura(40, 770, 0x81)
                ])
            );
            assert_eq!(info.pet_guid, Some(0x1122_3344_5566_7788));
            assert_eq!(info.pet_name.as_deref(), Some("Fido"));
            assert_eq!(info.pet_model_id, Some(618));
            assert_eq!(info.pet_cur_hp, Some(70_000));
            assert_eq!(info.pet_max_hp, Some(80_000));
            assert_eq!(info.pet_power_type, Some(2));
            assert_eq!(info.pet_cur_power, Some(80));
            assert_eq!(info.pet_max_power, Some(100));
            assert_eq!(info.pet_auras, Some(vec![aura(63, 1126, 0x11)]));
            assert_eq!(info.vehicle_seat, Some(321));
            assert_eq!(info.status, None);
            assert_eq!(info.level, None);
        }
        other => panic!("expected PartyMemberStats, got {}", other.name()),
    }

    match decode(p).as_slice() {
        [SessionEvent::PartyMemberStats {
            guid: 0x7F,
            full: true,
            info,
        }] => assert_eq!(info.pet_name.as_deref(), Some("Fido")),
        other => panic!("party member stats full decode: {other:?}"),
    }
}

/// A delta's aura mask names the slots that changed, a 0 id among them for an aura that fell off,
/// and the record takes each named slot with its flags and keeps the rest (`0x6cfbd4`).
#[test]
fn a_delta_aura_mask_patches_the_named_slots_and_a_zero_clears_one() {
    // Slots 0 and 5 changed: slot 0 lost its aura, slot 5 took 116.
    let body = hx(concat!(
        "017f",             // packed guid 0x7F
        "00020000",         // mask: AURAS
        "2100000000000000", // slot mask: bits 0 and 5
        "0000000000",       // slot 0: cleared
        "7400000009",       // slot 5: 116, flags 0x09
    ));
    let p = parse_stats(opcode::SMSG_PARTY_MEMBER_STATS, &body);
    let ServerPacket::PartyMemberStats { info, full, .. } = &p else {
        panic!("expected PartyMemberStats, got {}", p.name());
    };
    assert!(!*full);
    let aura = |slot, spell_id, flags| RecordAura {
        slot,
        spell_id,
        flags,
    };
    assert_eq!(info.auras, Some(vec![aura(0, 0, 0), aura(5, 116, 0x09)]));

    let mut record = Some(vec![
        aura(0, 133, 0x09),
        aura(3, 1126, 0x11),
        aura(5, 10, 0x89),
    ]);
    patch_auras(&mut record, info.auras.as_deref().unwrap());
    assert_eq!(
        record,
        Some(vec![aura(3, 1126, 0x11), aura(5, 116, 0x09)]),
        "slot 0 emptied, slot 3 untouched, slot 5 overwritten with its flags"
    );
    // A new slot goes in slot order, and clearing an empty slot is a no-op.
    patch_auras(&mut record, &[aura(1, 774, 0x13), aura(9, 0, 0)]);
    assert_eq!(
        record,
        Some(vec![
            aura(1, 774, 0x13),
            aura(3, 1126, 0x11),
            aura(5, 116, 0x09)
        ])
    );
}

/// The reply for a member not in our group: `SMSG_PARTY_MEMBER_STATS_FULL` with only `STATUS`,
/// set to offline (0), behind the arena byte.
#[test]
fn party_member_stats_offline_miss_is_status_only() {
    let body = hx(concat!(
        "00",       // arena byte
        "015c",     // packed guid 0x5C
        "01000000", // mask: STATUS only
        "0000",     // status: offline
    ));
    let p = parse_stats(opcode::SMSG_PARTY_MEMBER_STATS_FULL, &body);
    match &p {
        ServerPacket::PartyMemberStats { guid, full, info } => {
            assert_eq!(*guid, 0x5C);
            assert!(*full);
            assert!(!info.arena_opponent);
            assert_eq!(info.status, Some(member_status::OFFLINE.into()));
            assert_eq!(info.cur_hp, None);
        }
        other => panic!("expected PartyMemberStats, got {}", other.name()),
    }
}

/// `_FULL`'s leading byte (`0x6cf9d2`): any nonzero value marks an arena opponent; the plain
/// opcode has no such byte.
#[test]
fn party_member_stats_full_keeps_the_arena_byte() {
    let body = hx(concat!("02", "015c", "01000000", "0100"));
    match parse_stats(opcode::SMSG_PARTY_MEMBER_STATS_FULL, &body) {
        ServerPacket::PartyMemberStats { guid, info, .. } => {
            assert_eq!(guid, 0x5C);
            assert!(info.arena_opponent);
            assert_eq!(info.status, Some(1));
        }
        other => panic!("expected PartyMemberStats, got {}", other.name()),
    }
    let body = hx(concat!("015c", "01000000", "0100"));
    match parse_stats(opcode::SMSG_PARTY_MEMBER_STATS, &body) {
        ServerPacket::PartyMemberStats { info, .. } => assert!(!info.arena_opponent),
        other => panic!("expected PartyMemberStats, got {}", other.name()),
    }
}

/// `MSG_MINIMAP_PING` inbound (`Handlers/GroupHandler.cpp:382-391`): the server prefixes the
/// sender's full guid to the `f32` x and y.
#[test]
fn minimap_ping_inbound_wire() {
    let mut body = 0x77u64.to_le_bytes().to_vec();
    body.extend_from_slice(&3.5f32.to_le_bytes());
    body.extend_from_slice(&(-4.25f32).to_le_bytes());
    let p = messages::parse_server(opcode::MSG_MINIMAP_PING, &body).unwrap();
    match &p {
        ServerPacket::MinimapPing { guid, x, y } => {
            assert_eq!(*guid, 0x77);
            assert_eq!(*x, 3.5);
            assert_eq!(*y, -4.25);
        }
        other => panic!("expected MinimapPing, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::MinimapPing { guid: 0x77, .. }] => {}
        other => panic!("minimap ping decode: {other:?}"),
    }
}

/// `MSG_RAID_TARGET_UPDATE` from the server (`0x5743b0`): mode 0 names the setter, then the
/// changed pairs; mode 1 the full list, possibly empty, with no setter.
#[test]
fn raid_target_update_smsg_shapes() {
    let mut body = vec![0u8]; // mode 0 (delta)
    body.extend_from_slice(&0x0700_0000_0000_0042u64.to_le_bytes()); // the setter (`0x574441`)
    body.push(3);
    body.extend_from_slice(&0x99u64.to_le_bytes());
    let (p, tail) =
        messages::parse_server_with_tail(opcode::MSG_RAID_TARGET_UPDATE, &body).unwrap();
    assert_eq!(tail, 0, "every byte read");
    match &p {
        ServerPacket::RaidTargetSet { setter, marks } => {
            assert_eq!(*setter, 0x0700_0000_0000_0042);
            assert_eq!(marks, &vec![(3u8, 0x99u64)]);
        }
        other => panic!("expected RaidTargetSet, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::RaidTargetSet {
            setter: 0x0700_0000_0000_0042,
            marks,
        }] => assert_eq!(marks, &vec![(3u8, 0x99u64)]),
        other => panic!("raid target set decode: {other:?}"),
    }

    // The pairs run to the end of the body; a clear is a zero target.
    let mut body = vec![0u8];
    body.extend_from_slice(&0x42u64.to_le_bytes());
    for (icon, target) in [(7u8, 0x55u64), (3, 0)] {
        body.push(icon);
        body.extend_from_slice(&target.to_le_bytes());
    }
    match messages::parse_server(opcode::MSG_RAID_TARGET_UPDATE, &body).unwrap() {
        ServerPacket::RaidTargetSet {
            setter: 0x42,
            marks,
        } => {
            assert_eq!(marks, vec![(7, 0x55), (3, 0)]);
        }
        other => panic!("expected RaidTargetSet, got {}", other.name()),
    }

    let mut body = vec![1u8]; // mode 1 (full list), 2 entries
    body.push(0);
    body.extend_from_slice(&0x11u64.to_le_bytes());
    body.push(7);
    body.extend_from_slice(&0x22u64.to_le_bytes());
    let p = messages::parse_server(opcode::MSG_RAID_TARGET_UPDATE, &body).unwrap();
    match &p {
        ServerPacket::RaidTargetList { entries } => {
            assert_eq!(entries, &vec![(0u8, 0x11u64), (7u8, 0x22u64)]);
        }
        other => panic!("expected RaidTargetList, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::RaidTargetList { entries }] => assert_eq!(entries.len(), 2),
        other => panic!("raid target list decode: {other:?}"),
    }

    let p = messages::parse_server(opcode::MSG_RAID_TARGET_UPDATE, &[1u8]).unwrap();
    match &p {
        ServerPacket::RaidTargetList { entries } => assert!(entries.is_empty()),
        other => panic!("expected empty RaidTargetList, got {}", other.name()),
    }
}

/// The ready check's three server packets: the start names its initiator (`0x574d50`), an answer
/// is a guid and a ready byte that may be absent (`0x5744f0`), the close is empty (`0x572560`).
#[test]
fn ready_check_smsg_shapes() {
    let p = messages::parse_server(opcode::MSG_RAID_READY_CHECK, &0x88u64.to_le_bytes()).unwrap();
    assert!(matches!(
        p,
        ServerPacket::ReadyCheckStarted { initiator: 0x88 }
    ));
    assert!(matches!(
        decode(p).as_slice(),
        [SessionEvent::ReadyCheckStarted { initiator: 0x88 }]
    ));

    let mut body = 0x99u64.to_le_bytes().to_vec();
    body.push(1);
    let p = messages::parse_server(opcode::MSG_RAID_READY_CHECK_CONFIRM, &body).unwrap();
    assert!(matches!(
        decode(p).as_slice(),
        [SessionEvent::ReadyCheckConfirm {
            guid: 0x99,
            ready: true
        }]
    ));
    let p = messages::parse_server(opcode::MSG_RAID_READY_CHECK_CONFIRM, &body[..8]).unwrap();
    assert!(
        matches!(
            p,
            ServerPacket::ReadyCheckConfirm {
                guid: 0x99,
                ready: false
            }
        ),
        "no byte reads as not ready"
    );

    let p = messages::parse_server(opcode::MSG_RAID_READY_CHECK_FINISHED, &[]).unwrap();
    assert!(matches!(
        decode(p).as_slice(),
        [SessionEvent::ReadyCheckFinished]
    ));
}

/// The bodiless notices and the two squelch reads (`0x6cbe80`, `0x5725a0`, `0x5725c0`, `0x572610`),
/// the invite withdrawal's name (`0x6cbd10`) and the summon withdrawal (`0x6cbcf0`).
#[test]
fn group_notice_smsg_shapes() {
    let read = |op: u16, body: &[u8]| {
        let (p, tail) = messages::parse_server_with_tail(op, body).unwrap();
        assert_eq!(tail, 0, "{op:#x} reads every byte");
        decode(p)
    };
    assert!(matches!(
        read(opcode::SMSG_GROUPACTION_THROTTLED, &[]).as_slice(),
        [SessionEvent::GroupActionThrottled]
    ));
    assert!(matches!(
        read(opcode::SMSG_RAID_READY_CHECK_ERROR, &[]).as_slice(),
        [SessionEvent::ReadyCheckError]
    ));
    assert!(matches!(
        read(opcode::SMSG_SUMMON_CANCEL, &[]).as_slice(),
        [SessionEvent::SummonCancel]
    ));
    assert!(matches!(
        read(opcode::MSG_NOTIFY_PARTY_SQUELCH, &2u32.to_le_bytes()).as_slice(),
        [SessionEvent::PartySquelch { silenced: true }]
    ));
    assert!(matches!(
        read(opcode::MSG_NOTIFY_PARTY_SQUELCH, &0u32.to_le_bytes()).as_slice(),
        [SessionEvent::PartySquelch { silenced: false }]
    ));
    let mut body = 0x77u64.to_le_bytes().to_vec();
    body.extend_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        read(opcode::SMSG_ECHO_PARTY_SQUELCH, &body).as_slice(),
        [SessionEvent::EchoPartySquelch {
            guid: 0x77,
            silenced: true
        }]
    ));
    match read(opcode::SMSG_GROUP_CANCEL, b"Bob\0").as_slice() {
        [SessionEvent::GroupCancel { inviter }] => assert_eq!(inviter, "Bob"),
        other => panic!("group cancel decode: {other:?}"),
    }
}

/// `CMSG_REQUEST_RAID_INFO` is empty; `SMSG_RAID_INSTANCE_INFO` (`0x501030`) is a `u32` count of
/// 22-byte rows. A zero count still decodes to an event: its arrival is what
/// disables the Raid Info button.
/// The two 3.3.5a raid sends: the lockout extend toggle (`0x50dc10`) and a party assignment
/// (`0x6d7200`).
#[test]
fn saved_instance_extend_and_party_assignment_bodies() {
    assert_eq!(
        messages::set_saved_instance_extend(533, 1, true),
        hx("150200000100000001")
    );
    assert_eq!(
        messages::party_assignment(1, false, 0x0600_0000_0000_002a),
        hx("01002a00000000000006")
    );
}

#[test]
fn raid_instance_info_wire() {
    assert_eq!(
        messages::request_raid_info(),
        Vec::<u8>::new(),
        "CMSG_REQUEST_RAID_INFO body"
    );

    let p = messages::parse_server(opcode::SMSG_RAID_INSTANCE_INFO, &hx("00000000")).unwrap();
    match &p {
        ServerPacket::RaidInstanceInfo { entries } => assert!(entries.is_empty()),
        other => panic!("expected empty RaidInstanceInfo, got {}", other.name()),
    }
    match decode(p).as_slice() {
        [SessionEvent::RaidInstanceInfo { entries }] => assert!(entries.is_empty()),
        other => panic!("empty raid info decode: {other:?}"),
    }

    let body = hx(concat!(
        "02000000", // count
        // map 533, difficulty 1, instance 0x0000_0001_0000_04d2, locked, not extended, 86400 s
        "15020000",
        "01000000",
        "d204000001000000",
        "01",
        "00",
        "80510100",
        // map 249, difficulty 0, instance 77, expired, extended, 3600 s
        "f9000000",
        "00000000",
        "4d00000000000000",
        "00",
        "01",
        "100e0000",
    ));
    let (p, tail) =
        messages::parse_server_with_tail(opcode::SMSG_RAID_INSTANCE_INFO, &body).unwrap();
    assert_eq!(tail, 0, "every byte read");
    match &p {
        ServerPacket::RaidInstanceInfo { entries } => {
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].map, 533);
            assert_eq!(entries[0].difficulty, 1);
            assert_eq!(entries[0].instance, 0x1_0000_04d2);
            assert!(entries[0].locked && !entries[0].extended);
            assert_eq!(entries[0].reset, 86_400);
            assert_eq!(entries[1].map, 249);
            assert!(!entries[1].locked && entries[1].extended);
            assert_eq!(entries[1].reset, 3_600);
            assert_eq!(entries[1].instance, 77);
        }
        other => panic!("expected RaidInstanceInfo, got {}", other.name()),
    }

    // A count the body cannot back is a parse failure, not a short list.
    assert!(
        messages::parse_server(opcode::SMSG_RAID_INSTANCE_INFO, &hx("0100000099010000")).is_err()
    );
}
