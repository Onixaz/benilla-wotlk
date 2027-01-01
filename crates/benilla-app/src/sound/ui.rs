//! UI sounds: the app side of the Lua `PlaySound` seam, and the per-item gesture sounds. All play
//! 2D on SFX.
//!
//! - [`play_request`] plays a [`SoundRequest`] inside the script call that made it, as the
//!   client's by-id, by-name and by-file plays do before they return.
//! - The cursor's setters and clear play their gesture kits inside the call (`0x520770`,
//!   `0x519280`): an item resolves `ItemGroupSounds[ItemDisplayInfo[displayId].group_sounds]
//!   .kit[gesture]`, the other payloads the generic grab and drop or the coin.
//! - Taking a loot row plays that item's pickup kit at the click, before the send.

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;

use benilla_formats::{ItemGesture, ItemGroupSoundsCatalog};
use benilla_ui::script::SoundRequest;

use crate::items::Items;
use crate::units::entities::ItemDisplays;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_session::net::NetCommands;

use super::kit::{self, KitRef, SoundKits};
use super::{SoundConfig, SoundOutput};

/// Play one UI sound inside the call that made it (`0x9858da`, `0x98591b`, `0x9859ef`, the cursor's
/// `0x520861`, `0x5192f9`): 2D, on the SFX slider (the client's SoundVolume bucket). With no kit
/// catalog it is dropped.
pub(crate) fn play_request(world: &mut World, req: SoundRequest) {
    // A displayed line's row: its speech or its kit (`0x52172d`, `0x521765`).
    if let SoundRequest::Message(key) = req {
        return super::message::play_line(world, key);
    }
    #[cfg(test)]
    played::note(format!("{req:?}"));
    let _ = world.run_system_once_with(play_now, req);
}

/// [`play_request`]'s body over the engine's state.
#[allow(clippy::too_many_arguments)] // the kit player's state and the item lookups
fn play_now(
    In(req): In<SoundRequest>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    out: Option<NonSendMut<SoundOutput>>,
    config: Option<Res<SoundConfig>>,
    items: Option<Res<Items>>,
    displays: Option<Res<ItemDisplays>>,
    sounds: Option<Res<ItemSounds>>,
    net: Option<Res<NetCommands>>,
) {
    let (Some(mut kits), Some(assets), Some(mut out), Some(config)) = (kits, assets, out, config)
    else {
        debug!("sound(ui): {req:?} dropped — no kit catalog");
        return;
    };
    let kit_ref = match &req {
        SoundRequest::KitName(name) => KitRef::Name(name),
        // A negative id names no kit: silent, as the reference's id lookup misses.
        SoundRequest::KitId(id) => match u32::try_from(*id) {
            Ok(id) => KitRef::Id(id),
            Err(_) => return,
        },
        // [`play_request`] took it.
        SoundRequest::Message(_) => return,
        // The item's own pickup or put-down kit (`0x4d0090`, `0x4d0020`); a template still in
        // flight or a missing link is silent, like the client's null-record return.
        SoundRequest::ItemPickup(item_id) | SoundRequest::ItemPutDown(item_id) => {
            let gesture = if matches!(req, SoundRequest::ItemPickup(_)) {
                ItemGesture::Pickup
            } else {
                ItemGesture::PutDown
            };
            let display = match (items.as_deref(), net.as_deref()) {
                (Some(items), Some(net)) => items.template(*item_id, 0, net),
                (Some(items), None) => items.template_cached(*item_id),
                _ => None,
            }
            .map(|t| t.display_info_id);
            if let (Some(display_id), Some(displays), Some(sounds)) =
                (display, displays.as_deref(), sounds.as_deref())
            {
                play_item_gesture(
                    display_id, gesture, displays, sounds, &mut kits, &assets, &mut out, &config,
                );
            }
            return;
        }
        SoundRequest::File(path) => {
            // `PlaySoundFile`: by path, with no kit gates or variation.
            if let Err(e) = kit::play_file(
                &mut kits,
                &assets,
                &mut out,
                &config,
                path,
                kit::SoundCategory::Sfx,
            ) {
                debug!("sound(ui): {req:?} — {e:#}");
            }
            return;
        }
    };
    let extras = kit::PlayExtras {
        bus: ui_bus(kits.catalog(), &kit_ref),
        ..default()
    };
    if let Err(e) = kit::play_kit_ext(
        &mut kits,
        &assets,
        &mut out,
        &config,
        Vec3::ZERO,
        kit_ref,
        None,
        kit::SoundCategory::Sfx,
        extras,
    ) {
        debug!("sound(ui): {req:?} — {e:#}");
    }
}

/// The bus of a UI sound: the voice chat chimes' own (`0x4c901b`, `0x4c9023`), else the effects'.
fn ui_bus(kits: &benilla_formats::SoundKitCatalog, kit: &KitRef) -> kit::Bus {
    let id = match *kit {
        KitRef::Id(id) => Some(id),
        KitRef::Name(name) => kits.by_name(name).map(|k| k.id),
    };
    let chime = |name| kits.by_name(name).is_some_and(|k| Some(k.id) == id);
    if ["VoiceChatOn", "VoiceChatOff"].into_iter().any(chime) {
        kit::Bus::CINEMATIC
    } else {
        kit::Bus::DEFAULT
    }
}

/// The `ItemGroupSounds.dbc` catalog: the pickup, put-down and use kits per item sound group.
#[derive(Resource)]
pub(crate) struct ItemSounds(ItemGroupSoundsCatalog);

#[cfg(test)]
impl ItemSounds {
    pub(crate) fn for_tests(catalog: ItemGroupSoundsCatalog) -> Self {
        Self(catalog)
    }
}

fn load_item_sounds(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_item_group_sounds(&mut chain)
    };
    match loaded {
        Ok(catalog) => {
            info!("sound: {} item sound groups", catalog.len());
            commands.insert_resource(ItemSounds(catalog));
        }
        Err(e) => warn!("sound: ItemGroupSounds failed to load — item drags silent: {e:#}"),
    }
}

/// The kit of a display's sound group for `gesture`, none for a missing link.
fn item_gesture_kit(
    display_id: u32,
    gesture: ItemGesture,
    displays: &ItemDisplays,
    sounds: &ItemSounds,
) -> Option<u32> {
    let group = displays
        .catalog
        .get(display_id)
        .map_or(0, |d| d.group_sounds);
    sounds.0.kit(group, gesture)
}

/// Resolve an item's gesture kit through `ItemDisplayInfo` and `ItemGroupSounds` and play it 2D;
/// a missing link is silent, as in the client.
fn play_item_gesture(
    display_id: u32,
    gesture: ItemGesture,
    displays: &ItemDisplays,
    sounds: &ItemSounds,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
) {
    let Some(kit) = item_gesture_kit(display_id, gesture, displays, sounds) else {
        return;
    };
    if let Err(e) = kit::play_kit(
        kits,
        assets,
        out,
        config,
        Vec3::ZERO,
        KitRef::Id(kit),
        None,
        kit::SoundCategory::Sfx,
    ) {
        debug!("sound(ui): item {gesture:?} kit {kit} — {e:#}");
    }
}

/// The item sound play at its caller's step (`0x4d0090`, `0x4d0020`): `gesture`'s kit of the display's sound
/// group, 2D on SFX; a missing link is silent.
pub(crate) fn play_item_sound(world: &mut World, display_id: u32, gesture: ItemGesture) {
    debug!("sound(ui): item {gesture:?} sound for display {display_id}");
    let _ = world.run_system_once_with(
        |In((display_id, gesture)): In<(u32, ItemGesture)>,
         displays: Option<Res<ItemDisplays>>,
         sounds: Option<Res<ItemSounds>>,
         kits: Option<ResMut<SoundKits>>,
         assets: Option<Res<WorldAssets>>,
         out: Option<NonSendMut<SoundOutput>>,
         config: Option<Res<SoundConfig>>| {
            let (Some(displays), Some(sounds)) = (displays, sounds) else {
                return;
            };
            #[cfg(test)]
            if let Some(kit) = item_gesture_kit(display_id, gesture, &displays, &sounds) {
                played::note(format!("item {gesture:?} kit {kit}"));
            }
            let (Some(mut kits), Some(assets), Some(mut out), Some(config)) =
                (kits, assets, out, config)
            else {
                return;
            };
            play_item_gesture(
                display_id, gesture, &displays, &sounds, &mut kits, &assets, &mut out, &config,
            );
        },
        (display_id, gesture),
    );
}

/// A looted row's pickup sound, written by [`crate::windows::loot::drain_loot`]: the client plays
/// it at the loot-slot click.
#[derive(Message, Clone, Copy)]
pub(crate) struct LootPickupSound {
    pub(crate) display_id: u32,
}

/// Play the per-item pickup kit for each looted row; with a catalog missing the queue is dropped.
fn play_loot_pickup_sounds(
    mut reqs: MessageReader<LootPickupSound>,
    displays: Option<Res<ItemDisplays>>,
    sounds: Option<Res<ItemSounds>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
) {
    if reqs.is_empty() {
        return;
    }
    let (Some(displays), Some(sounds), Some(mut kits), Some(assets)) =
        (displays, sounds, kits, assets)
    else {
        reqs.clear();
        return;
    };
    for req in reqs.read() {
        play_item_gesture(
            req.display_id,
            ItemGesture::Pickup,
            &displays,
            &sounds,
            &mut kits,
            &assets,
            &mut out,
            &config,
        );
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_message::<LootPickupSound>()
        .add_systems(Startup, load_item_sounds.after(AssetSet::Open))
        .add_systems(
            Update,
            // After the drain that writes them, the takes' sounds the same frame (`0x58907f`).
            play_loot_pickup_sounds
                .in_set(crate::game_loop::LayerDrain::Idle)
                .after(crate::windows::loot::drain_loot),
        );
}

/// The UI sounds, music verbs and restarts in the order the engine took them, for the tests; per
/// thread, as each test runs its app on its own.
#[cfg(test)]
pub(crate) mod played {
    thread_local! {
        static LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
        static WIRE: std::cell::RefCell<Option<Wire>> = const { std::cell::RefCell::new(None) };
    }

    type Wire = crossbeam_channel::Receiver<benilla_session::net::ClientCommand>;

    /// From now on each take also notes how many packets wait on `wire`.
    pub(crate) fn watch(wire: &Wire) {
        WIRE.with(|w| *w.borrow_mut() = Some(wire.clone()));
    }

    /// Note one take.
    pub(crate) fn note(what: String) {
        let what = WIRE.with(|w| match w.borrow().as_ref() {
            Some(wire) => format!("{what} after {}", wire.len()),
            None => what,
        });
        LOG.with(|l| l.borrow_mut().push(what));
    }

    /// Everything noted since the last take.
    pub(crate) fn take() -> Vec<String> {
        LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The voice chat chimes play on the cinematics' bus, by name or id, and no other sound does.
    #[test]
    fn the_voice_chat_chimes_have_their_own_bus() {
        let kit = |id, name: &str| benilla_formats::SoundKit {
            name: name.into(),
            ..super::super::test_rig::kit(id, 0.0)
        };
        let kits = benilla_formats::SoundKitCatalog::from_rows([
            kit(1, "VoiceChatOn"),
            kit(2, "VoiceChatOff"),
            kit(3, "igMainMenuOpen"),
        ]);
        let bus = |kit| ui_bus(&kits, &kit).0;
        assert_eq!([1, 2, 3, 4].map(|id| bus(KitRef::Id(id))), [3, 3, 0, 0]);
        assert_eq!(bus(KitRef::Name("VoiceChatOff")), 3);
        assert_eq!(bus(KitRef::Name("missing")), 0);
    }
}
