//! The opcode to [`ServerPacket`] dispatch, one match arm per opcode.

use std::io::{self, Read};

use crate::wire::{
    capacity_hint, read_cstring, read_f32_le, read_packed_guid, read_u16_le, read_u32_le,
    read_u64_le, read_u8, Vector3d,
};

use super::{
    achievement, action_bar, area_trigger, arena_team, attack, auction, aura, bank, barber,
    battlefield, binder, broadcast, calendar, channel, chat, combat_log, death, duel,
    equipment_set, gameobject, gm_ticket, gossip, group, guild, guild_bank, instance, item_ops,
    items, lfg, loot, mail, mirror_timer, monster_move, movement, opcode, page_text, pet, petition,
    pose, progression, pvp, quest, rune, social, spellbook, spells, stable, summon, tabard,
    talents, taxi, threat, totem, trade, trainer, tutorial, unit_state, update_object, vehicle,
    vendor, world_state, AttackSwingError, CalendarPacket, Character, CreatureQueryInfo,
    DifficultySet, GameClock, JumpInfo, LfgPacket, MoveMode, ServerPacket, SpeedKind, SplineMode,
};

/// The game clock handlers drop a body they have not read to the end (`0x7e285f`, `0x7e2915`,
/// `0x7e29ee`, `0x7e2b67`).
fn read_to_end(r: &[u8], what: &str) -> io::Result<()> {
    if r.is_empty() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{what} with {} bytes past its fields", r.len()),
    ))
}

/// Read a `SMSG_FORCE_*_SPEED_CHANGE` body: `[packed guid][u32 counter][f32 speed]`, with a `u8`
/// before the speed for the run kind alone: 12340's shared handler (`0x7307a0`) reads it only on
/// `0xe2`'s arm (`0x7307fd`) and the float alone on the others (`0x730844`).
fn read_force_speed(kind: SpeedKind, r: &mut impl Read) -> io::Result<ServerPacket> {
    let guid = read_packed_guid(r)?;
    let counter = read_u32_le(r)?;
    if kind == SpeedKind::Run {
        read_u8(r)?;
    }
    Ok(ServerPacket::ForceSpeedChange {
        guid,
        kind,
        counter,
        speed: read_f32_le(r)?,
    })
}

/// Read an `SMSG_COMPRESSED_MOVES` body: `u32` uncompressed size (`0x7169b1`), then the records
/// deflated (`0x7169f0`).
fn read_compressed_moves(r: &mut &[u8]) -> io::Result<Vec<ServerPacket>> {
    let uncompressed = read_u32_le(r)? as usize;
    let mut buf = Vec::with_capacity(uncompressed.min(64 * 1024));
    // `bufread`, not `read`: the cursor must stop at the stream's end for the tail to be seen.
    flate2::bufread::ZlibDecoder::new(r).read_to_end(&mut buf)?;
    read_move_records(&buf)
}

/// Read an `SMSG_MULTIPLE_MOVES` body: a `u32` the reader skips (`0x7169b1`), then the records as
/// they stand (`0x7169f9`).
fn read_multiple_moves(r: &mut &[u8]) -> io::Result<Vec<ServerPacket>> {
    let _size = read_u32_le(r)?;
    let packets = read_move_records(r)?;
    *r = &[];
    Ok(packets)
}

/// The move batches' records (`0x716a32`): `[u8 size][u16 opcode][body]`, `size` counting the
/// opcode (`0x716a39`, `0x716a4a`), each dispatched as its own packet (`0x716a78`). One bad record
/// fails the whole batch; only the `MSG_MOVE_*` relays appear (vmangos
/// `ObjectViewersMovementDeliverer`).
fn read_move_records(buf: &[u8]) -> io::Result<Vec<ServerPacket>> {
    let mut rest = buf;
    let mut packets = Vec::new();
    while !rest.is_empty() {
        let size = read_u8(&mut rest)? as usize;
        let opcode = read_u16_le(&mut rest)?;
        // `size` spans opcode and body, so under 2 means the stream is misframed.
        let body_len = size.checked_sub(2).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("compressed-moves record size {size} < 2"),
            )
        })?;
        if rest.len() < body_len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "compressed-moves record {opcode:#06x} wants {body_len}B, {}B left",
                    rest.len()
                ),
            ));
        }
        let (body, tail) = rest.split_at(body_len);
        rest = tail;
        // A batch inside a batch would recurse without bound; vmangos never nests one.
        if is_batch(opcode) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a packet batch nested inside a move batch",
            ));
        }
        packets.push(parse_server(opcode, body).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "compressed-moves record {opcode:#06x} ({}): {e}",
                    super::opcode_name(opcode).unwrap_or("?")
                ),
            )
        })?);
    }
    Ok(packets)
}

/// The opcodes whose body is a run of other packets.
const fn is_batch(o: u16) -> bool {
    matches!(
        o,
        opcode::SMSG_COMPRESSED_MOVES | opcode::SMSG_MULTIPLE_MOVES | opcode::SMSG_MULTIPLE_PACKETS
    )
}

/// Read an `SMSG_MULTIPLE_PACKETS` body: `[u16 opcode][body]` records with no length, while bytes
/// remain (`0x714ae8`), each handed to the dispatcher (`0x714af4`), which reads the opcode
/// (`0x631ff8`) and lets that handler read its own body. A record therefore ends where its decoder
/// stops, and one with no decoder cannot be framed past.
fn read_multiple_packets(r: &mut &[u8]) -> io::Result<Vec<ServerPacket>> {
    let mut packets = Vec::new();
    while !r.is_empty() {
        let opcode = read_u16_le(r)?;
        let name = super::opcode_name(opcode).unwrap_or("?");
        if is_batch(opcode) || UNDECODED.contains(&opcode) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("multiple-packets record {opcode:#06x} ({name}) cannot be read in place"),
            ));
        }
        let mut inner_tail = 0;
        let packet = parse_server_body(opcode, r, &mut inner_tail).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("multiple-packets record {opcode:#06x} ({name}): {e}"),
            )
        })?;
        if matches!(packet, ServerPacket::Other { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("multiple-packets record {opcode:#06x} ({name}) has no decoder"),
            ));
        }
        packets.push(packet);
    }
    Ok(packets)
}

/// Read an `SMSG_SEND_ALL_COMBAT_LOG` body (`0x6d4110`): an `i32` count and a `u32` base time, then
/// per entry a `u32` time, a `u32` opcode and that opcode's body, read by its standalone log reader
/// (`0x6d4169`-`0x6d41b8`) with the offset `base - time`. Any other opcode reads nothing.
fn read_combat_log_batch(r: &mut &[u8]) -> io::Result<Vec<(i32, ServerPacket)>> {
    let count = read_u32_le(r)? as i32;
    let base = read_u32_le(r)?;
    let mut entries = Vec::new();
    for _ in 0..count.max(0) {
        let offset = base.wrapping_sub(read_u32_le(r)?) as i32;
        let opcode = read_u32_le(r)?;
        let Ok(opcode) = u16::try_from(opcode) else {
            continue;
        };
        if !matches!(
            opcode,
            opcode::SMSG_SPELLLOGMISS
                | opcode::SMSG_SPELLBREAKLOG
                | opcode::SMSG_SPELLDISPELLOG
                | opcode::SMSG_SPELLSTEALLOG
                | opcode::SMSG_SPELLHEALLOG
                | opcode::SMSG_SPELLENERGIZELOG
                | opcode::SMSG_SPELLLOGEXECUTE
                | opcode::SMSG_PERIODICAURALOG
                | opcode::SMSG_SPELLNONMELEEDAMAGELOG
        ) {
            continue;
        }
        let mut inner_tail = 0;
        entries.push((offset, parse_server_body(opcode, r, &mut inner_tail)?));
    }
    Ok(entries)
}

/// Read a `SMSG_SPLINE_SET_*_SPEED` body: `[packed guid][f32 speed]`, no counter, no ack
/// (vmangos `SendSpeedChangeToAll`, the `> 1_8_4` layout).
fn read_spline_speed(kind: SpeedKind, r: &mut impl Read) -> io::Result<ServerPacket> {
    Ok(ServerPacket::SplineSpeedChange {
        guid: read_packed_guid(r)?,
        kind,
        speed: read_f32_le(r)?,
    })
}

/// Read a `MSG_MOVE_SET_*_SPEED` body: `[packed guid][MovementInfo][f32 speed]`, no ack
/// (vmangos `SendSpeedChangeToObservers`).
fn read_move_set_speed(kind: SpeedKind, r: &mut impl Read) -> io::Result<ServerPacket> {
    let guid = read_packed_guid(r)?;
    let info = movement::read_movement_info_wotlk(r)?;
    Ok(ServerPacket::MoveSetSpeed {
        guid,
        kind,
        flags: info.flags,
        flags2: info.flags2,
        position: info.position,
        orientation: info.orientation,
        pitch: info.pitch,
        time: info.timestamp,
        fall_time: info.fall_time,
        jump: info.jump,
        transport: info.transport,
        spline_elevation: info.spline_elevation,
        speed: read_f32_le(r)?,
    })
}

/// Read a `MSG_MOVE_SET_COLLISION_HGT` body: `[packed guid][MovementInfo][f32 height]`, the speed
/// relays' shape (`0x7406bb`, `0x7406d0`).
fn read_move_set_collision_height(r: &mut impl Read) -> io::Result<ServerPacket> {
    let guid = read_packed_guid(r)?;
    let info = movement::read_movement_info_wotlk(r)?;
    Ok(ServerPacket::MoveCollisionHeight {
        guid,
        flags: info.flags,
        flags2: info.flags2,
        position: info.position,
        orientation: info.orientation,
        pitch: info.pitch,
        time: info.timestamp,
        fall_time: info.fall_time,
        jump: info.jump,
        transport: info.transport,
        spline_elevation: info.spline_elevation,
        height: read_f32_le(r)?,
    })
}

/// Read a `MSG_MOVE_KNOCK_BACK` body: the relay, then the launch's direction x and y, horizontal
/// and vertical speed (`0x71880b`-`0x71882c`). The unit is launched from those four, not from the
/// block's jump tail (`0x718853`): a swim or flight ends and the fall restarts (`0x6f0e30`).
fn read_move_knock_back(r: &mut impl Read) -> io::Result<ServerPacket> {
    let guid = read_packed_guid(r)?;
    let info = movement::read_movement_info_wotlk(r)?;
    let cos_angle = read_f32_le(r)?;
    let sin_angle = read_f32_le(r)?;
    let xy_speed = read_f32_le(r)?;
    let zspeed = read_f32_le(r)?;
    Ok(ServerPacket::PlayerMove {
        guid,
        opcode: opcode::MSG_MOVE_KNOCK_BACK,
        flags: movement::launch_flags(info.flags),
        flags2: info.flags2,
        position: info.position,
        orientation: info.orientation,
        pitch: info.pitch,
        time: info.timestamp,
        fall_time: 0,
        jump: Some(JumpInfo {
            zspeed,
            cos_angle,
            sin_angle,
            xy_speed,
        }),
        transport: info.transport,
        spline_elevation: info.spline_elevation,
    })
}

/// True for an opcode the server relays as `[packed guid][MovementInfo]`, one client handler: the
/// echoed input stream (vmangos `HandleMovementOpcodes`), and the observer leg of root, hover,
/// feather-fall, water-walk and teleport, with no ack and its direction in the flags word.
/// `MSG_MOVE_TELEPORT` (197) has no counter, unlike `MSG_MOVE_TELEPORT_ACK` (199).
const fn is_movement_relay(o: u16) -> bool {
    matches!(
        o,
        opcode::MSG_MOVE_START_FORWARD
            | opcode::MSG_MOVE_START_BACKWARD
            | opcode::MSG_MOVE_STOP
            | opcode::MSG_MOVE_START_STRAFE_LEFT
            | opcode::MSG_MOVE_START_STRAFE_RIGHT
            | opcode::MSG_MOVE_STOP_STRAFE
            | opcode::MSG_MOVE_JUMP
            | opcode::MSG_MOVE_START_TURN_LEFT
            | opcode::MSG_MOVE_START_TURN_RIGHT
            | opcode::MSG_MOVE_STOP_TURN
            | opcode::MSG_MOVE_START_PITCH_UP
            | opcode::MSG_MOVE_START_PITCH_DOWN
            | opcode::MSG_MOVE_STOP_PITCH
            | opcode::MSG_MOVE_SET_RUN_MODE
            | opcode::MSG_MOVE_SET_WALK_MODE
            | opcode::MSG_MOVE_FALL_LAND
            | opcode::MSG_MOVE_START_SWIM
            | opcode::MSG_MOVE_STOP_SWIM
            | opcode::MSG_MOVE_START_SWIM_CHEAT
            | opcode::MSG_MOVE_STOP_SWIM_CHEAT
            | opcode::MSG_MOVE_SET_FACING
            | opcode::MSG_MOVE_SET_PITCH
            | opcode::MSG_MOVE_HEARTBEAT
            | opcode::MSG_MOVE_START_ASCEND
            | opcode::MSG_MOVE_STOP_ASCEND
            | opcode::MSG_MOVE_START_DESCEND
            // Another unit's mode change: the mode rides the `MovementInfo` flags word.
            | opcode::MSG_MOVE_ROOT
            | opcode::MSG_MOVE_UNROOT
            | opcode::MSG_MOVE_HOVER
            | opcode::MSG_MOVE_FEATHER_FALL
            | opcode::MSG_MOVE_WATER_WALK
            | opcode::MSG_MOVE_UPDATE_CAN_FLY
            | opcode::MSG_MOVE_UPDATE_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY
            | opcode::MSG_MOVE_GRAVITY_CHNG
            | opcode::MSG_MOVE_TELEPORT
    )
}

/// `SMSG_ADDON_INFO`'s records, with no count, names or trailer, as the reference reads each:
///
/// ```text
/// u8  status              ; 2 -> [rec+0x29] = 1 (hidden from the Lua index space)
///                         ; 0 -> [rec+0x24] = 2 (rejected)
///                         ; else -> verify the .toc/Bindings.xml signature
/// u8  infoProvided        ; persisted into the .pub and echoed next logon
/// if infoProvided:
///     u8 keyProvided
///     if keyProvided: u8[256] modulus
///     u32 revision
/// u8  urlProvided
/// if urlProvided: u8[256] url
/// ```
///
/// Retail sends the minimal form, 12 records of `{2, 1, 0, 0u32, 0}`. A truncated record ends the
/// walk and keeps the whole records before it, so `statuses[i]` is always record i's.
/// `SMSG_ADDON_INFO` as `0x5f79a0` walks it: one record per addon the request listed
/// (`0x5f79d1`), `u8` status, `u8` info flag, with it a `u8` key flag, the 256-byte key when set and
/// a `u32` revision (`0x5f7a02`-`0x5f7a2d`), then a `u8` URL flag and with it a cstring URL
/// (`0x5f7a60`); then a `u32` banned count and its entries (`0x5f7b95`). A record cut short ends the
/// walk with the statuses so far and no banned list.
fn read_addon_info(
    r: &mut &[u8],
    listed: usize,
) -> (
    Vec<u8>,
    Vec<super::AddonInfoRecord>,
    Vec<super::BannedAddon>,
) {
    let mut statuses = Vec::new();
    let mut records = Vec::new();
    for _ in 0..listed {
        let Some(rec) = read_addon_record(r) else {
            return (statuses, records, Vec::new());
        };
        statuses.push(rec.status);
        records.push(rec);
    }
    let banned = read_banned_addons(r).unwrap_or_default();
    (statuses, records, banned)
}

fn read_addon_record(r: &mut &[u8]) -> Option<super::AddonInfoRecord> {
    let status = read_u8(r).ok()?;
    let info_provided = read_u8(r).ok()?;
    let (public_key, revision) = if info_provided != 0 {
        let key = if read_u8(r).ok()? != 0 {
            if r.len() < 256 {
                return None;
            }
            let mut buf = [0u8; 256];
            buf.copy_from_slice(&r[..256]);
            *r = &r[256..];
            Some(buf)
        } else {
            None
        };
        let rev = read_u32_le(r).ok()?;
        (key, Some(rev))
    } else {
        (None, None)
    };
    let url = if read_u8(r).ok()? != 0 {
        Some(read_cstring(r).ok()?)
    } else {
        None
    };
    Some(super::AddonInfoRecord {
        status,
        info_provided,
        public_key,
        revision,
        url,
    })
}

/// The banned list: per entry a `u32` id, two 16-byte hashes, a `u32` timestamp and a `u32`
/// (`0x5f7bb1`-`0x5f7bea`).
fn read_banned_addons(r: &mut &[u8]) -> io::Result<Vec<super::BannedAddon>> {
    let count = read_u32_le(r)?;
    let mut banned = Vec::new();
    for _ in 0..count {
        let id = read_u32_le(r)?;
        let mut name_md5 = [0u8; 16];
        let mut version_md5 = [0u8; 16];
        io::Read::read_exact(r, &mut name_md5)?;
        io::Read::read_exact(r, &mut version_md5)?;
        banned.push(super::BannedAddon {
            id,
            name_md5,
            version_md5,
            timestamp: read_u32_le(r)?,
            banned: read_u32_le(r)?,
        });
    }
    Ok(banned)
}

/// `SMSG_KICK_REASON` (`0x4d9500`): the `u8` reason, 0 for an empty body (`0x4d9511`). A 16-byte
/// authenticator seed may follow at the glue (`0x4d954b`); it is read past.
fn read_kick_reason(r: &mut &[u8]) -> u8 {
    let reason = read_u8(r).unwrap_or(0);
    let _ = skip(r, 16);
    reason
}

fn skip(r: &mut &[u8], n: usize) -> Option<()> {
    (r.len() >= n).then(|| *r = &r[n..])
}

/// Decode one server packet body into its [`ServerPacket`], ignoring any unread tail that
/// [`parse_server_with_tail`] would report.
pub fn parse_server(opcode: u16, body: &[u8]) -> io::Result<ServerPacket> {
    parse_server_with_tail(opcode, body).map(|(packet, _)| packet)
}

/// 3.3.5a's `SMSG_AUTH_RESPONSE` as the realm connection's auth-response handler (`0x464640`) reads
/// it: `u8 code`; for OK or WAIT_QUEUE with 10 bytes left past the queue's 5 (`0x46469e`), `u32
/// billingTimeRemaining, u8 billingPlanFlags, u32 billingTimeRested, u8 expansion`; then, for
/// WAIT_QUEUE, `u32 position, u8 freeCharacterMigration`. A refusal is the code alone. Deviation: a
/// body too short for the position gives `None` where the client keeps a stale global.
pub fn parse_auth_response_wotlk(body: &[u8]) -> io::Result<ServerPacket> {
    let mut r = body;
    read_auth_response(&mut r)
}

fn read_auth_response(r: &mut &[u8]) -> io::Result<ServerPacket> {
    let result = read_u8(r)?;
    let queued = result == super::AUTH_WAIT_QUEUE;
    let mut billing_time_rested = None;
    let mut expansion = None;
    let mut queue_position = None;
    if result == super::AUTH_OK || queued {
        let reserved = if queued { 5 } else { 0 };
        if r.len().saturating_sub(reserved) >= 10 {
            let _billing_time_remaining = read_u32_le(r)?;
            let _billing_plan_flags = read_u8(r)?;
            billing_time_rested = Some(read_u32_le(r)?);
            // The session's `+0x2f2d`, `GetAccountExpansionLevel()`'s byte (`0x4646cd`).
            expansion = Some(read_u8(r)?);
        }
        if queued {
            queue_position = read_u32_le(r).ok();
        }
    }
    Ok(ServerPacket::AuthResponse {
        result,
        queue_position,
        billing_time_rested,
        expansion,
    })
}

/// 3.3.5a's `SMSG_NAME_QUERY_RESPONSE`, as the 12340 client reads it (`0x6357d0`): a packed
/// guid, `u8` status, then on status 0 the name, the realm name (empty on one realm), `u8` race,
/// gender and class, and a `u8` flag that adds the five declined-name cstrings. Any other status
/// ends the body: a [`super::NameQueryMiss`].
fn read_name_query_response_wotlk(r: &mut &[u8]) -> io::Result<ServerPacket> {
    let guid = crate::wire::read_packed_guid(r)?;
    let status = read_u8(r)?;
    if status != 0 {
        return Ok(ServerPacket::NameQueryMiss {
            guid,
            miss: super::NameQueryMiss::from_status(status),
        });
    }
    let name = read_cstring(r)?;
    let realm = read_cstring(r)?;
    let race = u32::from(read_u8(r)?);
    let gender = u32::from(read_u8(r)?);
    let class = u32::from(read_u8(r)?);
    let declensions = pet::read_declensions(r)?;
    Ok(ServerPacket::NameQueryResponse {
        guid,
        name,
        realm,
        race,
        gender,
        class,
        declensions,
    })
}

/// [`parse_server`], plus how many body bytes the decoder left unread: a count, never a failure,
/// that exposes a decoder shorter than the server's layout. [`ServerPacket::Other`] reports `0`.
/// A body with no 3.3.5a decoder yet ([`UNDECODED`]) is an error.
pub fn parse_server_with_tail(opcode: u16, body: &[u8]) -> io::Result<(ServerPacket, usize)> {
    if UNDECODED.contains(&opcode) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no 3.3.5a decoder for this opcode yet",
        ));
    }
    let mut r = body;
    // The inflated leftover of the compressed update object, the one arm with a second stream.
    let mut inner_tail = 0;
    let packet = parse_server_body(opcode, &mut r, &mut inner_tail)?;
    let tail = match packet {
        ServerPacket::Other { .. } => 0,
        _ => r.len() + inner_tail,
    };
    Ok((packet, tail))
}

/// The opcodes whose 3.3.5a body is known to differ from the layout their arm reads and has no
/// 3.3.5a decoder yet: each failed or left bytes unread against AzerothCore.
const UNDECODED: [u16; 0] = [];

/// The opcode dispatch; `cursor` advances past what the arm read only on success.
fn parse_server_body(
    opcode: u16,
    cursor: &mut &[u8],
    inner_tail: &mut usize,
) -> io::Result<ServerPacket> {
    let mut r: &[u8] = cursor;
    let packet = match opcode {
        // `u32 1`, the seed, then 32 bytes of further seeds.
        opcode::SMSG_AUTH_CHALLENGE => {
            let _one = read_u32_le(&mut r)?;
            let server_seed = read_u32_le(&mut r)?;
            let _seeds = crate::wire::read_array::<32>(&mut r)?;
            ServerPacket::AuthChallenge { server_seed }
        }
        opcode::SMSG_AUTH_RESPONSE => read_auth_response(&mut r)?,
        opcode::SMSG_CHAR_ENUM => {
            let count = read_u8(&mut r)?;
            // vmangos clamps `CharactersPerRealm` to 10 (`World.cpp:629`).
            let mut characters = Vec::with_capacity(capacity_hint(count, 10));
            for _ in 0..count {
                characters.push(Character::read(&mut r)?);
            }
            ServerPacket::CharEnum { characters }
        }
        opcode::SMSG_CHAR_DELETE => ServerPacket::CharDelete {
            result: read_u8(&mut r)?,
        },
        opcode::SMSG_CHAR_CREATE => ServerPacket::CharCreate {
            result: read_u8(&mut r)?,
        },
        opcode::SMSG_CHARACTER_LOGIN_FAILED => ServerPacket::CharacterLoginFailed {
            result: read_u8(&mut r)?,
        },
        opcode::SMSG_UPDATE_OBJECT => ServerPacket::UpdateObject {
            objects: update_object::read_update_object(&mut r)?,
        },
        opcode::SMSG_DESTROY_OBJECT => {
            let guid = read_u64_le(&mut r)?;
            let on_death = read_u8(&mut r)? != 0;
            ServerPacket::DestroyObject { guid, on_death }
        }
        opcode::SMSG_TRIGGER_CINEMATIC => ServerPacket::TriggerCinematic {
            cinematic_id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_COMPRESSED_UPDATE_OBJECT => {
            let _decompressed_size = read_u32_le(&mut r)?;
            // `&mut r` so the cursor advances over the zlib bytes (by value it reads a copy), and
            // `bufread`, not `read`, whose 32 KiB buffer would swallow bytes after the stream.
            let mut decoder = flate2::bufread::ZlibDecoder::new(&mut r);
            let mut decompressed = Vec::new();
            decoder.read_to_end(&mut decompressed)?;
            drop(decoder);
            let mut dr = decompressed.as_slice();
            let objects = update_object::read_update_object(&mut dr)?;
            *inner_tail = dr.len();
            ServerPacket::UpdateObject { objects }
        }
        opcode::SMSG_COMPRESSED_MOVES => ServerPacket::CompressedMoves {
            packets: read_compressed_moves(&mut r)?,
        },
        opcode::SMSG_MULTIPLE_MOVES => ServerPacket::PacketBatch {
            opcode,
            packets: read_multiple_moves(&mut r)?,
        },
        opcode::SMSG_MULTIPLE_PACKETS => ServerPacket::PacketBatch {
            opcode,
            packets: read_multiple_packets(&mut r)?,
        },
        opcode::SMSG_SEND_ALL_COMBAT_LOG => ServerPacket::CombatLogBatch {
            entries: read_combat_log_batch(&mut r)?,
        },
        // `f32` progress (`0x716950`), then the unit's packed guid (`0x71695a`).
        opcode::SMSG_FLIGHT_SPLINE_SYNC => {
            let progress = read_f32_le(&mut r)?;
            ServerPacket::FlightSplineSync {
                progress,
                guid: read_packed_guid(&mut r)?,
            }
        }
        opcode::MSG_MOVE_TIME_SKIPPED => {
            let (guid, lag_ms) = movement::read_move_time_skipped(&mut r)?;
            ServerPacket::MoveTimeSkipped { guid, lag_ms }
        }
        opcode::SMSG_MONSTER_MOVE | opcode::SMSG_MONSTER_MOVE_TRANSPORT => {
            let on_transport = opcode == opcode::SMSG_MONSTER_MOVE_TRANSPORT;
            monster_move::read_monster_move_wotlk(&mut r, on_transport)?
        }
        opcode::MSG_MOVE_TELEPORT_ACK => {
            let guid = read_packed_guid(&mut r)?;
            let counter = read_u32_le(&mut r)?;
            let info = movement::read_movement_info_wotlk(&mut r)?;
            ServerPacket::Teleport {
                guid,
                counter,
                position: info.position,
                orientation: info.orientation,
                transport: info.transport,
            }
        }
        opcode::SMSG_NEW_WORLD => {
            let map = read_u32_le(&mut r)?;
            let position = Vector3d::read(&mut r)?;
            let orientation = read_f32_le(&mut r)?;
            ServerPacket::NewWorld {
                map,
                position,
                orientation,
            }
        }
        opcode::SMSG_LOGIN_VERIFY_WORLD => {
            let map = read_u32_le(&mut r)?;
            let position = Vector3d::read(&mut r)?;
            let orientation = read_f32_le(&mut r)?;
            ServerPacket::LoginVerifyWorld {
                map,
                position,
                orientation,
            }
        }
        opcode::SMSG_TRANSFER_PENDING => {
            // `u32 newMapId`, then `{u32 transportEntry, u32 oldMapId}` only when riding a
            // transport (`Misc.cpp:493-501`), which makes the following NEW_WORLD boat-local.
            let map = read_u32_le(&mut r)?;
            let transport = if r.is_empty() {
                None
            } else {
                let entry = read_u32_le(&mut r)?;
                let old_map = read_u32_le(&mut r)?;
                Some((entry, old_map))
            };
            ServerPacket::TransferPending { map, transport }
        }
        // `u32 map`, `u8 reason`, and a third byte for reasons 7, 8 and 9 (`0x403923`,
        // `0x40392e`; `0x4039c7`, `0x403a1e`, `0x403a75`).
        opcode::SMSG_TRANSFER_ABORTED => {
            let map = read_u32_le(&mut r)?;
            let reason = read_u8(&mut r)?;
            let arg = if matches!(reason, 7..=9) {
                Some(read_u8(&mut r)?)
            } else {
                None
            };
            ServerPacket::TransferAborted { map, reason, arg }
        }
        opcode::SMSG_LOGIN_SETTIMESPEED => {
            let datetime = read_u32_le(&mut r)?;
            let timescale = read_f32_le(&mut r)?;
            // The server's zone offset in hours (`0x7e28e0`); AzerothCore sends 0.
            let zone = read_u32_le(&mut r)?;
            read_to_end(r, "game time and speed")?;
            let clock = GameClock::new(datetime, zone);
            ServerPacket::TimeSpeed {
                hours: clock.hours,
                minutes: clock.minutes,
                day_serial: clock.day_serial,
                timescale,
                packed: clock.packed,
                zone: clock.zone,
            }
        }
        // SETTIMESPEED's first and third fields (`0x7e29d7`/`0x7e29e2`, `0x7e2b50`/`0x7e2b5b`).
        opcode::SMSG_GAMETIME_UPDATE | opcode::SMSG_GAMETIME_SET => {
            let datetime = read_u32_le(&mut r)?;
            let clock = GameClock::new(datetime, read_u32_le(&mut r)?);
            read_to_end(r, "game time")?;
            if opcode == opcode::SMSG_GAMETIME_UPDATE {
                ServerPacket::GameTimeUpdate(clock)
            } else {
                ServerPacket::GameTimeSet(clock)
            }
        }
        opcode::SMSG_GAMESPEED_SET => {
            let timescale = read_f32_le(&mut r)?;
            read_to_end(r, "game speed")?;
            ServerPacket::GameSpeed { timescale }
        }
        // Wall-clock unix seconds (`QueryHandler.cpp:418-423`), not the game clock above.
        opcode::SMSG_QUERY_TIME_RESPONSE => ServerPacket::QueryTimeResponse {
            unix_time: read_u32_le(&mut r)?,
            reset_in: read_u32_le(&mut r)?,
        },
        opcode::SMSG_BINDPOINTUPDATE => {
            // vmangos BindpointUpdate::AppendBodyTo (Packets/Misc.cpp): x, y, z, mapId, areaId.
            let position = Vector3d::read(&mut r)?;
            let map = read_u32_le(&mut r)?;
            let area = read_u32_le(&mut r)?;
            ServerPacket::BindPoint {
                position,
                map,
                area,
            }
        }
        // The ticket response opcodes share one 4-byte body; only the opcode names the verb.
        opcode::SMSG_GMTICKET_GETTICKET => {
            let (status, ticket) = gm_ticket::read_gm_ticket(&mut r)?;
            ServerPacket::GmTicketAnswer {
                status,
                ticket: ticket.map(Box::new),
            }
        }
        opcode::SMSG_GMTICKET_CREATE => ServerPacket::GmTicketCreated {
            response: gm_ticket::read_gm_ticket_response(&mut r)?,
        },
        opcode::SMSG_GMTICKET_UPDATETEXT => ServerPacket::GmTicketUpdated {
            response: gm_ticket::read_gm_ticket_response(&mut r)?,
        },
        opcode::SMSG_GMTICKET_DELETETICKET => ServerPacket::GmTicketDeleted {
            response: gm_ticket::read_gm_ticket_response(&mut r)?,
        },
        opcode::SMSG_GMTICKET_SYSTEMSTATUS => ServerPacket::GmTicketSystemStatus {
            status: gm_ticket::read_gm_ticket_system_status(&mut r)?,
        },
        opcode::SMSG_GM_TICKET_STATUS_UPDATE => ServerPacket::GmTicketStatusUpdate {
            status: gm_ticket::read_gm_ticket_response(&mut r)?,
        },
        opcode::SMSG_GMRESPONSE_DB_ERROR => ServerPacket::GmResponseDbError,
        opcode::SMSG_GMRESPONSE_RECEIVED => ServerPacket::GmResponseReceived {
            response: Box::new(gm_ticket::read_gm_response(&mut r)?),
        },
        opcode::SMSG_GMRESPONSE_STATUS_UPDATE => ServerPacket::GmResponseStatusUpdate {
            show_survey: gm_ticket::read_gm_response_status(&mut r)?,
        },
        opcode::SMSG_BINDER_CONFIRM => ServerPacket::BinderConfirm {
            binder: binder::read_binder_confirm(&mut r)?,
        },
        // The summon question; the answer is the guid back and an agree byte.
        opcode::SMSG_SUMMON_REQUEST => {
            let ask = summon::read_summon_request(&mut r)?;
            ServerPacket::SummonRequest {
                summoner: ask.summoner,
                zone: ask.zone,
                delay_ms: ask.delay_ms,
            }
        }
        // Two-way `MSG_`: inbound is the question (guid, cost); our answer is the guid alone.
        opcode::MSG_TALENT_WIPE_CONFIRM => {
            let ask = progression::read_talent_wipe_confirm(&mut r)?;
            ServerPacket::TalentWipeConfirm {
                trainer: ask.trainer,
                cost: ask.cost,
            }
        }
        opcode::SMSG_TALENTS_INFO => ServerPacket::TalentsInfo(talents::read_talents_info(&mut r)?),
        opcode::SMSG_ALL_ACHIEVEMENT_DATA => {
            ServerPacket::AllAchievementData(achievement::read_all_achievement_data(&mut r)?)
        }
        opcode::SMSG_EQUIPMENT_SET_LIST => {
            ServerPacket::EquipmentSetList(equipment_set::read_equipment_set_list(&mut r)?)
        }
        opcode::SMSG_EQUIPMENT_SET_SAVED => {
            let (id, guid) = equipment_set::read_equipment_set_saved(&mut r)?;
            ServerPacket::EquipmentSetSaved { id, guid }
        }
        opcode::SMSG_EQUIPMENT_SET_USE_RESULT => ServerPacket::EquipmentSetUseResult {
            result: crate::wire::read_u8(&mut r)?,
        },
        opcode::SMSG_TITLE_EARNED => {
            let mask_id = crate::wire::read_u32_le(&mut r)?;
            let earned = crate::wire::read_u32_le(&mut r)? != 0;
            ServerPacket::TitleEarned { mask_id, earned }
        }
        opcode::SMSG_TOTEM_CREATED => {
            ServerPacket::TotemCreated(totem::read_totem_created(&mut r)?)
        }
        opcode::SMSG_CONVERT_RUNE => ServerPacket::ConvertRune(rune::read_convert_rune(&mut r)?),
        opcode::SMSG_RESYNC_RUNES => ServerPacket::ResyncRunes(rune::read_resync_runes(&mut r)?),
        opcode::SMSG_ADD_RUNE_POWER => ServerPacket::AddRunePower {
            mask: rune::read_add_rune_power(&mut r)?,
        },
        opcode::SMSG_ACHIEVEMENT_EARNED => {
            ServerPacket::AchievementEarned(achievement::read_achievement_earned(&mut r)?)
        }
        opcode::SMSG_CRITERIA_UPDATE => {
            ServerPacket::CriteriaUpdate(achievement::read_criteria_update(&mut r)?)
        }
        opcode::SMSG_RESPOND_INSPECT_ACHIEVEMENTS => {
            ServerPacket::InspectAchievements(achievement::read_inspect_achievements(&mut r)?)
        }
        opcode::SMSG_CRITERIA_DELETED => {
            ServerPacket::CriteriaDeleted(achievement::read_deleted_id(&mut r)?)
        }
        opcode::SMSG_ACHIEVEMENT_DELETED => {
            ServerPacket::AchievementDeleted(achievement::read_deleted_id(&mut r)?)
        }
        opcode::SMSG_PET_UNLEARN_CONFIRM => {
            let ask = pet::read_pet_unlearn_confirm(&mut r)?;
            ServerPacket::PetUnlearnConfirm {
                trainer: ask.trainer,
                cost: ask.cost,
            }
        }
        opcode::SMSG_RAID_GROUP_ONLY => {
            let boot = instance::read_raid_group_only(&mut r)?;
            ServerPacket::RaidGroupOnly {
                delay_ms: boot.delay_ms,
                reason: boot.reason,
            }
        }
        opcode::SMSG_AREA_SPIRIT_HEALER_TIME => {
            let t = death::read_area_spirit_healer_time(&mut r)?;
            ServerPacket::AreaSpiritHealerTime {
                healer: t.healer,
                ms: t.ms,
            }
        }
        opcode::SMSG_BATTLEFIELD_STATUS => {
            ServerPacket::BattlefieldStatus(battlefield::read_battlefield_status(&mut r)?)
        }
        opcode::MSG_PVP_LOG_DATA => {
            ServerPacket::PvpLogData(battlefield::read_pvp_log_data(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_LIST => {
            ServerPacket::BattlefieldList(battlefield::read_battlefield_list(&mut r)?)
        }
        opcode::MSG_BATTLEGROUND_PLAYER_POSITIONS => {
            ServerPacket::BattlefieldPositions(battlefield::read_battlefield_positions(&mut r)?)
        }
        opcode::MSG_TABARDVENDOR_ACTIVATE => {
            ServerPacket::TabardVendorActivate(tabard::read_tabard_vendor_activate(&mut r)?)
        }
        opcode::MSG_SAVE_GUILD_EMBLEM => {
            ServerPacket::SaveGuildEmblemResult(tabard::read_save_guild_emblem_result(&mut r)?)
        }
        opcode::SMSG_GROUP_JOINED_BATTLEGROUND => ServerPacket::GroupJoinedBattleground(
            battlefield::read_group_joined_battleground(&mut r)?,
        ),
        opcode::SMSG_BATTLEFIELD_PORT_DENIED => ServerPacket::BattlefieldPortDenied,
        opcode::SMSG_ENABLE_BARBER_SHOP => ServerPacket::EnableBarberShop,
        opcode::SMSG_BARBER_SHOP_RESULT => {
            ServerPacket::BarberShopResult(barber::read_barber_shop_result(&mut r)?)
        }
        opcode::SMSG_ARENA_UNIT_DESTROYED => {
            ServerPacket::ArenaUnitDestroyed(crate::wire::read_u64_le(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_ENTRY_INVITE => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_entry_invite(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_ENTERED => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_entered(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_QUEUE_REQUEST_RESPONSE => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_queue_request_response(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_EJECT_PENDING => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_eject_pending(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_EJECTED => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_ejected(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_QUEUE_INVITE => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_queue_invite(&mut r)?)
        }
        opcode::SMSG_BATTLEFIELD_MGR_STATE_CHANGE => {
            ServerPacket::BattlefieldMgr(battlefield::read_bf_mgr_state_change(&mut r)?)
        }
        opcode::SMSG_ARENA_TEAM_QUERY_RESPONSE => ServerPacket::ArenaTeamQueryResponse(
            arena_team::read_arena_team_query_response(&mut r)?,
        ),
        opcode::SMSG_ARENA_TEAM_ROSTER => {
            ServerPacket::ArenaTeamRoster(arena_team::read_arena_team_roster(&mut r)?)
        }
        opcode::SMSG_ARENA_TEAM_STATS => {
            ServerPacket::ArenaTeamStats(arena_team::read_arena_team_stats(&mut r)?)
        }
        opcode::SMSG_ARENA_TEAM_COMMAND_RESULT => ServerPacket::ArenaTeamCommandResult(
            arena_team::read_arena_team_command_result(&mut r)?,
        ),
        opcode::SMSG_ARENA_TEAM_EVENT => {
            ServerPacket::ArenaTeamEvent(arena_team::read_arena_team_event(&mut r)?)
        }
        opcode::SMSG_ARENA_TEAM_INVITE => {
            let (inviter, team) = arena_team::read_arena_team_invite(&mut r)?;
            ServerPacket::ArenaTeamInvite { inviter, team }
        }
        opcode::SMSG_BATTLEGROUND_PLAYER_JOINED => ServerPacket::BattlegroundPlayer {
            guid: crate::wire::read_u64_le(&mut r)?,
            joined: true,
        },
        opcode::SMSG_BATTLEGROUND_PLAYER_LEFT => ServerPacket::BattlegroundPlayer {
            guid: crate::wire::read_u64_le(&mut r)?,
            joined: false,
        },
        opcode::SMSG_RESET_RANGED_COMBAT_TIMER => ServerPacket::ResetRangedCombatTimer {
            time_ms: read_u32_le(&mut r)?,
        },
        opcode::SMSG_CHAT_NOT_IN_PARTY => ServerPacket::ChatNotInParty {
            chat_type: read_u32_le(&mut r)?,
        },
        opcode::SMSG_TUTORIAL_FLAGS => {
            ServerPacket::TutorialFlags(tutorial::read_tutorial_flags(&mut r)?)
        }
        opcode::SMSG_PLAYERBOUND => {
            let bound = binder::read_player_bound(&mut r)?;
            ServerPacket::PlayerBound {
                binder: bound.binder,
                area: bound.area,
            }
        }
        opcode::SMSG_SET_PROFICIENCY => {
            // vmangos SetProficiency::AppendBodyTo (Packets/Skill.cpp): u8 itemClass + u32 mask.
            let item_class = read_u8(&mut r)?;
            let subclass_mask = read_u32_le(&mut r)?;
            ServerPacket::SetProficiency {
                item_class,
                subclass_mask,
            }
        }
        opcode::SMSG_PLAY_SOUND => ServerPacket::PlaySound {
            sound_id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_PLAY_MUSIC => ServerPacket::PlayMusic {
            music_id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_PLAY_OBJECT_SOUND => ServerPacket::PlayObjectSound {
            sound_id: read_u32_le(&mut r)?,
            guid: read_u64_le(&mut r)?,
        },
        opcode::SMSG_WEATHER => ServerPacket::Weather {
            weather_id: read_u32_le(&mut r)?,
            grade: read_f32_le(&mut r)?,
            instant: read_u8(&mut r)? != 0,
        },
        opcode::SMSG_TEXT_EMOTE => {
            let guid = read_u64_le(&mut r)?;
            let text_emote = read_u32_le(&mut r)?;
            let file_index = read_u32_le(&mut r)? as i32;
            // The target's name, length-prefixed including its NUL (a lone `0x00` for no
            // target); trimmed at the first NUL, so no target reads as "", the untargeted form.
            let namelen = read_u32_le(&mut r)? as usize;
            let mut name = Vec::with_capacity(capacity_hint(namelen, 64));
            for _ in 0..namelen {
                name.push(read_u8(&mut r)?);
            }
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let target_name = String::from_utf8_lossy(&name[..end]).into_owned();
            ServerPacket::TextEmote {
                guid,
                text_emote,
                file_index,
                target_name,
            }
        }
        opcode::SMSG_EMOTE => {
            let emote_id = read_u32_le(&mut r)?;
            let guid = read_u64_le(&mut r)?;
            ServerPacket::Emote { guid, emote_id }
        }
        opcode::SMSG_ITEM_QUERY_SINGLE_RESPONSE => {
            let (entry, info) = items::read_item_query_response_wotlk(&mut r)?;
            ServerPacket::ItemQueryResponse {
                entry,
                info: info.map(Box::new),
            }
        }
        // A `u8` count of single-response records (`0x67cbef`); the debug dump is one record.
        opcode::SMSG_ITEM_QUERY_MULTIPLE_RESPONSE
        | opcode::SMSG_CHEAT_DUMP_ITEMS_DEBUG_ONLY_RESPONSE => {
            let count = match opcode {
                opcode::SMSG_ITEM_QUERY_MULTIPLE_RESPONSE => read_u8(&mut r)?,
                _ => 1,
            };
            let records = (0..count)
                .map(|_| items::read_item_query_record(&mut r))
                .collect::<io::Result<_>>()?;
            ServerPacket::ItemQueryMultiple(records)
        }
        opcode::SMSG_CLIENTCACHE_VERSION => ServerPacket::ClientCacheVersion {
            version: read_u32_le(&mut r)?,
        },
        opcode::SMSG_ACCOUNT_DATA_TIMES => {
            ServerPacket::AccountDataTimes(super::read_account_data_times(&mut r)?)
        }
        opcode::SMSG_UPDATE_ACCOUNT_DATA => {
            ServerPacket::AccountDataUpdate(super::read_update_account_data(&mut r)?)
        }
        // Slot and result, which the reference reads and ignores (`0x6b8fc0`).
        opcode::SMSG_UPDATE_ACCOUNT_DATA_COMPLETE => {
            read_u32_le(&mut r)?;
            read_u32_le(&mut r)?;
            ServerPacket::Other { opcode }
        }
        // A GM-tagged speaker's line on the second; a lane with no named event is read and dropped.
        opcode::SMSG_MESSAGECHAT | opcode::SMSG_GM_MESSAGECHAT => {
            let gm = opcode == opcode::SMSG_GM_MESSAGECHAT;
            match chat::read_message_chat_wotlk(&mut r, gm)? {
                Some(msg) => ServerPacket::MessageChat(msg),
                None => ServerPacket::Other { opcode },
            }
        }
        opcode::SMSG_CHANNEL_NOTIFY => {
            ServerPacket::ChannelNotify(channel::read_channel_notify_wotlk(&mut r)?)
        }
        opcode::SMSG_USERLIST_ADD | opcode::SMSG_USERLIST_REMOVE | opcode::SMSG_USERLIST_UPDATE => {
            use channel::ChannelUserListKind as K;
            let kind = match opcode {
                opcode::SMSG_USERLIST_ADD => K::Add,
                opcode::SMSG_USERLIST_REMOVE => K::Remove,
                _ => K::Update,
            };
            ServerPacket::ChannelUserList(channel::read_channel_user_list(&mut r, kind)?)
        }
        opcode::SMSG_CHANNEL_LIST => {
            let (display, name, flags, members) = channel::read_channel_list(&mut r)?;
            ServerPacket::ChannelList {
                display,
                channel: name,
                flags,
                members,
            }
        }
        opcode::SMSG_CHAT_PLAYER_NOT_FOUND => ServerPacket::ChatPlayerNotFound {
            name: chat::read_chat_player_not_found(&mut r)?,
        },
        opcode::SMSG_CHAT_WRONG_FACTION => ServerPacket::ChatWrongFaction,
        opcode::SMSG_NOTIFICATION => ServerPacket::Notification {
            text: chat::read_notification(&mut r)?,
        },
        opcode::SMSG_AREA_TRIGGER_MESSAGE => ServerPacket::AreaTriggerMessage {
            text: area_trigger::read_area_trigger_message(&mut r)?,
        },
        opcode::SMSG_SERVER_MESSAGE => {
            let (message_type, text) = broadcast::read_server_message(&mut r)?;
            ServerPacket::ServerMessage { message_type, text }
        }
        opcode::SMSG_TRIGGER_MOVIE => ServerPacket::TriggerMovie {
            movie_id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_ZONE_UNDER_ATTACK => ServerPacket::ZoneUnderAttack {
            area_id: broadcast::read_zone_under_attack(&mut r)?,
        },
        opcode::SMSG_DEFENSE_MESSAGE => {
            let (zone_id, text) = broadcast::read_defense_message(&mut r)?;
            ServerPacket::DefenseMessage { zone_id, text }
        }
        opcode::SMSG_INSTANCE_DIFFICULTY => ServerPacket::InstanceDifficulty {
            difficulty: read_u32_le(&mut r)?,
            dynamic: read_u32_le(&mut r)?,
        },
        opcode::SMSG_CHANGEPLAYER_DIFFICULTY_RESULT => {
            ServerPacket::DifficultyChangeResult(instance::read_difficulty_change_result(&mut r)?)
        }
        opcode::SMSG_KICK_REASON => ServerPacket::KickReason {
            reason: read_kick_reason(&mut r),
        },
        opcode::SMSG_LFG_UPDATE_PLAYER => {
            ServerPacket::Lfg(LfgPacket::UpdatePlayer(lfg::read_update_player(&mut r)?))
        }
        opcode::SMSG_LFG_UPDATE_PARTY => {
            ServerPacket::Lfg(LfgPacket::UpdateParty(lfg::read_update_party(&mut r)?))
        }
        opcode::SMSG_UPDATE_LFG_LIST => ServerPacket::Lfg(LfgPacket::UpdateList(Box::new(
            lfg::read_update_list(&mut r)?,
        ))),
        opcode::SMSG_LFG_UPDATE_SEARCH => ServerPacket::Lfg(LfgPacket::UpdateSearch {
            joined: read_u8(&mut r)? != 0,
        }),
        opcode::SMSG_LFG_QUEUE_STATUS => {
            ServerPacket::Lfg(LfgPacket::QueueStatus(lfg::read_queue_status(&mut r)?))
        }
        opcode::SMSG_LFG_DISABLED => ServerPacket::Lfg(LfgPacket::Disabled),
        opcode::SMSG_LFG_PROPOSAL_UPDATE => {
            ServerPacket::Lfg(LfgPacket::Proposal(lfg::read_proposal(&mut r)?))
        }
        opcode::SMSG_LFG_ROLE_CHECK_UPDATE => {
            ServerPacket::Lfg(LfgPacket::RoleCheck(lfg::read_role_check(&mut r)?))
        }
        opcode::SMSG_LFG_ROLE_CHOSEN => ServerPacket::Lfg(lfg::read_role_chosen(&mut r)?),
        opcode::SMSG_LFG_JOIN_RESULT => ServerPacket::Lfg(lfg::read_join_result(&mut r)?),
        opcode::SMSG_LFG_BOOT_PROPOSAL_UPDATE => {
            ServerPacket::Lfg(LfgPacket::Boot(lfg::read_boot(&mut r)?))
        }
        opcode::SMSG_LFG_PLAYER_INFO => ServerPacket::Lfg(lfg::read_player_info(&mut r)?),
        opcode::SMSG_LFG_PARTY_INFO => ServerPacket::Lfg(lfg::read_party_info(&mut r)?),
        opcode::SMSG_LFG_PLAYER_REWARD => {
            ServerPacket::Lfg(LfgPacket::Reward(lfg::read_reward(&mut r)?))
        }
        opcode::SMSG_LFG_TELEPORT_DENIED => {
            ServerPacket::Lfg(LfgPacket::TeleportDenied(read_u32_le(&mut r)?))
        }
        opcode::SMSG_LFG_OFFER_CONTINUE => {
            ServerPacket::Lfg(LfgPacket::OfferContinue(read_u32_le(&mut r)?))
        }
        opcode::SMSG_OPEN_LFG_DUNGEON_FINDER => {
            ServerPacket::Lfg(LfgPacket::OpenFromGossip(read_u32_le(&mut r)?))
        }
        opcode::SMSG_CALENDAR_SEND_CALENDAR => ServerPacket::Calendar(
            CalendarPacket::SendCalendar(Box::new(calendar::read_send_calendar(&mut r)?)),
        ),
        opcode::SMSG_CALENDAR_SEND_EVENT => ServerPacket::Calendar(CalendarPacket::SendEvent(
            Box::new(calendar::read_send_event(&mut r)?),
        )),
        opcode::SMSG_CALENDAR_FILTER_GUILD | opcode::SMSG_CALENDAR_ARENA_TEAM => {
            ServerPacket::Calendar(CalendarPacket::InitialInvites(
                calendar::read_initial_invites(&mut r)?,
            ))
        }
        opcode::SMSG_CALENDAR_EVENT_INVITE => {
            ServerPacket::Calendar(CalendarPacket::Invite(calendar::read_invite(&mut r)?))
        }
        opcode::SMSG_CALENDAR_EVENT_INVITE_REMOVED => {
            ServerPacket::Calendar(calendar::read_invite_removed(&mut r)?)
        }
        opcode::SMSG_CALENDAR_EVENT_STATUS => {
            ServerPacket::Calendar(CalendarPacket::Status(calendar::read_status(&mut r)?))
        }
        opcode::SMSG_CALENDAR_COMMAND_RESULT => ServerPacket::Calendar(
            CalendarPacket::CommandResult(calendar::read_command_result(&mut r)?),
        ),
        opcode::SMSG_CALENDAR_RAID_LOCKOUT_ADDED => {
            ServerPacket::Calendar(calendar::read_lockout_added(&mut r)?)
        }
        opcode::SMSG_CALENDAR_RAID_LOCKOUT_REMOVED => {
            ServerPacket::Calendar(calendar::read_lockout_removed(&mut r)?)
        }
        opcode::SMSG_CALENDAR_RAID_LOCKOUT_UPDATED => {
            ServerPacket::Calendar(calendar::read_lockout_updated(&mut r)?)
        }
        opcode::SMSG_CALENDAR_EVENT_INVITE_ALERT => ServerPacket::Calendar(
            CalendarPacket::InviteAlert(calendar::read_invite_alert(&mut r)?),
        ),
        opcode::SMSG_CALENDAR_EVENT_INVITE_REMOVED_ALERT => {
            ServerPacket::Calendar(calendar::read_invite_removed_alert(&mut r)?)
        }
        opcode::SMSG_CALENDAR_EVENT_INVITE_STATUS_ALERT => {
            ServerPacket::Calendar(calendar::read_invite_status_alert(&mut r)?)
        }
        opcode::SMSG_CALENDAR_EVENT_REMOVED_ALERT => {
            ServerPacket::Calendar(calendar::read_event_removed_alert(&mut r)?)
        }
        opcode::SMSG_CALENDAR_EVENT_UPDATED_ALERT => {
            ServerPacket::Calendar(CalendarPacket::EventUpdatedAlert(Box::new(
                calendar::read_event_updated_alert(&mut r)?,
            )))
        }
        opcode::SMSG_CALENDAR_EVENT_MODERATOR_STATUS_ALERT => {
            ServerPacket::Calendar(calendar::read_moderator_status_alert(&mut r)?)
        }
        opcode::SMSG_CALENDAR_SEND_NUM_PENDING => {
            ServerPacket::Calendar(CalendarPacket::NumPending(read_u32_le(&mut r)?))
        }
        opcode::SMSG_CALENDAR_EVENT_INVITE_NOTES => {
            ServerPacket::Calendar(calendar::read_invite_notes(&mut r)?)
        }
        opcode::SMSG_CALENDAR_EVENT_INVITE_NOTES_ALERT => {
            ServerPacket::Calendar(calendar::read_invite_notes_alert(&mut r)?)
        }
        opcode::SMSG_CALENDAR_CLEAR_PENDING_ACTION => {
            ServerPacket::Calendar(CalendarPacket::ClearPendingAction)
        }
        opcode::SMSG_CHAT_RESTRICTED => ServerPacket::ChatRestricted {
            kind: read_u8(&mut r)?,
        },
        opcode::SMSG_PLAYED_TIME => {
            let (total, level, show) = chat::read_played_time(&mut r)?;
            ServerPacket::PlayedTime { total, level, show }
        }
        opcode::MSG_RANDOM_ROLL => {
            let (min, max, roll, guid) = chat::read_random_roll(&mut r)?;
            ServerPacket::RandomRoll {
                min,
                max,
                roll,
                guid,
            }
        }
        opcode::SMSG_INVENTORY_CHANGE_FAILURE => {
            ServerPacket::InventoryChangeFailure(items::read_inventory_change_failure(&mut r)?)
        }
        opcode::SMSG_INITIAL_SPELLS => {
            let (spell_ids, cooldowns) = spellbook::read_initial_spells(&mut r)?;
            ServerPacket::InitialSpells {
                spell_ids,
                cooldowns,
            }
        }
        opcode::SMSG_ACTION_BUTTONS => {
            let (state, buttons) = action_bar::read_action_buttons(&mut r)?;
            ServerPacket::ActionButtons { state, buttons }
        }
        opcode::SMSG_LEARNED_SPELL => ServerPacket::LearnedSpell {
            spell_id: spellbook::read_learned_spell(&mut r)?,
        },
        opcode::SMSG_REMOVED_SPELL => ServerPacket::RemovedSpell {
            spell_id: spellbook::read_removed_spell(&mut r)?,
        },
        opcode::SMSG_SUPERCEDED_SPELL => {
            let (old_spell_id, new_spell_id) = spellbook::read_superceded_spell(&mut r)?;
            ServerPacket::SupercededSpell {
                old_spell_id,
                new_spell_id,
            }
        }
        opcode::SMSG_CAST_RESULT => {
            let (cast_count, spell_id, outcome) = spells::read_cast_result(&mut r)?;
            ServerPacket::CastResult {
                cast_count,
                spell_id,
                outcome,
            }
        }
        opcode::SMSG_PET_SPELLS => ServerPacket::PetSpells(pet::read_pet_spells(&mut r)?),
        opcode::SMSG_PET_MODE => ServerPacket::PetMode(pet::read_pet_mode(&mut r)?),
        opcode::SMSG_PET_ACTION_FEEDBACK => {
            let (reason, spell) = pet::read_pet_action_feedback(&mut r)?;
            ServerPacket::PetActionFeedback { reason, spell }
        }
        // The 12340 handler (`0x806c30`) reads `SMSG_CAST_FAILED`'s body.
        opcode::SMSG_PET_CAST_FAILED => {
            let (cast_count, spell_id, outcome) = spells::read_cast_result(&mut r)?;
            ServerPacket::PetCastFailed {
                cast_count,
                spell_id,
                outcome,
            }
        }
        opcode::SMSG_PET_TAME_FAILURE => ServerPacket::PetTameFailure {
            reason: pet::read_pet_tame_failure(&mut r)?,
        },
        opcode::SMSG_PET_NAME_INVALID => {
            let (code, name, declensions) = pet::read_pet_name_invalid(&mut r)?;
            ServerPacket::PetNameInvalid {
                code,
                name,
                declensions,
            }
        }
        // An empty body on both sides: vmangos writes nothing and the reference reads nothing.
        opcode::SMSG_PET_BROKEN => ServerPacket::PetBroken,
        opcode::SMSG_PET_ACTION_SOUND => {
            let (pet_guid, talk) = pet::read_pet_action_sound(&mut r)?;
            ServerPacket::PetActionSound { pet_guid, talk }
        }
        opcode::SMSG_PET_DISMISS_SOUND => {
            let (model_id, position) = pet::read_pet_dismiss_sound(&mut r)?;
            ServerPacket::PetDismissSound { model_id, position }
        }
        opcode::SMSG_PET_LEARNED_SPELL => ServerPacket::PetLearnedSpell {
            spell_id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_PET_UNLEARNED_SPELL => ServerPacket::PetUnlearnedSpell {
            spell_id: read_u32_le(&mut r)?,
        },
        // The reference reads no body.
        opcode::SMSG_PET_RENAMEABLE => ServerPacket::PetRenameable,
        opcode::SMSG_PET_GUIDS => ServerPacket::PetGuids(pet::read_pet_guids(&mut r)?),
        opcode::SMSG_ATTACKSTART => {
            let (attacker, victim) = attack::read_attack_start(&mut r)?;
            ServerPacket::AttackStart { attacker, victim }
        }
        opcode::SMSG_ATTACKSTOP | opcode::SMSG_COMBAT_EVENT_FAILED => {
            let (attacker, victim, face_victim) = attack::read_attack_stop(&mut r)?;
            ServerPacket::AttackStop {
                attacker,
                victim,
                face_victim,
            }
        }
        opcode::SMSG_ATTACKERSTATEUPDATE => {
            ServerPacket::AttackerState(attack::read_attacker_state(&mut r)?)
        }
        // The empty swing refusals. `SMSG_ATTACKSWING_NOTSTANDING` (`0x147`) is absent on purpose:
        // the reference never registers it and vmangos never sends it.
        opcode::SMSG_ATTACKSWING_NOTINRANGE => {
            ServerPacket::AttackSwingError(AttackSwingError::NotInRange)
        }
        opcode::SMSG_ATTACKSWING_BADFACING => {
            ServerPacket::AttackSwingError(AttackSwingError::BadFacing)
        }
        opcode::SMSG_ATTACKSWING_DEADTARGET | opcode::SMSG_ATTACKSWING_CANT_ATTACK => {
            ServerPacket::AttackSwingError(AttackSwingError::DeadOrUnattackable)
        }
        // The family's fourth arm, registered with the spell handlers: same empty body, same act.
        opcode::SMSG_CANCEL_COMBAT => ServerPacket::CancelCombat,
        opcode::SMSG_FEIGN_DEATH_RESISTED => ServerPacket::FeignDeathResisted,
        opcode::SMSG_AI_REACTION => {
            let (unit, reaction) = attack::read_ai_reaction(&mut r)?;
            ServerPacket::AiReaction { unit, reaction }
        }
        opcode::SMSG_SPELL_START => ServerPacket::SpellStart(spells::read_spell_start(&mut r)?),
        opcode::SMSG_SPELL_GO => ServerPacket::SpellGo(spells::read_spell_go(&mut r)?),
        opcode::SMSG_NOTIFY_DEST_LOC_SPELL_CAST => {
            ServerPacket::DestLocSpellCast(spells::read_dest_loc_spell_cast(&mut r)?)
        }
        opcode::SMSG_SPELL_UPDATE_CHAIN_TARGETS => {
            ServerPacket::SpellChainTargets(spells::read_spell_chain_targets(&mut r)?)
        }
        opcode::SMSG_SPELL_FAILED_OTHER | opcode::SMSG_SPELL_FAILURE => {
            let (caster, cast_count, spell_id, reason, wire_reason) =
                spells::read_spell_failed(&mut r)?;
            ServerPacket::SpellFailed {
                other: opcode == opcode::SMSG_SPELL_FAILED_OTHER,
                caster,
                cast_count,
                spell_id,
                reason,
                wire_reason,
            }
        }
        opcode::SMSG_SPELL_DELAYED => {
            let (caster, delay_ms) = spells::read_spell_delayed(&mut r)?;
            ServerPacket::SpellDelayed { caster, delay_ms }
        }
        opcode::SMSG_CANCEL_AUTO_REPEAT => ServerPacket::CancelAutoRepeat {
            guid: read_packed_guid(&mut r)?,
        },
        opcode::SMSG_SPELL_COOLDOWN => {
            let (caster, flags, cooldowns) = spellbook::read_spell_cooldown(&mut r)?;
            ServerPacket::SpellCooldownList {
                caster,
                flags,
                cooldowns,
            }
        }
        opcode::SMSG_ITEM_COOLDOWN => {
            let (item_guid, spell_id) = spellbook::read_item_cooldown(&mut r)?;
            ServerPacket::ItemCooldown {
                item_guid,
                spell_id,
            }
        }
        opcode::SMSG_INSPECT_TALENT => {
            let (guid, talents, items) = item_ops::read_inspect_talent(&mut r)?;
            ServerPacket::InspectTalent {
                guid,
                talents,
                items,
            }
        }
        opcode::SMSG_SOCKET_GEMS_RESULT => {
            let (item, enchants) = item_ops::read_socket_gems_result(&mut r)?;
            ServerPacket::SocketGemsResult { item, enchants }
        }
        opcode::SMSG_ITEM_REFUND_INFO_RESPONSE => {
            let (item, record) = item_ops::read_item_refund_info(&mut r)?;
            ServerPacket::ItemRefundInfo { item, record }
        }
        opcode::SMSG_ITEM_REFUND_RESULT => {
            let (item, result, cost) = item_ops::read_item_refund_result(&mut r)?;
            ServerPacket::ItemRefundResult { item, result, cost }
        }
        opcode::SMSG_READ_ITEM_OK => ServerPacket::ReadItemOk {
            item: read_u64_le(&mut r)?,
        },
        opcode::SMSG_READ_ITEM_FAILED => {
            let (item, failure) = item_ops::read_read_item_failed(&mut r)?;
            ServerPacket::ReadItemFailed { item, failure }
        }
        opcode::SMSG_GAMEOBJECT_PAGETEXT => ServerPacket::GameObjectPageText {
            guid: read_u64_le(&mut r)?,
        },
        opcode::SMSG_ITEM_NAME_QUERY_RESPONSE => {
            let (entry, name) = item_ops::read_item_name_query_response(&mut r)?;
            ServerPacket::ItemNameQueryResponse { entry, name }
        }
        opcode::SMSG_ITEM_TIME_UPDATE => {
            let (item_guid, seconds) = items::read_item_time(&mut r)?;
            ServerPacket::ItemTime { item_guid, seconds }
        }
        opcode::SMSG_ITEM_ENCHANT_TIME_UPDATE => {
            let (item_guid, slot, seconds) = items::read_item_enchant_time(&mut r)?;
            ServerPacket::ItemEnchantTime {
                item_guid,
                slot,
                seconds,
            }
        }
        // One body, two tables: the opcode picks, as the reference's `cmp edi,0x267` does.
        opcode::SMSG_SET_FLAT_SPELL_MODIFIER | opcode::SMSG_SET_PCT_SPELL_MODIFIER => {
            let (mask_bit, op, value) = spells::read_set_spell_modifier(&mut r)?;
            ServerPacket::SpellModifier {
                flat: opcode == opcode::SMSG_SET_FLAT_SPELL_MODIFIER,
                mask_bit,
                op,
                value,
            }
        }
        opcode::SMSG_COOLDOWN_EVENT => {
            let (spell_id, caster) = spellbook::read_cooldown_event(&mut r)?;
            ServerPacket::CooldownEvent { spell_id, caster }
        }
        opcode::SMSG_CLEAR_COOLDOWN => {
            let (spell_id, caster) = spellbook::read_cooldown_event(&mut r)?;
            ServerPacket::ClearCooldown { spell_id, caster }
        }
        opcode::SMSG_POWER_UPDATE => {
            let (guid, power_type, value) = unit_state::read_power_update(&mut r)?;
            ServerPacket::PowerUpdate {
                guid,
                power_type,
                value,
            }
        }
        opcode::SMSG_HEALTH_UPDATE => {
            let (guid, value) = unit_state::read_health_update(&mut r)?;
            ServerPacket::HealthUpdate { guid, value }
        }
        opcode::SMSG_FORCE_DISPLAY_UPDATE => ServerPacket::ForceDisplayUpdate {
            guid: read_packed_guid(&mut r)?,
        },
        opcode::SMSG_CAMERA_SHAKE => {
            let (group, sound_kit) = unit_state::read_camera_shake(&mut r)?;
            ServerPacket::CameraShake { group, sound_kit }
        }
        opcode::SMSG_UPDATE_COMBO_POINTS => {
            let (target, points) = unit_state::read_combo_points(&mut r)?;
            ServerPacket::ComboPoints { target, points }
        }
        opcode::SMSG_PET_UPDATE_COMBO_POINTS => {
            let (pet, target, points) = unit_state::read_pet_combo_points(&mut r)?;
            ServerPacket::PetComboPoints {
                pet,
                target,
                points,
            }
        }
        opcode::SMSG_MODIFY_COOLDOWN => {
            let (spell_id, caster, delay_ms) = unit_state::read_modify_cooldown(&mut r)?;
            ServerPacket::ModifyCooldown {
                spell_id,
                caster,
                delay_ms,
            }
        }
        opcode::SMSG_CLEAR_TARGET => ServerPacket::ClearTarget {
            guid: read_u64_le(&mut r)?,
        },
        opcode::SMSG_HIGHEST_THREAT_UPDATE => {
            ServerPacket::ThreatUpdate(threat::read_threat_update(&mut r, true)?)
        }
        opcode::SMSG_THREAT_UPDATE => {
            ServerPacket::ThreatUpdate(threat::read_threat_update(&mut r, false)?)
        }
        opcode::SMSG_THREAT_REMOVE => {
            let (unit, victim) = threat::read_threat_remove(&mut r)?;
            ServerPacket::ThreatRemove { unit, victim }
        }
        opcode::SMSG_PLAYER_VEHICLE_DATA => {
            let (guid, vehicle_id) = vehicle::read_player_vehicle_data(&mut r)?;
            ServerPacket::PlayerVehicleData { guid, vehicle_id }
        }
        opcode::SMSG_ON_CANCEL_EXPECTED_RIDE_VEHICLE_AURA => {
            ServerPacket::CancelExpectedRideVehicleAura
        }
        opcode::SMSG_SET_PROJECTILE_POSITION => {
            let (caster, cast_id, position) = vehicle::read_set_projectile_position(&mut r)?;
            ServerPacket::SetProjectilePosition {
                caster,
                cast_id,
                position,
            }
        }
        opcode::SMSG_THREAT_CLEAR => ServerPacket::ThreatClear {
            unit: read_packed_guid(&mut r)?,
        },
        opcode::SMSG_DISMOUNT => ServerPacket::Dismount {
            guid: read_packed_guid(&mut r)?,
        },
        opcode::SMSG_MIRRORIMAGE_DATA => {
            let (guid, image) = unit_state::read_mirror_image(&mut r)?;
            ServerPacket::MirrorImageData { guid, image }
        }
        opcode::SMSG_SET_FORCED_REACTIONS => ServerPacket::ForcedReactions {
            reactions: unit_state::read_forced_reactions(&mut r)?,
        },
        opcode::SMSG_COOLDOWN_CHEAT => ServerPacket::CooldownCheat {
            caster: spellbook::read_cooldown_cheat(&mut r)?,
        },
        opcode::MSG_CHANNEL_START => {
            let (caster, spell_id, duration_ms) = spells::read_channel_start(&mut r)?;
            ServerPacket::ChannelStart {
                caster,
                spell_id,
                duration_ms,
            }
        }
        opcode::SMSG_RESUME_CAST_BAR => {
            ServerPacket::ResumeCastBar(spells::read_resume_cast_bar(&mut r)?)
        }
        opcode::MSG_CHANNEL_UPDATE => {
            let (caster, remaining_ms) = spells::read_channel_update(&mut r)?;
            ServerPacket::ChannelUpdate {
                caster,
                remaining_ms,
            }
        }
        opcode::SMSG_AURA_UPDATE_ALL | opcode::SMSG_AURA_UPDATE => ServerPacket::AuraUpdate(
            aura::read_aura_update(&mut r, opcode == opcode::SMSG_AURA_UPDATE_ALL)?,
        ),
        opcode::SMSG_PLAY_SPELL_VISUAL => {
            let (unit, kit_id) = spells::read_play_spell_visual(&mut r)?;
            ServerPacket::PlaySpellVisual { unit, kit_id }
        }
        opcode::SMSG_PLAY_SPELL_IMPACT => {
            let (unit, kit_id) = spells::read_play_spell_visual(&mut r)?;
            ServerPacket::PlaySpellImpact { unit, kit_id }
        }
        opcode::SMSG_SPELLNONMELEEDAMAGELOG => {
            ServerPacket::SpellDamageLog(combat_log::read_spell_damage_log(&mut r)?)
        }
        opcode::SMSG_PERIODICAURALOG => {
            ServerPacket::PeriodicAuraLog(combat_log::read_periodic_aura_log(&mut r)?)
        }
        opcode::SMSG_SPELLDAMAGESHIELD => {
            ServerPacket::DamageShield(combat_log::read_damage_shield(&mut r)?)
        }
        opcode::SMSG_SPELLHEALLOG => {
            ServerPacket::SpellHealLog(combat_log::read_spell_heal_log(&mut r)?)
        }
        opcode::SMSG_SPELLENERGIZELOG => {
            ServerPacket::SpellEnergizeLog(combat_log::read_spell_energize_log(&mut r)?)
        }
        opcode::SMSG_ENVIRONMENTALDAMAGELOG => {
            ServerPacket::EnvironmentalDamageLog(combat_log::read_environmental_damage_log(&mut r)?)
        }
        opcode::SMSG_SPELLLOGMISS => {
            ServerPacket::SpellLogMiss(combat_log::read_spell_log_miss(&mut r)?)
        }
        opcode::SMSG_PARTYKILLLOG => {
            ServerPacket::PartyKillLog(combat_log::read_party_kill_log(&mut r)?)
        }
        opcode::SMSG_SPELLINSTAKILLLOG => {
            ServerPacket::SpellInstaKillLog(combat_log::read_spell_insta_kill_log(&mut r)?)
        }
        // One body, two sentences: only the opcode tells them apart.
        opcode::SMSG_PROCRESIST => {
            ServerPacket::ProcResist(combat_log::read_spell_outcome_log(&mut r)?)
        }
        opcode::SMSG_SPELLORDAMAGE_IMMUNE => {
            ServerPacket::SpellOrDamageImmune(combat_log::read_spell_outcome_log(&mut r)?)
        }
        opcode::SMSG_SPELLDISPELLOG | opcode::SMSG_SPELLSTEALLOG | opcode::SMSG_SPELLBREAKLOG => {
            let kind = match opcode {
                opcode::SMSG_SPELLSTEALLOG => combat_log::SpellRemoveKind::Steal,
                opcode::SMSG_SPELLBREAKLOG => combat_log::SpellRemoveKind::Break,
                _ => combat_log::SpellRemoveKind::Dispel,
            };
            ServerPacket::SpellRemoveLog(combat_log::read_spell_remove_log(&mut r, kind)?)
        }
        opcode::SMSG_DISPEL_FAILED => {
            ServerPacket::DispelFailed(combat_log::read_dispel_failed(&mut r)?)
        }
        opcode::SMSG_ENCHANTMENTLOG => {
            ServerPacket::EnchantmentLog(combat_log::read_enchantment_log(&mut r)?)
        }
        opcode::SMSG_SPELLLOGEXECUTE => {
            ServerPacket::SpellLogExecute(combat_log::read_spell_log_execute(&mut r)?)
        }
        opcode::SMSG_DESTRUCTIBLE_BUILDING_DAMAGE => {
            ServerPacket::BuildingDamage(combat_log::read_building_damage(&mut r)?)
        }
        opcode::SMSG_LOG_XPGAIN => ServerPacket::XpGain(progression::read_xp_gain(&mut r)?),
        opcode::SMSG_EXPLORATION_EXPERIENCE => {
            ServerPacket::ExplorationXp(progression::read_exploration_xp(&mut r)?)
        }
        opcode::SMSG_LEVELUP_INFO => {
            ServerPacket::LevelUp(progression::read_level_up_info(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_STATUS => {
            let (npc, status) = quest::read_questgiver_status(&mut r)?;
            ServerPacket::QuestGiverStatus { npc, status }
        }
        opcode::SMSG_QUESTGIVER_STATUS_MULTIPLE => {
            ServerPacket::QuestGiverStatusMultiple(quest::read_questgiver_status_multiple(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_QUEST_LIST => {
            ServerPacket::QuestGiverQuestList(quest::read_questgiver_quest_list(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_QUEST_DETAILS => {
            ServerPacket::QuestGiverDetails(quest::read_questgiver_quest_details(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_REQUEST_ITEMS => {
            ServerPacket::QuestGiverRequestItems(quest::read_questgiver_request_items(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_OFFER_REWARD => {
            ServerPacket::QuestGiverOfferReward(quest::read_questgiver_offer_reward(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_QUEST_COMPLETE => {
            ServerPacket::QuestGiverComplete(quest::read_questgiver_quest_complete(&mut r)?)
        }
        opcode::SMSG_QUESTGIVER_QUEST_INVALID => ServerPacket::QuestGiverInvalid {
            msg: quest::read_questgiver_quest_invalid(&mut r)?,
        },
        opcode::SMSG_QUESTGIVER_QUEST_FAILED => {
            let (quest_id, reason) = quest::read_questgiver_quest_failed(&mut r)?;
            ServerPacket::QuestGiverFailed { quest_id, reason }
        }
        opcode::SMSG_QUEST_QUERY_RESPONSE => {
            ServerPacket::QuestQueryResponse(Box::new(quest::read_quest_query_response(&mut r)?))
        }
        opcode::SMSG_QUEST_POI_QUERY_RESPONSE => {
            ServerPacket::QuestPoiQueryResponse(quest::read_quest_poi_query_response(&mut r)?)
        }
        opcode::SMSG_QUESTLOG_FULL => ServerPacket::QuestLogFull,
        opcode::MSG_QUEST_PUSH_RESULT => {
            ServerPacket::QuestPushResult(quest::read_quest_push_result(&mut r)?)
        }
        opcode::SMSG_QUEST_CONFIRM_ACCEPT => {
            ServerPacket::QuestConfirmAccept(quest::read_quest_confirm_accept(&mut r)?)
        }
        opcode::SMSG_QUESTUPDATE_COMPLETE => ServerPacket::QuestUpdateComplete {
            quest_id: quest::read_quest_update_complete(&mut r)?,
        },
        opcode::SMSG_QUESTUPDATE_FAILED => ServerPacket::QuestUpdateFailed {
            quest_id: quest::read_quest_update_failed(&mut r)?,
        },
        opcode::SMSG_QUESTUPDATE_FAILEDTIMER => ServerPacket::QuestUpdateFailedTimer {
            quest_id: quest::read_quest_update_failedtimer(&mut r)?,
        },
        opcode::SMSG_QUESTUPDATE_ADD_KILL => {
            let (quest_id, entry, count, required, guid) =
                quest::read_quest_update_add_kill(&mut r)?;
            ServerPacket::QuestUpdateAddKill {
                quest_id,
                entry,
                count,
                required,
                guid,
            }
        }
        opcode::SMSG_QUESTUPDATE_ADD_ITEM => {
            let (item_id, count) = quest::read_quest_update_add_item(&mut r)?;
            ServerPacket::QuestUpdateAddItem { item_id, count }
        }
        opcode::SMSG_QUESTUPDATE_ADD_PVP_KILL => {
            let (quest_id, count) = quest::read_quest_update_add_pvp_kill(&mut r)?;
            ServerPacket::QuestUpdateAddPvpKill { quest_id, count }
        }
        opcode::SMSG_QUEST_FORCE_REMOVE => ServerPacket::QuestForceRemove {
            quest_id: quest::read_quest_force_remove(&mut r)?,
        },
        opcode::SMSG_QUERY_QUESTS_COMPLETED_RESPONSE => {
            ServerPacket::QuestsCompleted(quest::read_quests_completed(&mut r)?)
        }
        opcode::SMSG_GOSSIP_MESSAGE => {
            ServerPacket::GossipMessage(gossip::read_gossip_message(&mut r)?)
        }
        opcode::SMSG_GOSSIP_COMPLETE => ServerPacket::GossipComplete,
        opcode::SMSG_GOSSIP_POI => ServerPacket::GossipPoi(gossip::read_gossip_poi(&mut r)?),
        opcode::SMSG_NPC_TEXT_UPDATE => match gossip::read_npc_text_update(&mut r)? {
            (text_id, Some(blocks)) => ServerPacket::NpcText { text_id, blocks },
            (text_id, None) => ServerPacket::NpcTextMiss { text_id },
        },
        opcode::SMSG_LIST_INVENTORY => {
            let vendor::VendorList {
                vendor,
                items,
                error,
            } = vendor::read_list_inventory(&mut r)?;
            ServerPacket::VendorList {
                vendor,
                items,
                error,
            }
        }
        opcode::SMSG_BUY_ITEM => {
            let (vendor, slot, new_count, purchase_count) = vendor::read_buy_item(&mut r)?;
            ServerPacket::BuyItem {
                vendor,
                slot,
                new_count,
                purchase_count,
            }
        }
        opcode::SMSG_SELL_ITEM => {
            let (vendor, item_guid, reason) = vendor::read_sell_item(&mut r)?;
            ServerPacket::SellItemResult {
                vendor,
                item_guid,
                reason,
            }
        }
        opcode::SMSG_BUY_FAILED => {
            let (vendor, item_entry, reason) = vendor::read_buy_failed(&mut r)?;
            ServerPacket::BuyFailed {
                vendor,
                item_entry,
                reason,
            }
        }
        opcode::SMSG_SHOW_BANK => {
            let banker = bank::read_show_bank(&mut r)?;
            ServerPacket::ShowBank { banker }
        }
        opcode::SMSG_BUY_BANK_SLOT_RESULT => {
            let result = bank::read_buy_bank_slot_result(&mut r)?;
            ServerPacket::BuyBankSlotResult { result }
        }
        opcode::SMSG_TRAINER_LIST => {
            let (trainer, trainer_type, services, title) = trainer::read_trainer_list(&mut r)?;
            ServerPacket::TrainerList {
                trainer,
                trainer_type,
                services,
                title,
            }
        }
        opcode::SMSG_TRAINER_BUY_SUCCEEDED => {
            let (trainer, spell_id) = trainer::read_trainer_buy_succeeded(&mut r)?;
            ServerPacket::TrainerBuySucceeded { trainer, spell_id }
        }
        opcode::SMSG_TRAINER_BUY_FAILED => {
            let (trainer, spell_id, error) = trainer::read_trainer_buy_failed(&mut r)?;
            ServerPacket::TrainerBuyFailed {
                trainer,
                spell_id,
                error,
            }
        }
        opcode::MSG_LIST_STABLED_PETS => {
            let (npc, num_stable_slots, pets) = stable::read_list_stabled_pets(&mut r)?;
            ServerPacket::ListStabledPets {
                npc,
                num_stable_slots,
                pets,
            }
        }
        opcode::SMSG_INVALIDATE_PLAYER => ServerPacket::InvalidatePlayer {
            guid: read_u64_le(&mut r)?,
        },
        opcode::SMSG_STABLE_RESULT => {
            let result = stable::read_stable_result(&mut r)?;
            ServerPacket::StableResult { result }
        }
        opcode::SMSG_LOOT_RESPONSE => {
            let (guid, body) = loot::read_loot_response(&mut r)?;
            match body {
                loot::LootResponseBody::Items {
                    loot_type,
                    gold,
                    items,
                } => ServerPacket::LootResponse {
                    guid,
                    loot_type,
                    gold,
                    items,
                },
                loot::LootResponseBody::Error { error } => ServerPacket::LootError { guid, error },
            }
        }
        opcode::SMSG_LOOT_RELEASE_RESPONSE => {
            let (guid, result) = loot::read_loot_release_response(&mut r)?;
            ServerPacket::LootReleaseResponse { guid, result }
        }
        opcode::SMSG_LOOT_REMOVED => ServerPacket::LootRemoved {
            slot: loot::read_loot_removed(&mut r)?,
        },
        opcode::SMSG_LOOT_MONEY_NOTIFY => {
            let (amount, solo) = loot::read_loot_money_notify(&mut r)?;
            ServerPacket::LootMoneyNotify { amount, solo }
        }
        opcode::SMSG_LOOT_CLEAR_MONEY => ServerPacket::LootClearMoney,
        opcode::SMSG_LOOT_START_ROLL => {
            ServerPacket::LootStartRoll(loot::read_loot_start_roll(&mut r)?)
        }
        opcode::SMSG_LOOT_ROLL => ServerPacket::LootRoll(loot::read_loot_roll(&mut r)?),
        opcode::SMSG_LOOT_LIST => ServerPacket::LootList(loot::read_loot_list(&mut r)?),
        opcode::SMSG_OVERRIDE_LIGHT => {
            ServerPacket::OverrideLight(super::notices::read_override_light(&mut r)?)
        }
        opcode::SMSG_WORLD_STATE_UI_TIMER_UPDATE => {
            ServerPacket::UiTime(super::notices::read_ui_time(&mut r)?)
        }
        opcode::SMSG_ARENA_ERROR => {
            let (error, team_type) = super::notices::read_arena_error(&mut r)?;
            ServerPacket::ArenaError { error, team_type }
        }
        opcode::SMSG_PROPOSE_LEVEL_GRANT => ServerPacket::ProposeLevelGrant {
            granter: super::notices::read_propose_level_grant(&mut r)?,
        },
        opcode::SMSG_REFER_A_FRIEND_FAILURE => {
            let (error, name) = super::notices::read_refer_a_friend_failure(&mut r)?;
            ServerPacket::ReferAFriendFailure { error, name }
        }
        opcode::SMSG_PLAYERBINDERROR
        | opcode::SMSG_REMOVED_FROM_PVP_QUEUE
        | opcode::SMSG_INVALID_PROMOTION_CODE
        | opcode::SMSG_OFFER_PETITION_ERROR
        | opcode::SMSG_ARENA_TEAM_CHANGE_FAILED_QUEUED
        | opcode::SMSG_BATTLEGROUND_INFO_THROTTLED
        | opcode::SMSG_PLAY_TIME_WARNING
        | opcode::SMSG_REPORT_PVP_AFK_RESULT
        | opcode::SMSG_REFER_A_FRIEND_EXPIRED
        | opcode::SMSG_TALENTS_INVOLUNTARILY_RESET => {
            ServerPacket::Notice(super::notices::read_world_notice(opcode, &mut r)?)
        }
        opcode::SMSG_SEND_UNLEARN_SPELLS => {
            ServerPacket::UnlearnSpells(super::notices::read_unlearn_spells(&mut r)?)
        }
        opcode::SMSG_CROSSED_INEBRIATION_THRESHOLD => {
            ServerPacket::InebriationThreshold(super::notices::read_inebriation_threshold(&mut r)?)
        }
        opcode::SMSG_LEARNED_DANCE_MOVES => {
            ServerPacket::LearnedDanceMoves(super::notices::read_learned_dance_moves(&mut r)?)
        }
        opcode::SMSG_DANCE_QUERY_RESPONSE => {
            let (id, record) = super::notices::read_dance_query_response(&mut r)?;
            ServerPacket::DanceQueryResponse { id, record }
        }
        opcode::SMSG_INVALIDATE_DANCE => ServerPacket::InvalidateDance {
            id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_RWHOIS => ServerPacket::RWhois(super::notices::read_rwhois(&mut r)?),
        opcode::SMSG_CHECK_FOR_BOTS => ServerPacket::CheckForBots {
            key: super::notices::read_check_for_bots(&mut r)?,
        },
        opcode::SMSG_CHAR_RENAME => {
            ServerPacket::CharRename(super::char_services::read_char_rename(&mut r)?)
        }
        opcode::SMSG_CHAR_CUSTOMIZE => {
            ServerPacket::CharCustomize(super::char_services::read_char_change(&mut r, false)?)
        }
        opcode::SMSG_CHAR_FACTION_CHANGE => {
            ServerPacket::CharFactionChange(super::char_services::read_char_change(&mut r, true)?)
        }
        opcode::SMSG_SET_PLAYER_DECLINED_NAMES_RESULT => ServerPacket::DeclinedNamesResult(
            super::char_services::read_declined_names_result(&mut r)?,
        ),
        opcode::SMSG_MOTD => ServerPacket::Motd(super::notices::read_motd(&mut r)?),
        opcode::SMSG_CHANNEL_MEMBER_COUNT => {
            let (channel, flags, count) = super::notices::read_channel_member_count(&mut r)?;
            ServerPacket::ChannelMemberCount {
                channel,
                flags,
                count,
            }
        }
        opcode::SMSG_WHOIS => ServerPacket::Whois(crate::wire::read_cstring(&mut r)?),
        opcode::SMSG_REALM_SPLIT => {
            ServerPacket::RealmSplit(super::notices::read_realm_split(&mut r)?)
        }
        opcode::SMSG_SERVER_FIRST_ACHIEVEMENT => ServerPacket::ServerFirstAchievement(
            super::notices::read_server_first_achievement(&mut r)?,
        ),
        opcode::MSG_GUILD_EVENT_LOG_QUERY => {
            ServerPacket::GuildEventLog(guild::read_guild_event_log(&mut r)?)
        }
        opcode::SMSG_LOOT_SLOT_CHANGED => {
            ServerPacket::LootSlotChanged(loot::read_loot_slot_changed(&mut r)?)
        }
        opcode::SMSG_LOOT_ROLL_WON => ServerPacket::LootRollWon(loot::read_loot_roll_won(&mut r)?),
        opcode::SMSG_LOOT_ALL_PASSED => {
            ServerPacket::LootAllPassed(loot::read_loot_all_passed(&mut r)?)
        }
        opcode::SMSG_LOOT_MASTER_LIST => ServerPacket::LootMasterList {
            candidates: loot::read_loot_master_list(&mut r)?,
        },
        opcode::SMSG_ITEM_PUSH_RESULT => {
            ServerPacket::ItemPushResult(loot::read_item_push_result(&mut r)?)
        }
        opcode::MSG_CORPSE_QUERY => {
            ServerPacket::CorpseQuery(death::read_corpse_query_response(&mut r)?)
        }
        opcode::SMSG_DURABILITY_DAMAGE_DEATH => ServerPacket::DurabilityDamageDeath,
        opcode::SMSG_DEATH_RELEASE_LOC => {
            let (map, position) = death::read_death_release_loc(&mut r)?;
            ServerPacket::DeathReleaseLoc { map, position }
        }
        opcode::SMSG_PRE_RESURRECT => ServerPacket::PreResurrect {
            guid: read_packed_guid(&mut r)?,
        },
        opcode::SMSG_CORPSE_MAP_POSITION_QUERY_RESPONSE => {
            let (position, facing) = death::read_corpse_map_position(&mut r)?;
            ServerPacket::CorpseMapPosition { position, facing }
        }
        opcode::SMSG_CORPSE_NOT_IN_INSTANCE => ServerPacket::CorpseNotInInstance,
        opcode::SMSG_PLAYER_SKINNED => ServerPacket::PlayerSkinned {
            flag: read_u8(&mut r)? != 0,
        },
        opcode::SMSG_RESURRECT_FAILED => ServerPacket::ResurrectFailed,
        opcode::SMSG_FORCED_DEATH_UPDATE => ServerPacket::ForcedDeathUpdate,
        opcode::SMSG_CLEAR_FAR_SIGHT_IMMEDIATE => ServerPacket::ClearFarSightImmediate,
        opcode::SMSG_CORPSE_RECLAIM_DELAY => ServerPacket::CorpseReclaimDelay {
            delay_ms: death::read_corpse_reclaim_delay(&mut r)?,
        },
        opcode::SMSG_RESURRECT_REQUEST => {
            ServerPacket::ResurrectRequest(death::read_resurrect_request(&mut r)?)
        }
        opcode::SMSG_SPIRIT_HEALER_CONFIRM => ServerPacket::SpiritHealerConfirm {
            npc: death::read_spirit_healer_confirm(&mut r)?,
        },
        // The acked mode family, all fourteen `packed guid, u32 counter` (`0x732450`, then
        // `0x7307a0` reads the counter); unacked, the server never applies the change.
        opcode::SMSG_FORCE_MOVE_ROOT
        | opcode::SMSG_FORCE_MOVE_UNROOT
        | opcode::SMSG_MOVE_WATER_WALK
        | opcode::SMSG_MOVE_LAND_WALK
        | opcode::SMSG_MOVE_FEATHER_FALL
        | opcode::SMSG_MOVE_NORMAL_FALL
        | opcode::SMSG_MOVE_SET_HOVER
        | opcode::SMSG_MOVE_UNSET_HOVER
        | opcode::SMSG_MOVE_SET_CAN_FLY
        | opcode::SMSG_MOVE_UNSET_CAN_FLY
        | opcode::SMSG_MOVE_GRAVITY_DISABLE
        | opcode::SMSG_MOVE_GRAVITY_ENABLE
        | opcode::SMSG_MOVE_SET_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY
        | opcode::SMSG_MOVE_UNSET_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY => {
            let (mode, apply) = match opcode {
                opcode::SMSG_FORCE_MOVE_ROOT => (MoveMode::Root, true),
                opcode::SMSG_FORCE_MOVE_UNROOT => (MoveMode::Root, false),
                opcode::SMSG_MOVE_WATER_WALK => (MoveMode::WaterWalk, true),
                opcode::SMSG_MOVE_LAND_WALK => (MoveMode::WaterWalk, false),
                opcode::SMSG_MOVE_FEATHER_FALL => (MoveMode::FeatherFall, true),
                opcode::SMSG_MOVE_NORMAL_FALL => (MoveMode::FeatherFall, false),
                opcode::SMSG_MOVE_SET_HOVER => (MoveMode::Hover, true),
                opcode::SMSG_MOVE_UNSET_HOVER => (MoveMode::Hover, false),
                opcode::SMSG_MOVE_SET_CAN_FLY => (MoveMode::CanFly, true),
                opcode::SMSG_MOVE_UNSET_CAN_FLY => (MoveMode::CanFly, false),
                opcode::SMSG_MOVE_GRAVITY_DISABLE => (MoveMode::DisableGravity, true),
                opcode::SMSG_MOVE_GRAVITY_ENABLE => (MoveMode::DisableGravity, false),
                opcode::SMSG_MOVE_SET_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY => {
                    (MoveMode::SwimFlyTransition, true)
                }
                _ => (MoveMode::SwimFlyTransition, false),
            };
            let guid = read_packed_guid(&mut r)?;
            let counter = read_u32_le(&mut r)?;
            ServerPacket::MoveMode {
                guid,
                counter,
                mode,
                apply,
            }
        }
        // The collision-height grant: the acked family's head, then the height (`0x7307a0`).
        opcode::SMSG_MOVE_SET_COLLISION_HGT => {
            let guid = read_packed_guid(&mut r)?;
            let counter = read_u32_le(&mut r)?;
            ServerPacket::MoveSetCollisionHeight {
                guid,
                counter,
                height: read_f32_le(&mut r)?,
            }
        }
        // The observer mode family: sixteen bare packed guids for any unit, nothing to ack
        // (vmangos `SendMovementFlagChangeToAll`; 12340's one handler `0x741c30`).
        opcode::SMSG_SPLINE_MOVE_ROOT
        | opcode::SMSG_SPLINE_MOVE_UNROOT
        | opcode::SMSG_SPLINE_MOVE_WATER_WALK
        | opcode::SMSG_SPLINE_MOVE_LAND_WALK
        | opcode::SMSG_SPLINE_MOVE_FEATHER_FALL
        | opcode::SMSG_SPLINE_MOVE_NORMAL_FALL
        | opcode::SMSG_SPLINE_MOVE_SET_HOVER
        | opcode::SMSG_SPLINE_MOVE_UNSET_HOVER
        | opcode::SMSG_SPLINE_MOVE_START_SWIM
        | opcode::SMSG_SPLINE_MOVE_STOP_SWIM
        | opcode::SMSG_SPLINE_MOVE_SET_RUN_MODE
        | opcode::SMSG_SPLINE_MOVE_SET_WALK_MODE
        | opcode::SMSG_SPLINE_MOVE_SET_FLYING
        | opcode::SMSG_SPLINE_MOVE_UNSET_FLYING
        | opcode::SMSG_SPLINE_MOVE_GRAVITY_DISABLE
        | opcode::SMSG_SPLINE_MOVE_GRAVITY_ENABLE => {
            let (mode, apply) = match opcode {
                opcode::SMSG_SPLINE_MOVE_ROOT => (SplineMode::Root, true),
                opcode::SMSG_SPLINE_MOVE_UNROOT => (SplineMode::Root, false),
                opcode::SMSG_SPLINE_MOVE_WATER_WALK => (SplineMode::WaterWalk, true),
                opcode::SMSG_SPLINE_MOVE_LAND_WALK => (SplineMode::WaterWalk, false),
                opcode::SMSG_SPLINE_MOVE_FEATHER_FALL => (SplineMode::FeatherFall, true),
                opcode::SMSG_SPLINE_MOVE_NORMAL_FALL => (SplineMode::FeatherFall, false),
                opcode::SMSG_SPLINE_MOVE_SET_HOVER => (SplineMode::Hover, true),
                opcode::SMSG_SPLINE_MOVE_UNSET_HOVER => (SplineMode::Hover, false),
                opcode::SMSG_SPLINE_MOVE_START_SWIM => (SplineMode::Swimming, true),
                opcode::SMSG_SPLINE_MOVE_STOP_SWIM => (SplineMode::Swimming, false),
                // The one inverted pair: RUN_MODE clears `MOVEFLAG_WALK_MODE`, because the
                // reference's handler feeds the opcode's bool to its run-mode set.
                opcode::SMSG_SPLINE_MOVE_SET_WALK_MODE => (SplineMode::WalkMode, true),
                opcode::SMSG_SPLINE_MOVE_SET_RUN_MODE => (SplineMode::WalkMode, false),
                opcode::SMSG_SPLINE_MOVE_SET_FLYING => (SplineMode::Flying, true),
                opcode::SMSG_SPLINE_MOVE_UNSET_FLYING => (SplineMode::Flying, false),
                opcode::SMSG_SPLINE_MOVE_GRAVITY_DISABLE => (SplineMode::DisableGravity, true),
                _ => (SplineMode::DisableGravity, false),
            };
            ServerPacket::SplineMoveMode {
                guid: read_packed_guid(&mut r)?,
                mode,
                apply,
            }
        }
        // `packed guid, u32 counter`, then `vcos, vsin, speedXY, speedZ`
        // (`MovementPacketSender.cpp:261-277`): the jump tail the ack echoes, but direction-first
        // where `JumpInfo` serializes `zspeed` first, so the reads are spelled out.
        opcode::SMSG_MOVE_KNOCK_BACK => {
            let guid = read_packed_guid(&mut r)?;
            let counter = read_u32_le(&mut r)?;
            let cos_angle = read_f32_le(&mut r)?;
            let sin_angle = read_f32_le(&mut r)?;
            let xy_speed = read_f32_le(&mut r)?;
            let zspeed = read_f32_le(&mut r)?;
            ServerPacket::KnockBack {
                guid,
                counter,
                launch: JumpInfo {
                    zspeed,
                    cos_angle,
                    sin_angle,
                    xy_speed,
                },
            }
        }
        opcode::SMSG_INITIALIZE_FACTIONS => {
            let count = read_u32_le(&mut r)?;
            // The array is at most `FACTION_LIST_LEN` entries long.
            let mut standings =
                Vec::with_capacity(capacity_hint(count, super::reputation::FACTION_LIST_LEN));
            for _ in 0..count {
                let flags = read_u8(&mut r)?;
                let standing = read_u32_le(&mut r)? as i32;
                standings.push((flags, standing));
            }
            ServerPacket::InitializeFactions { standings }
        }
        opcode::SMSG_SET_FACTION_STANDING => {
            // The Refer-A-Friend bonus and the rank-up effect byte precede the rows (`0x5d20c5`,
            // `0x5d20d0`).
            let bonus = read_f32_le(&mut r)?;
            let show_effect = read_u8(&mut r)? != 0;
            let count = read_u32_le(&mut r)?;
            // At most one row per reputation-list slot (`FACTION_LIST_LEN`).
            let mut standings =
                Vec::with_capacity(capacity_hint(count, super::reputation::FACTION_LIST_LEN));
            for _ in 0..count {
                let list_id = read_u32_le(&mut r)?;
                let standing = read_u32_le(&mut r)? as i32;
                standings.push((list_id, standing));
            }
            ServerPacket::SetFactionStanding {
                bonus,
                show_effect,
                standings,
            }
        }
        // `u32` list index (`0x5d0860`), then flags whose `0x2` is the at-war bit (`0x5d086b`).
        opcode::SMSG_SET_FACTION_ATWAR => ServerPacket::SetFactionAtWar {
            list_id: read_u32_le(&mut r)?,
            at_war: read_u8(&mut r)? & 0x2 != 0,
        },
        opcode::SMSG_EXPECTED_SPAM_RECORDS => {
            ServerPacket::ExpectedSpamRecords(super::chat::read_expected_spam_records(&mut r)?)
        }
        opcode::SMSG_SET_FACTION_VISIBLE => ServerPacket::SetFactionVisible {
            list_id: read_u32_le(&mut r)?,
        },
        opcode::SMSG_NAME_QUERY_RESPONSE => read_name_query_response_wotlk(&mut r)?,
        opcode::SMSG_CREATURE_QUERY_RESPONSE => {
            let entry = read_u32_le(&mut r)?;
            // A miss is the lone entry echoed with its top bit set; nothing follows.
            if entry & 0x8000_0000 != 0 {
                ServerPacket::CreatureQueryResponse {
                    entry: entry & 0x7FFF_FFFF,
                    info: None,
                }
            } else {
                // The creature record unpack (`0x98d4c0`): four names, the subname, the cursor
                // name, ten `u32`s, two `f32`s, the leader byte, six quest items and the movement
                // id.
                let name = read_cstring(&mut r)?;
                for _ in 0..3 {
                    let _ = read_cstring(&mut r)?;
                }
                let subname = read_cstring(&mut r)?;
                let cursor_name = read_cstring(&mut r)?;
                let type_flags = read_u32_le(&mut r)?;
                let creature_type = read_u32_le(&mut r)?;
                let pet_family = read_u32_le(&mut r)?;
                let rank = read_u32_le(&mut r)?;
                let kill_credits = [read_u32_le(&mut r)?, read_u32_le(&mut r)?];
                let display_id = read_u32_le(&mut r)?;
                let other_display_ids = [
                    read_u32_le(&mut r)?,
                    read_u32_le(&mut r)?,
                    read_u32_le(&mut r)?,
                ];
                let health_modifier = read_f32_le(&mut r)?;
                let power_modifier = read_f32_le(&mut r)?;
                let racial_leader = read_u8(&mut r)? != 0;
                let mut quest_items = [0u32; 6];
                for item in &mut quest_items {
                    *item = read_u32_le(&mut r)?;
                }
                let movement_id = read_u32_le(&mut r)?;
                ServerPacket::CreatureQueryResponse {
                    entry,
                    info: Some(CreatureQueryInfo {
                        name,
                        subname,
                        cursor_name,
                        creature_type,
                        pet_family,
                        rank,
                        type_flags,
                        display_id,
                        other_display_ids,
                        health_modifier,
                        power_modifier,
                        // The 3.3.5a record has no civilian byte.
                        civilian: false,
                        racial_leader,
                        kill_credits,
                        quest_items,
                        movement_id,
                    }),
                }
            }
        }
        opcode::SMSG_PET_NAME_QUERY_RESPONSE => {
            let (pet_number, name, name_timestamp, declensions) =
                pet::read_pet_name_query_response(&mut r)?;
            ServerPacket::PetNameQueryResponse {
                pet_number,
                name,
                name_timestamp,
                declensions,
            }
        }
        opcode::SMSG_GAMEOBJECT_QUERY_RESPONSE => {
            let (entry, info) = gameobject::read_gameobject_query_response(&mut r)?;
            ServerPacket::GameObjectQueryResponse { entry, info }
        }
        opcode::SMSG_PAGE_TEXT_QUERY_RESPONSE => {
            match page_text::read_page_text_query_response(&mut r)? {
                (page_id, Some((text, next_page_id))) => ServerPacket::PageTextQueryResponse {
                    page_id,
                    text,
                    next_page_id,
                },
                (page_id, None) => ServerPacket::PageTextMiss { page_id },
            }
        }
        opcode::SMSG_GAMEOBJECT_CUSTOM_ANIM => {
            let (guid, anim_id) = gameobject::read_gameobject_custom_anim(&mut r)?;
            ServerPacket::GameObjectCustomAnim { guid, anim_id }
        }
        opcode::SMSG_GAMEOBJECT_DESPAWN_ANIM => {
            let guid = gameobject::read_gameobject_despawn_anim(&mut r)?;
            ServerPacket::GameObjectDespawnAnim { guid }
        }
        opcode::SMSG_GAMEOBJECT_RESET_STATE => ServerPacket::GameObjectResetState {
            guid: gameobject::read_gameobject_reset_state(&mut r)?,
        },
        opcode::SMSG_OPEN_CONTAINER => ServerPacket::OpenContainer {
            item: items::read_open_container(&mut r)?,
        },
        opcode::SMSG_INSPECT_RESULTS_UPDATE => {
            let (guid, items) = item_ops::read_inspect_results_update(&mut r)?;
            ServerPacket::InspectResultsUpdate { guid, items }
        }
        opcode::SMSG_TIME_SYNC_REQ => ServerPacket::TimeSyncReq {
            counter: read_u32_le(&mut r)?,
        },
        opcode::SMSG_STANDSTATE_UPDATE => ServerPacket::StandStateUpdate {
            state: pose::read_stand_state_update(&mut r)?,
        },
        opcode::SMSG_FISH_NOT_HOOKED => ServerPacket::FishNotHooked,
        opcode::SMSG_FISH_ESCAPED => ServerPacket::FishEscaped,
        opcode::SMSG_LOGOUT_COMPLETE => ServerPacket::LogoutComplete,
        opcode::SMSG_LOGOUT_RESPONSE => ServerPacket::LogoutResponse {
            reason: read_u32_le(&mut r)?,
            instant: read_u8(&mut r)? != 0,
        },
        opcode::SMSG_LOGOUT_CANCEL_ACK => ServerPacket::LogoutCancelAck,
        opcode::SMSG_PONG => ServerPacket::Pong {
            sequence: read_u32_le(&mut r)?,
        },
        opcode::SMSG_FORCE_WALK_SPEED_CHANGE => read_force_speed(SpeedKind::Walk, &mut r)?,
        opcode::SMSG_FORCE_RUN_SPEED_CHANGE => read_force_speed(SpeedKind::Run, &mut r)?,
        opcode::SMSG_FORCE_RUN_BACK_SPEED_CHANGE => read_force_speed(SpeedKind::RunBack, &mut r)?,
        opcode::SMSG_FORCE_SWIM_SPEED_CHANGE => read_force_speed(SpeedKind::Swim, &mut r)?,
        opcode::SMSG_FORCE_SWIM_BACK_SPEED_CHANGE => read_force_speed(SpeedKind::SwimBack, &mut r)?,
        opcode::SMSG_FORCE_TURN_RATE_CHANGE => read_force_speed(SpeedKind::TurnRate, &mut r)?,
        opcode::SMSG_FORCE_FLIGHT_SPEED_CHANGE => read_force_speed(SpeedKind::Flight, &mut r)?,
        opcode::SMSG_FORCE_FLIGHT_BACK_SPEED_CHANGE => {
            read_force_speed(SpeedKind::FlightBack, &mut r)?
        }
        opcode::SMSG_FORCE_PITCH_RATE_CHANGE => read_force_speed(SpeedKind::PitchRate, &mut r)?,
        opcode::SMSG_GROUP_INVITE => {
            let (can_accept, inviter) = group::read_group_invite(&mut r)?;
            ServerPacket::GroupInvite {
                can_accept,
                inviter,
            }
        }
        opcode::SMSG_GROUP_DECLINE => ServerPacket::GroupDecline {
            name: group::read_group_decline(&mut r)?,
        },
        // The inviter's name, which the handler reads and drops (`0x6cbd1f`).
        opcode::SMSG_GROUP_CANCEL => ServerPacket::GroupCancel {
            inviter: read_cstring(&mut r)?,
        },
        opcode::SMSG_GROUPACTION_THROTTLED => ServerPacket::GroupActionThrottled,
        opcode::SMSG_SUMMON_CANCEL => ServerPacket::SummonCancel,
        opcode::SMSG_GROUP_UNINVITE => ServerPacket::GroupUninvited,
        opcode::SMSG_GROUP_SET_LEADER => ServerPacket::GroupLeaderChanged {
            name: group::read_group_set_leader(&mut r)?,
        },
        opcode::SMSG_GROUP_DESTROYED => ServerPacket::GroupDestroyed,
        opcode::SMSG_GROUP_LIST => {
            let list = group::read_group_list(&mut r)?;
            ServerPacket::GroupList {
                group_type: list.group_type,
                own_flags: list.own_flags,
                own_assignments: list.own_assignments,
                own_roles: list.own_roles,
                members: list.members,
                leader: list.leader,
                loot: list.loot,
                difficulties: list.difficulties,
                lfg_restricted: list.lfg_restricted,
                lfg_status: list.lfg_status,
                lfg_slot: list.lfg_slot,
                battleground: list.battleground,
                group_guid: list.group_guid,
                counter: list.counter,
            }
        }
        // `u8` flags (`0x2` a raid), `u32` count, `u64` leader (`0x6cc300`).
        opcode::SMSG_REAL_GROUP_UPDATE => ServerPacket::RealGroupUpdate {
            flags: read_u8(&mut r)?,
            count: read_u32_le(&mut r)?,
            leader: read_u64_le(&mut r)?,
        },
        opcode::SMSG_PARTY_COMMAND_RESULT => {
            let (operation, member, result, value) = group::read_party_command_result(&mut r)?;
            ServerPacket::PartyCommandResult {
                operation,
                member,
                result,
                value,
            }
        }
        opcode::SMSG_PARTY_MEMBER_STATS | opcode::SMSG_PARTY_MEMBER_STATS_FULL => {
            let full = opcode == opcode::SMSG_PARTY_MEMBER_STATS_FULL;
            let (guid, info) = group::read_party_member_stats(&mut r, full)?;
            ServerPacket::PartyMemberStats {
                guid,
                full,
                info: Box::new(info),
            }
        }
        opcode::MSG_MINIMAP_PING => {
            let (guid, x, y) = group::read_minimap_ping(&mut r)?;
            ServerPacket::MinimapPing { guid, x, y }
        }
        opcode::MSG_RAID_TARGET_UPDATE => match group::read_raid_target_update(&mut r)? {
            group::RaidTargetUpdate::Delta { setter, marks } => {
                ServerPacket::RaidTargetSet { setter, marks }
            }
            group::RaidTargetUpdate::List(entries) => ServerPacket::RaidTargetList { entries },
        },
        opcode::SMSG_RAID_INSTANCE_INFO => ServerPacket::RaidInstanceInfo {
            entries: group::read_raid_instance_info(&mut r)?,
        },
        // The initiator's guid (`0x574d50`).
        opcode::MSG_RAID_READY_CHECK => ServerPacket::ReadyCheckStarted {
            initiator: read_u64_le(&mut r)?,
        },
        opcode::MSG_RAID_READY_CHECK_CONFIRM => {
            let (guid, ready) = group::read_ready_check_confirm(&mut r)?;
            ServerPacket::ReadyCheckConfirm { guid, ready }
        }
        opcode::MSG_RAID_READY_CHECK_FINISHED => ServerPacket::ReadyCheckFinished,
        opcode::SMSG_RAID_READY_CHECK_ERROR => ServerPacket::ReadyCheckError,
        // `u32` silenced, any nonzero value (`0x5725cb`).
        opcode::MSG_NOTIFY_PARTY_SQUELCH => ServerPacket::PartySquelch {
            silenced: read_u32_le(&mut r)? != 0,
        },
        // `u64` member, `u32` silenced (`0x572620`, `0x57262b`).
        opcode::SMSG_ECHO_PARTY_SQUELCH => ServerPacket::EchoPartySquelch {
            guid: read_u64_le(&mut r)?,
            silenced: read_u32_le(&mut r)? != 0,
        },
        // The lockout family, read in the client's own field order.
        opcode::SMSG_RAID_INSTANCE_MESSAGE => ServerPacket::RaidInstanceMessage {
            message: instance::read_raid_instance_message(&mut r)?,
        },
        opcode::SMSG_UPDATE_INSTANCE_ENCOUNTER_UNIT => ServerPacket::EncounterUnit {
            update: instance::read_encounter_unit(&mut r)?,
        },
        opcode::SMSG_INSTANCE_LOCK_WARNING_QUERY => ServerPacket::InstanceLockWarning {
            warning: instance::read_instance_lock_warning(&mut r)?,
        },
        opcode::SMSG_RESET_FAILED_NOTIFY => ServerPacket::ResetFailedNotify,
        opcode::SMSG_INSTANCE_SAVE_CREATED => ServerPacket::InstanceSaveCreated {
            flag: instance::read_u32_body(&mut r)?,
        },
        opcode::SMSG_INSTANCE_RESET => ServerPacket::InstanceReset {
            map: instance::read_u32_body(&mut r)?,
        },
        opcode::SMSG_INSTANCE_RESET_FAILED => ServerPacket::InstanceResetFailed {
            failure: instance::read_instance_reset_failed(&mut r)?,
        },
        opcode::SMSG_UPDATE_LAST_INSTANCE => ServerPacket::UpdateLastInstance {
            map: instance::read_u32_body(&mut r)?,
        },
        opcode::SMSG_UPDATE_INSTANCE_OWNERSHIP => ServerPacket::UpdateInstanceOwnership {
            owns: instance::read_u32_body(&mut r)?,
        },
        opcode::SMSG_DUEL_REQUESTED => {
            let req = duel::read_duel_requested(&mut r)?;
            ServerPacket::DuelRequested {
                arbiter: req.arbiter,
                challenger: req.challenger,
            }
        }
        opcode::SMSG_DUEL_OUTOFBOUNDS => ServerPacket::DuelOutOfBounds,
        opcode::SMSG_DUEL_INBOUNDS => ServerPacket::DuelInBounds,
        opcode::SMSG_DUEL_COMPLETE => ServerPacket::DuelComplete {
            started: duel::read_duel_complete(&mut r)?,
        },
        opcode::SMSG_DUEL_WINNER => {
            let w = duel::read_duel_winner(&mut r)?;
            ServerPacket::DuelWinner {
                fled: w.fled,
                winner: w.winner,
                loser: w.loser,
            }
        }
        opcode::SMSG_DUEL_COUNTDOWN => ServerPacket::DuelCountdown {
            seconds: duel::read_duel_countdown(&mut r)?,
        },
        opcode::MSG_SET_DUNGEON_DIFFICULTY | opcode::MSG_SET_RAID_DIFFICULTY => {
            let set = DifficultySet {
                difficulty: read_u32_le(&mut r)?,
                set_player: read_u32_le(&mut r)? != 0,
                set_group: read_u32_le(&mut r)? != 0,
            };
            if opcode == opcode::MSG_SET_DUNGEON_DIFFICULTY {
                ServerPacket::DungeonDifficulty(set)
            } else {
                ServerPacket::RaidDifficulty(set)
            }
        }
        opcode::SMSG_BREAK_TARGET => ServerPacket::BreakTarget {
            guid: read_packed_guid(&mut r)?,
        },
        // `0x2D6` carries our 8-byte request and the 50-byte reply; only the reply reaches here.
        opcode::MSG_INSPECT_HONOR_STATS => {
            ServerPacket::InspectHonorStats(pvp::read_inspect_honor_stats(&mut r)?)
        }
        opcode::MSG_INSPECT_ARENA_TEAMS => {
            ServerPacket::InspectArenaTeam(pvp::read_inspect_arena_team(&mut r)?)
        }
        opcode::SMSG_PVP_CREDIT => ServerPacket::PvpCredit(pvp::read_pvp_credit(&mut r)?),
        opcode::SMSG_START_MIRROR_TIMER => {
            ServerPacket::MirrorTimerStart(mirror_timer::read_start_mirror_timer(&mut r)?)
        }
        opcode::SMSG_PAUSE_MIRROR_TIMER => {
            let (kind, paused) = mirror_timer::read_pause_mirror_timer(&mut r)?;
            ServerPacket::MirrorTimerPause { kind, paused }
        }
        opcode::SMSG_STOP_MIRROR_TIMER => ServerPacket::MirrorTimerStop {
            kind: mirror_timer::read_stop_mirror_timer(&mut r)?,
        },
        opcode::SMSG_CONTACT_LIST => ServerPacket::ContactList(social::read_contact_list(&mut r)?),
        opcode::SMSG_FRIEND_STATUS => {
            ServerPacket::FriendStatus(social::read_friend_status(&mut r)?)
        }
        opcode::SMSG_COMPLAIN_RESULT => {
            ServerPacket::ComplaintResult(social::read_complaint_result(&mut r)?)
        }
        opcode::SMSG_FEATURE_SYSTEM_STATUS => {
            let complaints = read_u8(&mut r)?;
            let _voice = read_u8(&mut r)?;
            ServerPacket::FeatureSystemStatus { complaints }
        }
        opcode::SMSG_WHO => ServerPacket::WhoResults(social::read_who(&mut r)?),
        opcode::SMSG_GUILD_QUERY_RESPONSE => {
            ServerPacket::GuildQueryResponse(guild::read_guild_query_response(&mut r)?)
        }
        opcode::SMSG_GUILD_ROSTER => ServerPacket::GuildRoster(guild::read_guild_roster(&mut r)?),
        opcode::MSG_GUILD_PERMISSIONS => {
            ServerPacket::GuildPermissions(guild::read_guild_permissions(&mut r)?)
        }
        opcode::SMSG_GUILD_EVENT => ServerPacket::GuildEvent(guild::read_guild_event(&mut r)?),
        opcode::SMSG_GUILD_COMMAND_RESULT => {
            ServerPacket::GuildCommandResult(guild::read_guild_command_result(&mut r)?)
        }
        opcode::SMSG_GUILD_INVITE => {
            let (inviter, guild) = guild::read_guild_invite(&mut r)?;
            ServerPacket::GuildInvite { inviter, guild }
        }
        opcode::SMSG_GUILD_DECLINE => ServerPacket::GuildDecline {
            name: guild::read_guild_decline(&mut r)?,
        },
        opcode::SMSG_GUILD_INFO => ServerPacket::GuildInfo(guild::read_guild_info(&mut r)?),
        opcode::MSG_GUILD_BANK_MONEY_WITHDRAWN => ServerPacket::GuildBankWithdrawMoney {
            remaining: read_u32_le(&mut r)? as i32,
        },
        opcode::SMSG_GUILD_BANK_LIST => {
            ServerPacket::GuildBankList(guild_bank::read_guild_bank_list(&mut r)?)
        }
        opcode::MSG_GUILD_BANK_LOG_QUERY => {
            ServerPacket::GuildBankLog(guild_bank::read_guild_bank_log(&mut r)?)
        }
        opcode::MSG_QUERY_GUILD_BANK_TEXT => {
            let (tab, text) = guild_bank::read_guild_bank_text(&mut r)?;
            ServerPacket::GuildBankText { tab, text }
        }
        // Guild founding; the two `MSG_` opcodes read a different body from the one they write.
        opcode::SMSG_PETITION_SHOWLIST => {
            ServerPacket::PetitionShowList(petition::read_petition_show_list(&mut r)?)
        }
        opcode::SMSG_PETITION_SHOW_SIGNATURES => {
            ServerPacket::PetitionShowSignatures(petition::read_petition_show_signatures(&mut r)?)
        }
        opcode::SMSG_PETITION_SIGN_RESULTS => {
            ServerPacket::PetitionSignResults(petition::read_petition_sign_results(&mut r)?)
        }
        opcode::SMSG_PETITION_QUERY_RESPONSE => {
            ServerPacket::PetitionQueryResponse(petition::read_petition_query_response(&mut r)?)
        }
        opcode::SMSG_TURN_IN_PETITION_RESULTS => ServerPacket::TurnInPetitionResults {
            result: petition::read_turn_in_petition_results(&mut r)?,
        },
        opcode::MSG_PETITION_DECLINE => ServerPacket::PetitionDeclined {
            player: petition::read_petition_decline(&mut r)?,
        },
        opcode::MSG_PETITION_RENAME => {
            ServerPacket::PetitionRenamed(petition::read_petition_rename(&mut r)?)
        }
        opcode::SMSG_SPLINE_SET_WALK_SPEED => read_spline_speed(SpeedKind::Walk, &mut r)?,
        opcode::SMSG_SPLINE_SET_RUN_SPEED => read_spline_speed(SpeedKind::Run, &mut r)?,
        opcode::SMSG_SPLINE_SET_RUN_BACK_SPEED => read_spline_speed(SpeedKind::RunBack, &mut r)?,
        opcode::SMSG_SPLINE_SET_SWIM_SPEED => read_spline_speed(SpeedKind::Swim, &mut r)?,
        opcode::SMSG_SPLINE_SET_SWIM_BACK_SPEED => read_spline_speed(SpeedKind::SwimBack, &mut r)?,
        opcode::SMSG_SPLINE_SET_TURN_RATE => read_spline_speed(SpeedKind::TurnRate, &mut r)?,
        opcode::SMSG_SPLINE_SET_FLIGHT_SPEED => read_spline_speed(SpeedKind::Flight, &mut r)?,
        opcode::SMSG_SPLINE_SET_FLIGHT_BACK_SPEED => {
            read_spline_speed(SpeedKind::FlightBack, &mut r)?
        }
        opcode::SMSG_SPLINE_SET_PITCH_RATE => read_spline_speed(SpeedKind::PitchRate, &mut r)?,
        opcode::MSG_MOVE_SET_WALK_SPEED => read_move_set_speed(SpeedKind::Walk, &mut r)?,
        opcode::MSG_MOVE_SET_RUN_SPEED => read_move_set_speed(SpeedKind::Run, &mut r)?,
        opcode::MSG_MOVE_SET_RUN_BACK_SPEED => read_move_set_speed(SpeedKind::RunBack, &mut r)?,
        opcode::MSG_MOVE_SET_SWIM_SPEED => read_move_set_speed(SpeedKind::Swim, &mut r)?,
        opcode::MSG_MOVE_SET_SWIM_BACK_SPEED => read_move_set_speed(SpeedKind::SwimBack, &mut r)?,
        opcode::MSG_MOVE_SET_TURN_RATE => read_move_set_speed(SpeedKind::TurnRate, &mut r)?,
        opcode::MSG_MOVE_SET_FLIGHT_SPEED => read_move_set_speed(SpeedKind::Flight, &mut r)?,
        opcode::MSG_MOVE_SET_FLIGHT_BACK_SPEED => {
            read_move_set_speed(SpeedKind::FlightBack, &mut r)?
        }
        opcode::MSG_MOVE_SET_PITCH_RATE => read_move_set_speed(SpeedKind::PitchRate, &mut r)?,
        opcode::MSG_MOVE_SET_COLLISION_HGT => read_move_set_collision_height(&mut r)?,
        opcode::MSG_MOVE_KNOCK_BACK => read_move_knock_back(&mut r)?,
        opcode::SMSG_MOUNTRESULT => ServerPacket::MountResult {
            mount: true,
            code: read_u32_le(&mut r)?,
        },
        opcode::SMSG_DISMOUNTRESULT => ServerPacket::MountResult {
            mount: false,
            code: read_u32_le(&mut r)?,
        },
        // A full 8-byte guid, not packed (vmangos `HandleMountSpecialAnimOpcode`).
        opcode::SMSG_MOUNTSPECIAL_ANIM => ServerPacket::MountSpecialAnim {
            guid: read_u64_le(&mut r)?,
        },
        // A packed guid, unlike the flourish, then `u8 allowMove` (`Misc.cpp:677-682`).
        opcode::SMSG_CLIENT_CONTROL_UPDATE => ServerPacket::ClientControlUpdate {
            mover: read_packed_guid(&mut r)?,
            allow_move: read_u8(&mut r)? != 0,
        },
        opcode::SMSG_SHOWTAXINODES => {
            let (window, flightmaster, nearest_node, known) = taxi::read_show_taxi_nodes(&mut r)?;
            ServerPacket::ShowTaxiNodes {
                window,
                flightmaster,
                nearest_node,
                known,
            }
        }
        opcode::SMSG_TAXINODE_STATUS => {
            let (guid, known) = taxi::read_taxi_node_status(&mut r)?;
            ServerPacket::TaxiNodeStatus {
                guid,
                known: known != 0,
            }
        }
        opcode::SMSG_ACTIVATETAXIREPLY => ServerPacket::ActivateTaxiReply {
            code: taxi::read_activate_taxi_reply(&mut r)?,
        },
        opcode::SMSG_NEW_TAXI_PATH => ServerPacket::NewTaxiPath,
        opcode::SMSG_MAIL_LIST_RESULT => {
            ServerPacket::MailList(mail::read_mail_list_result(&mut r)?)
        }
        opcode::SMSG_SEND_MAIL_RESULT => {
            ServerPacket::SendMailResult(mail::read_send_mail_result(&mut r)?)
        }
        opcode::SMSG_ITEM_TEXT_QUERY_RESPONSE => ServerPacket::ItemTextQueryResponse {
            text: mail::read_item_text_query_response(&mut r)?,
        },
        opcode::SMSG_RECEIVED_MAIL => ServerPacket::ReceivedMail {
            seconds: mail::read_received_mail(&mut r)?,
        },
        opcode::MSG_QUERY_NEXT_MAIL_TIME => {
            let (seconds, senders) = mail::read_query_next_mail_time(&mut r)?;
            ServerPacket::NextMailTime { seconds, senders }
        }
        opcode::SMSG_SHOW_MAILBOX => ServerPacket::ShowMailbox {
            mailbox: mail::read_show_mailbox(&mut r)?,
        },
        opcode::MSG_AUCTION_HELLO => {
            let (auctioneer, house_id, enabled) = auction::read_auction_hello(&mut r)?;
            ServerPacket::AuctionHello {
                auctioneer,
                house_id,
                enabled,
            }
        }
        opcode::SMSG_AUCTION_COMMAND_RESULT => {
            let (auction_id, action, error, tail) = auction::read_auction_command_result(&mut r)?;
            ServerPacket::AuctionCommandResult {
                auction_id,
                action,
                error,
                tail,
            }
        }
        // The three list results share one body and the 148-byte record.
        opcode::SMSG_AUCTION_LIST_RESULT => {
            ServerPacket::AuctionListResult(auction::read_auction_list_result(&mut r)?)
        }
        opcode::SMSG_AUCTION_OWNER_LIST_RESULT => {
            ServerPacket::AuctionOwnerListResult(auction::read_auction_list_result(&mut r)?)
        }
        opcode::SMSG_AUCTION_BIDDER_LIST_RESULT => {
            ServerPacket::AuctionBidderListResult(auction::read_auction_list_result(&mut r)?)
        }
        opcode::SMSG_AUCTION_LIST_PENDING_SALES => ServerPacket::AuctionPendingSales {
            sales: auction::read_auction_pending_sales(&mut r)?,
        },
        // Different field orders, and no house id on the owner's: two readers, never one.
        opcode::SMSG_AUCTION_BIDDER_NOTIFICATION => ServerPacket::AuctionBidderNotification(
            auction::read_auction_bidder_notification(&mut r)?,
        ),
        opcode::SMSG_AUCTION_OWNER_NOTIFICATION => ServerPacket::AuctionOwnerNotification(
            auction::read_auction_owner_notification(&mut r)?,
        ),
        opcode::SMSG_AUCTION_REMOVED_NOTIFICATION => {
            let (auction_id, item_entry, random_property_id) =
                auction::read_auction_removed_notification(&mut r)?;
            ServerPacket::AuctionRemovedNotification {
                auction_id,
                item_entry,
                random_property_id,
            }
        }
        opcode::SMSG_TRADE_STATUS => ServerPacket::TradeStatus {
            status: trade::read_trade_status(&mut r)?,
        },
        opcode::SMSG_TRADE_STATUS_EXTENDED => ServerPacket::TradeStatusExtended {
            state: Box::new(trade::read_trade_status_extended(&mut r)?),
        },
        // The world-state table, source of the `$<n>w`/`$<n>e` NPC-text tokens.
        opcode::SMSG_INIT_WORLD_STATES => {
            ServerPacket::InitWorldStates(world_state::read_init_world_states(&mut r)?)
        }
        opcode::SMSG_UPDATE_WORLD_STATE => {
            let (id, value) = world_state::read_update_world_state(&mut r)?;
            ServerPacket::UpdateWorldState { id, value }
        }
        opcode::SMSG_SET_PHASE_SHIFT => ServerPacket::SetPhaseShift {
            mask: read_u32_le(&mut r)?,
        },
        // Deviation: 12340 writes these to its developer console, which benilla does not have;
        // each is read in full and dropped. Godmode, pet godmode and XP gain read a `u8` on/off
        // (`0x6e2ed0`, `0x6e2f00`, `0x6e40d6`); the server time a packed time and the last tick
        // (`0x7e2a63`, `0x7e2a6e`).
        opcode::SMSG_GODMODE | opcode::SMSG_PETGODMODE | opcode::SMSG_TOGGLE_XP_GAIN => {
            read_u8(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        opcode::SMSG_SERVERTIME => {
            read_u32_le(&mut r)?;
            read_u32_le(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        // A string for the console (`0x6d8521`).
        opcode::SMSG_TEST_DROP_RATE_RESULT => {
            read_cstring(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        // Deviation: the console's damage breakdown (`0x6d3f10`): attacker and target `u64`,
        // source type, spell, a row count, then per row a label, an index and two `f32`
        // (`0x6d4028`-`0x6d4049`).
        opcode::SMSG_DAMAGE_CALC_LOG => {
            read_u64_le(&mut r)?;
            read_u64_le(&mut r)?;
            read_u32_le(&mut r)?;
            read_u32_le(&mut r)?;
            let rows = read_u32_le(&mut r)? as i32;
            for _ in 0..rows.max(0) {
                read_cstring(&mut r)?;
                read_u32_le(&mut r)?;
                read_f32_le(&mut r)?;
                read_f32_le(&mut r)?;
            }
            ServerPacket::Ignored { opcode }
        }
        // Two `u32` the reference reads and drops (`0x6e2f1c`, `0x6e308c`).
        opcode::SMSG_FORCEACTIONSHOW | opcode::SMSG_BINDZONEREPLY => {
            read_u32_le(&mut r)?;
            read_u32_le(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        // Looter `u64`, slot, a byte, item id and name, read and dropped (`0x6ced80`).
        opcode::SMSG_LOOT_ITEM_NOTIFY => {
            read_u64_le(&mut r)?;
            read_u8(&mut r)?;
            read_u8(&mut r)?;
            read_u32_le(&mut r)?;
            read_cstring(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        // A unit `u64` and a string, read and dropped (`0x714b20`).
        opcode::SMSG_FORCE_ANIM => {
            read_u64_le(&mut r)?;
            read_cstring(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        // The relay's shape (`0x741b60`), which changes no movement state for this opcode.
        opcode::MSG_MOVE_TOGGLE_COLLISION_CHEAT => {
            read_packed_guid(&mut r)?;
            movement::read_movement_info_wotlk(&mut r)?;
            ServerPacket::Ignored { opcode }
        }
        // Nothing read: the GM player info pair returns (`0x52664a`), the two cheat toggles fall
        // to the handler's unhandled exit (`0x6e4186`), the server geometry returns (`0x8c8de0`).
        opcode::CMSG_GM_REQUEST_PLAYER_INFO
        | opcode::SMSG_GM_PLAYER_INFO
        | opcode::SMSG_IGNORE_REQUIREMENTS_CHEAT
        | opcode::SMSG_IGNORE_DIMINISHING_RETURNS_CHEAT
        | opcode::SMSG_DEBUG_SERVER_GEO => ServerPacket::Ignored { opcode },
        // Another player's move, relayed under the mover's opcode (creatures use monster moves).
        o if is_movement_relay(o) => {
            let guid = read_packed_guid(&mut r)?;
            let info = movement::read_movement_info_wotlk(&mut r)?;
            ServerPacket::PlayerMove {
                guid,
                opcode: o,
                flags: info.flags,
                flags2: info.flags2,
                position: info.position,
                orientation: info.orientation,
                pitch: info.pitch,
                time: info.timestamp,
                fall_time: info.fall_time,
                jump: info.jump,
                transport: info.transport,
                spline_elevation: info.spline_elevation,
            }
        }
        opcode::SMSG_ADDON_INFO => {
            let (statuses, records, banned) =
                read_addon_info(&mut r, super::STOCK_SECURE_ADDONS_WOTLK.len());
            ServerPacket::AddonInfo {
                statuses,
                records,
                banned,
            }
        }
        other => ServerPacket::Other { opcode: other },
    };
    *cursor = r;
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trailing_byte_is_reported_as_tail_one_and_never_as_a_failure() {
        // `SMSG_SET_FACTION_VISIBLE`: exactly one `u32 repListId`.
        let body = 21u32.to_le_bytes().to_vec();
        let (packet, tail) = parse_server_with_tail(opcode::SMSG_SET_FACTION_VISIBLE, &body)
            .expect("a well-formed body decodes");
        assert!(matches!(
            packet,
            ServerPacket::SetFactionVisible { list_id: 21 }
        ));
        assert_eq!(tail, 0);

        let mut longer = body.clone();
        longer.push(0xEE);
        let (packet, tail) = parse_server_with_tail(opcode::SMSG_SET_FACTION_VISIBLE, &longer)
            .expect("a trailing byte is not a parse failure");
        assert!(matches!(
            packet,
            ServerPacket::SetFactionVisible { list_id: 21 }
        ));
        assert_eq!(tail, 1);
        assert!(parse_server(opcode::SMSG_SET_FACTION_VISIBLE, &longer).is_ok());
    }

    #[test]
    fn the_compressed_update_object_reports_the_inflated_streams_tail_not_its_zlib_bytes() {
        use std::io::Write;
        fn body(inflated: &[u8]) -> Vec<u8> {
            let mut out = (inflated.len() as u32).to_le_bytes().to_vec();
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(inflated).unwrap();
            out.extend(z.finish().unwrap());
            out
        }
        // `u32 count = 0`: a well-formed, empty object list.
        let empty = [0u8, 0, 0, 0];
        let (packet, tail) =
            parse_server_with_tail(opcode::SMSG_COMPRESSED_UPDATE_OBJECT, &body(&empty))
                .expect("an empty update object decodes");
        assert!(matches!(packet, ServerPacket::UpdateObject { ref objects } if objects.is_empty()));
        assert_eq!(tail, 0, "the zlib bytes are consumed, not reported");
        // Every update closes with its end, where its revived objects re-enable (`0x4d7202`).
        assert!(matches!(
            crate::events::decode(packet).as_slice(),
            [crate::SessionEvent::ObjectUpdateEnd]
        ));

        let mut longer = empty.to_vec();
        longer.push(0xEE);
        let (_, tail) =
            parse_server_with_tail(opcode::SMSG_COMPRESSED_UPDATE_OBJECT, &body(&longer))
                .expect("a trailing inflated byte is not a failure");
        assert_eq!(tail, 1, "the inflated stream's leftover is the tail");

        // Bytes after the zlib stream, still in the packet body, are the outer tail.
        let mut outer = body(&empty);
        outer.extend([0xAB, 0xCD]);
        let (_, tail) = parse_server_with_tail(opcode::SMSG_COMPRESSED_UPDATE_OBJECT, &outer)
            .expect("bytes after the stream are not a failure");
        assert_eq!(
            tail, 2,
            "the body's bytes after the zlib stream are the tail"
        );
    }

    #[test]
    fn an_unknown_opcode_reports_no_tail() {
        let (packet, tail) =
            parse_server_with_tail(0xFFFF, &[1, 2, 3]).expect("unknown opcodes never fail");
        assert!(matches!(packet, ServerPacket::Other { opcode: 0xFFFF }));
        assert_eq!(tail, 0);
    }

    /// A count past the body ends in `UnexpectedEof` at the first missing row, in both opcodes.
    #[test]
    fn a_lying_faction_count_is_a_short_read() {
        let mut body = 0xFFFF_FFFFu32.to_le_bytes().to_vec();
        body.push(0x01); // flags
        body.extend_from_slice(&3000i32.to_le_bytes()); // standing
        let err = parse_server(opcode::SMSG_INITIALIZE_FACTIONS, &body)
            .err()
            .expect("the second row is missing, so the read is short");
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);

        let mut body = 0f32.to_le_bytes().to_vec();
        body.push(0); // show effect
        body.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        body.extend_from_slice(&5u32.to_le_bytes());
        body.extend_from_slice(&(-100i32).to_le_bytes());
        let err = parse_server(opcode::SMSG_SET_FACTION_STANDING, &body)
            .err()
            .expect("the second row is missing, so the read is short");
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// `0x756aed`: `SMSG_COMBAT_EVENT_FAILED` takes `SMSG_ATTACKSTOP`'s arm, and both keep the
    /// trailing `u32` as the facing hold.
    #[test]
    fn combat_event_failed_reads_as_an_attack_stop_with_its_flag() {
        let body = [0x01, 0x11, 0x01, 0x22, 1, 0, 0, 0];
        for op in [opcode::SMSG_ATTACKSTOP, opcode::SMSG_COMBAT_EVENT_FAILED] {
            assert!(matches!(
                parse_server_with_tail(op, &body).unwrap(),
                (
                    ServerPacket::AttackStop {
                        attacker: 0x11,
                        victim: 0x22,
                        face_victim: true,
                    },
                    0
                )
            ));
        }
    }

    /// `0x8020c0` and `0x8071c0`: the resumed cast's five fields, and the ranged reset's one
    /// `u32`.
    #[test]
    fn the_resume_and_ranged_reset_bodies_read_whole() {
        let mut body = vec![0x01, 0x11, 0x01, 0x22];
        for v in [133u32, 1_000, 3_500] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        let (packet, tail) = parse_server_with_tail(opcode::SMSG_RESUME_CAST_BAR, &body).unwrap();
        assert_eq!(tail, 0);
        let ServerPacket::ResumeCastBar(r) = packet else {
            panic!("not a resume");
        };
        assert_eq!(
            r,
            crate::messages::ResumeCastBar {
                caster: 0x11,
                target: 0x22,
                spell_id: 133,
                remaining_ms: 1_000,
                total_ms: 3_500,
            }
        );
        assert!(matches!(
            parse_server_with_tail(
                opcode::SMSG_RESET_RANGED_COMBAT_TIMER,
                &500u32.to_le_bytes()
            )
            .unwrap(),
            (ServerPacket::ResetRangedCombatTimer { time_ms: 500 }, 0)
        ));
    }

    /// The GM and debug packets 12340 takes to no game effect read their whole body and are not
    /// tallied as dropped.
    #[test]
    fn the_gm_and_debug_packets_read_whole_and_are_ignored() {
        fn cstr(s: &str) -> Vec<u8> {
            let mut v = s.as_bytes().to_vec();
            v.push(0);
            v
        }
        let two_u32 = [7u32.to_le_bytes(), 9u32.to_le_bytes()].concat();
        let mut loot = 0x0400_0000_0000_0042u64.to_le_bytes().to_vec();
        loot.extend([3, 0]);
        loot.extend(2589u32.to_le_bytes());
        loot.extend(cstr("Linen Cloth"));
        let mut anim = 0xF130_0000_0000_0007u64.to_le_bytes().to_vec();
        anim.extend(cstr("Attack1H"));
        let mut damage = [1u64.to_le_bytes(), 2u64.to_le_bytes()].concat();
        damage.extend([0u32, 133, 2].iter().flat_map(|v| v.to_le_bytes()));
        for (label, index) in [("base", 3u32), ("val", 0)] {
            damage.extend(cstr(label));
            damage.extend(index.to_le_bytes());
            damage.extend(10f32.to_le_bytes());
            damage.extend(12.5f32.to_le_bytes());
        }
        // Packed guid with no bytes set, then a still movement block with no optional parts.
        let mut collision = vec![0u8];
        collision.extend([0u8; 30]);
        let bodies: [(u16, Vec<u8>); 16] = [
            (opcode::SMSG_FORCEACTIONSHOW, two_u32.clone()),
            (opcode::SMSG_PETGODMODE, vec![1]),
            (opcode::SMSG_GODMODE, vec![0]),
            (opcode::SMSG_SERVERTIME, two_u32.clone()),
            (opcode::MSG_MOVE_TOGGLE_COLLISION_CHEAT, collision),
            (opcode::SMSG_BINDZONEREPLY, two_u32),
            (opcode::SMSG_LOOT_ITEM_NOTIFY, loot),
            (opcode::CMSG_GM_REQUEST_PLAYER_INFO, Vec::new()),
            (opcode::SMSG_GM_PLAYER_INFO, Vec::new()),
            (opcode::SMSG_DAMAGE_CALC_LOG, damage),
            (opcode::SMSG_IGNORE_REQUIREMENTS_CHEAT, Vec::new()),
            (opcode::SMSG_IGNORE_DIMINISHING_RETURNS_CHEAT, Vec::new()),
            (opcode::SMSG_FORCE_ANIM, anim),
            (opcode::SMSG_TOGGLE_XP_GAIN, vec![1]),
            (opcode::SMSG_DEBUG_SERVER_GEO, Vec::new()),
            (opcode::SMSG_TEST_DROP_RATE_RESULT, b"drop rate\0".to_vec()),
        ];
        for (op, body) in bodies {
            let name = super::super::opcode_name(op).unwrap_or("?");
            let (packet, tail) = parse_server_with_tail(op, &body).expect(name);
            assert!(
                matches!(packet, ServerPacket::Ignored { opcode } if opcode == op),
                "{name}"
            );
            assert_eq!(tail, 0, "{name} leaves no byte unread");
            assert!(
                crate::events::decode(packet).is_empty(),
                "{name} is no dropped packet"
            );
        }
        // A row counted but not sent is a short read.
        let mut short = vec![0u8; 24];
        short.extend(1u32.to_le_bytes());
        let err = parse_server(opcode::SMSG_DAMAGE_CALC_LOG, &short).err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::UnexpectedEof));
    }
}
