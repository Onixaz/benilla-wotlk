//! The client's `MOVEMENTFLAGS` bits (the block's word at `unit+0x7cc`), tested as the binary
//! tests them.

pub use benilla_protocol::messages::move_flags::*;

/// The bits a server-authored move packet owns, the reference's merge mask. [`ON_TRANSPORT`] is
/// outside it: a server pose relocates a rider but never boards or deboards them. 3.3.5a's
/// masks (`0x6eb730`: `0x77fffdff`, our own `0x77e00dff`) differ in the pending bits and in
/// [`FALLING`] and [`FALLING_FAR`].
pub const SERVER_AUTHORED: MoveFlags = MoveFlags::from_bits(0x77e0_3dff);

/// Merge a server-authored packet's flags under [`SERVER_AUTHORED`], for our mover and every
/// watched one: all thirty relay opcodes take this mask.
pub const fn merge_server_authored(local: MoveFlags, wire: MoveFlags) -> MoveFlags {
    local
        .difference(SERVER_AUTHORED)
        .union(MoveFlags::from_bits(wire.bits() & SERVER_AUTHORED.bits()))
}

/// Any horizontal direction bit: the client's `[unit+0x7cc] & 0xf` gate (`0x73d36d`).
pub const ANY_MOVE: MoveFlags = DIRECTIONS;

/// The low byte: forward, back, strafe, turn and pitch, the loot response's test.
pub const STEERING: MoveFlags = MoveFlags::from_bits(0xff);

/// The bits that get a mover integrated at all, 3.3.5a's `0xc010ff` (`0x6eb730`, and the
/// kernel's moving set `0x987b50`): without one a mover keeps its last packet's pose. Swim,
/// flight and the mode bits are not among them.
pub const INTEGRATED: MoveFlags = STEERING.union(FALLING).union(ASCENDING).union(DESCENDING);

/// The split test's move word for an upper-set id, `0x2e000ff` (`0x723f44`).
pub const SPLIT_MOVE: MoveFlags = STEERING
    .union(SWIMMING)
    .union(ASCENDING)
    .union(DESCENDING)
    .union(FLYING);

/// The split test's move word for a held cast, `0x2e0000f` (`0x723fe0`).
pub const SPLIT_CAST_MOVE: MoveFlags = ANY_MOVE
    .union(SWIMMING)
    .union(ASCENDING)
    .union(DESCENDING)
    .union(FLYING);

/// The bits that keep the turn latch off, `0x2e0100f`.
pub const TURN_LATCH_VOID: MoveFlags = SPLIT_CAST_MOVE.union(FALLING);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_masks_are_the_references_words() {
        assert_eq!(INTEGRATED.bits(), 0xc0_10ff);
        assert_eq!(SPLIT_MOVE.bits(), 0x2e0_00ff);
        assert_eq!(SPLIT_CAST_MOVE.bits(), 0x2e0_000f);
        assert_eq!(TURN_LATCH_VOID.bits(), 0x2e0_100f);
        assert!(!SERVER_AUTHORED.intersects(ON_TRANSPORT));
    }
}
