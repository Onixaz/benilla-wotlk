//! The swim stamp a server-moved body carries.

use bevy::prelude::*;

/// The stamp [`mark_swimming_creatures`] leaves once a unit's room claim settles, which holds until
/// a liquid surface comes, goes or moves. A stamped unit re-enters the mark only when its
/// `Transform`, its room, its descriptors (a `UNIT_FIELD_FLAGS` delta must re-ask) or its granted
/// modes change; an unstamped one every frame. A unit aboard a transport stays
/// unstamped, so leaving the deck re-asks; it reads no liquid meanwhile.
///
/// A field every streamed entity carries ([`NetEntity`] requires it), not a marker: a marker set
/// and cleared as units move mints an archetype for each set of components it meets, none is ever
/// freed, and every unit query walks them all.
#[derive(Component, Default)]
pub struct SwimStamp(pub bool);
