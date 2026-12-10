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
use benilla_world::schedule::WorldStage;

use super::emitter_pool::AmbientEmitterPool;
use super::kit::{kit_looping, play_kit, KitRef, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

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

/// Play the display-slot kits a GameObject's animation events name, and drop its ambient loop when
/// the state machine dispatches.
///
/// Releases drain first so one always precedes the register it precedes in the reference: a
/// dispatch lands the frame a new clip is armed, and that clip's `$GOn` cannot fire before the
/// next frame (an arm frame fires nothing).
pub(super) fn go_display_sounds(
    mut dispatched: MessageReader<GoStateDispatch>,
    newly_hidden: Query<Entity, Added<benilla_world::world_unit::ObjectHidden>>,
    mut events: MessageReader<crate::creature_anim::AnimSoundEvent>,
    // The world pose: the event position is the model's placement in the reference.
    gos: Query<(
        &NetEntity,
        &GlobalTransform,
        Has<benilla_world::world_unit::ObjectHidden>,
    )>,
    go_sounds: Option<Res<GoSounds>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    mut pool: ResMut<AmbientEmitterPool>,
    // Kit ids already warned about: a `$GOn` on a looping rest clip re-fires every band pass
    // (0.334 s on the centaur teleporter), so an unresolvable id would warn several times a second.
    mut complained: Local<std::collections::HashSet<u32>>,
) {
    // A hidden difficulty object's sound stops at once (`0x710ba8`).
    for e in &newly_hidden {
        super::emitter_pool::release(&mut pool, e);
    }
    // The reference first releases the loop, before it picks the new substate's animation; drained
    // even when nothing else resolves.
    for d in dispatched.read() {
        super::emitter_pool::release(&mut pool, d.0);
    }
    if events.is_empty() {
        return;
    }
    let (Some(go_sounds), Some(mut kits), Some(assets)) = (go_sounds, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for ev in events.read() {
        let Some(slot) = go_event_slot(&ev.ident) else {
            continue;
        };
        // Only a GameObject has a display row in this table; a creature's `$GO*` tag is ignored.
        let Ok((net, transform, hidden)) = gos.get(ev.entity) else {
            continue;
        };
        // A hidden difficulty object is silent (`0x710ba8`).
        if net.kind != EntityKind::GameObject || hidden {
            continue;
        }
        let kit = net
            .display_id
            .and_then(|d| go_sounds.0.slots(d))
            .map(|s| s[slot])
            .unwrap_or(0);
        // An unfilled column is silence: the kit lookup fails a null id and the handler returns.
        if kit == 0 {
            continue;
        }
        // Where the key fired, not the object's origin: both lanes take the event's world position
        // (`[ebp+0x10]`) verbatim, the one-shot play as `(id, pos, -1, 1.0f)` and the emitter
        // registrar as `(id, pos, 0)`. Many shipped events sit off their origin, up to 63.4 yd.
        let pos = ev.pos.unwrap_or_else(|| transform.translation());
        // A looping kit registers in the shared emitter pool, not a channel of its own, so a row
        // of braziers is one hum and a re-fired marker is a no-op, not a restart.
        if kit_looping(&kits, kit) {
            super::emitter_pool::register(&mut pool, ev.entity, kit, pos, listener);
            continue;
        }
        if let Err(e) = play_kit(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(pos),
            SoundCategory::Sfx,
        ) {
            if complained.insert(kit) {
                warn!(
                    "GO display sound (slot {slot}, kit {kit}): {e:#} (further reports for this \
                     kit suppressed)"
                );
            }
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_go_sounds.after(AssetSet::Open))
        // In `Present`, with the GO scanner that feeds it and the state machine that dispatches.
        .add_systems(
            Update,
            go_display_sounds
                // Both register on the ambient emitter pool, the anim keys' registrar first.
                .after(super::anim_events::route_anim_events)
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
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
