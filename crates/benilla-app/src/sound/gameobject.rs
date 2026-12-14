//! GameObject display-slot sounds: the ten `GameObjectDisplayInfo.Sound[0..9]` kits a door,
//! chest or goober plays as its animation runs.
//!
//! The reference's only reader of the columns, is called only from the GameObject M2
//! animation-event dispatcher (registered at create, on the types [`crate::go_anim::GoAnim`]
//! animates). So a slot sounds only when the model authors the event keyframe and its clip plays;
//! there is no state-transition sound path.
//!
//! The kit's `SoundEntries` flag `0x200` picks the lane: clear is a positioned one-shot, set
//! registers into the 32-entry ambient emitter pool, one handle per object shared with its `$DSL`.
//! Only, from the state dispatch and teardown, drops that loop; this dispatcher has no `$DSE` arm.
//! Slot 5 (Opened) is empty in every 1.12.1 display row.

use bevy::prelude::*;

use benilla_formats::GameObjectSounds;
use benilla_protocol::EntityKind;

use crate::go_anim::GoStateDispatch;
use crate::net::NetEntity;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};

use super::emitter_pool::AmbientEmitterPool;
use super::kit::{kit_looping, play_kit, KitRef, SoundCategory, SoundKits};
use super::{SoundConfig, SoundOutput};

/// The display → sound-slots table, holding only displays with a non-zero slot.
#[derive(Resource)]
pub(super) struct GoSounds(GameObjectSounds);

fn load_go_sounds(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_gameobject_sounds(&mut chain)
    };
    match loaded {
        Ok(s) => {
            info!("sound: {} GameObject displays with sound slots", s.len());
            commands.insert_resource(GoSounds(s));
        }
        Err(e) => warn!("sound: GameObject sound slots failed to load: {e:#}"),
    }
}

/// The display slot an M2 event tag addresses: `$GO0..5` → `Sound[0..5]`, `$GC0..3` → the Custom
/// slots `Sound[6..9]`.
fn go_event_slot(ident: &[u8; 4]) -> Option<usize> {
    match ident {
        [b'$', b'G', b'O', d @ b'0'..=b'5'] => Some((d - b'0') as usize),
        [b'$', b'G', b'C', d @ b'0'..=b'3'] => Some(6 + (d - b'0') as usize),
        _ => None,
    }
}

/// The GameObject dispatcher's display-slot arm, which handles a key inside the same per-key
/// callback as its `$DS*`/`$SND` arms, so [`super::anim_events::route_anim_events`] runs it in the
/// key's place in the stream; and the state dispatch's release of the object's loop.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct GoDisplayLane<'w, 's> {
    dispatched: MessageReader<'w, 's, GoStateDispatch>,
    newly_hidden: Query<'w, 's, Entity, Added<benilla_world::world_unit::ObjectHidden>>,
    // The world pose: the event position is the model's placement in the reference.
    gos: Query<
        'w,
        's,
        (
            &'static NetEntity,
            &'static GlobalTransform,
            Has<benilla_world::world_unit::ObjectHidden>,
        ),
    >,
    animated: Query<'w, 's, (), With<crate::go_anim::GoAnim>>,
    go_sounds: Option<Res<'w, GoSounds>>,
    // Kit ids already warned about: a `$GOn` on a looping rest clip re-fires every band pass
    // (0.334 s on the centaur teleporter), so an unresolvable id would warn several times a second.
    complained: Local<'s, std::collections::HashSet<u32>>,
}

impl GoDisplayLane<'_, '_> {
    /// Whether the key's entity is a family-A GameObject, which takes the GameObject dispatcher.
    pub(super) fn animated(&self, entity: Entity) -> bool {
        self.animated.contains(entity)
    }

    /// Drop the loops the frame's dispatches and hides released. The reference releases the loop
    /// first in the dispatch, before it picks the new substate's animation, and a hidden difficulty
    /// object's sound stops at once (`0x710ba8`); an arm frame fires no key, so this always
    /// precedes the register it precedes in the reference.
    pub(super) fn release(&mut self, pool: &mut AmbientEmitterPool) {
        for e in &self.newly_hidden {
            super::emitter_pool::release(pool, e);
        }
        for d in self.dispatched.read() {
            super::emitter_pool::release(pool, d.0);
        }
    }

    /// Play the display-slot kit a `$GOn`/`$GCn` key names; `false` for any other tag.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn play(
        &mut self,
        ev: &crate::creature_anim::AnimSoundEvent,
        kits: &mut SoundKits,
        assets: &WorldAssets,
        out: &mut SoundOutput,
        config: &SoundConfig,
        listener: Vec3,
        pool: &mut AmbientEmitterPool,
    ) -> bool {
        let Some(slot) = go_event_slot(&ev.ident) else {
            return false;
        };
        let Some(go_sounds) = self.go_sounds.as_deref() else {
            return true;
        };
        // Only a GameObject has a display row in this table; a creature's `$GO*` tag is ignored.
        let Ok((net, transform, hidden)) = self.gos.get(ev.entity) else {
            return true;
        };
        // A hidden difficulty object is silent (`0x710ba8`).
        if net.kind != EntityKind::GameObject || hidden {
            return true;
        }
        let kit = net
            .display_id
            .and_then(|d| go_sounds.0.slots(d))
            .map(|s| s[slot])
            .unwrap_or(0);
        // An unfilled column is silence: the kit lookup fails a null id and the handler returns.
        if kit == 0 {
            return true;
        }
        // Where the key fired, not the object's origin: both lanes take the event's world position
        // (`[ebp+0x10]`) verbatim, the one-shot play as `(id, pos, -1, 1.0f)` and the emitter
        // registrar as `(id, pos, 0)`. Many shipped events sit off their origin, up to 63.4 yd.
        let pos = ev.pos.unwrap_or_else(|| transform.translation());
        // A looping kit registers in the shared emitter pool, not a channel of its own, so a row
        // of braziers is one hum and a re-fired marker is a no-op, not a restart.
        if kit_looping(kits, kit) {
            super::emitter_pool::register(pool, ev.entity, kit, pos, listener);
            return true;
        }
        if let Err(e) = play_kit(
            kits,
            assets,
            out,
            config,
            listener,
            KitRef::Id(kit),
            Some(pos),
            SoundCategory::Sfx,
        ) {
            if self.complained.insert(kit) {
                warn!(
                    "GO display sound (slot {slot}, kit {kit}): {e:#} (further reports for this \
                         kit suppressed)"
                );
            }
        }
        true
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_go_sounds.after(AssetSet::Open));
}

#[cfg(test)]
mod tests {
    use super::go_event_slot;

    /// The dispatcher's slot table.
    #[test]
    fn event_tags_map_to_display_slots() {
        assert_eq!(go_event_slot(b"$GO0"), Some(0));
        assert_eq!(go_event_slot(b"$GO5"), Some(5));
        assert_eq!(go_event_slot(b"$GC0"), Some(6)); // the bobber splash
        assert_eq!(go_event_slot(b"$GC3"), Some(9));
        assert_eq!(go_event_slot(b"$GO6"), None);
        assert_eq!(go_event_slot(b"$GC4"), None);
        assert_eq!(go_event_slot(b"$SND"), None);
        assert_eq!(go_event_slot(b"$FSD"), None);
    }
}
