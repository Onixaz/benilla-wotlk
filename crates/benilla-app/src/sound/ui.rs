//! UI sounds: the app side of the Lua `PlaySound` seam, and the per-item gesture sounds. All play
//! 2D on SFX after the UI input pass, so a click sounds the frame its handler acts.
//!
//! - [`drain_ui_sounds`] plays the [`SoundRequest`]s the script queues, as the client's by-id and
//!   by-name kit plays do.
//! - A cursor payload change is the pickup or put-down gesture, played engine-side by the reference
//!   from its cursor-item set and `ClearCursor`. An item resolves
//!   `ItemGroupSounds[ItemDisplayInfo[displayId].group_sounds].kit[gesture]`; other payloads play
//!   the generic grab/drop pair; never both. A bag swap plays one sound, the held item's put-down:
//!   the place branch never sets the cursor item.
//! - Taking a loot row plays that item's pickup kit at the click, before the send.
//! - The Sound panel's side of the engine ([`super::engine`]): the cached device list into the VM,
//!   and its restart out.

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;

use benilla_formats::{ItemGesture, ItemGroupSoundsCatalog};
use benilla_ui::script::{CursorPayload, SoundRequest};

use crate::entities::ItemDisplays;
use crate::items::Items;
use crate::net::NetCommands;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};

use super::engine::{DeviceChanged, OutputDrivers, SoundRestart};
use super::kit::{self, KitRef, SoundKits};
use super::{SoundConfig, SoundOutput};

/// Drain the VM's queued `PlaySound` intents into the kit player; drained even with no catalog,
/// so the queue cannot grow unbounded.
fn drain_ui_sounds(
    mut script: crate::ui_script::InTurn,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    items: Option<Res<Items>>,
    displays: Option<Res<ItemDisplays>>,
    sounds: Option<Res<ItemSounds>>,
) {
    let Some(mut script) = script.turn() else {
        return;
    };
    let requests = script.take_sounds();
    if requests.is_empty() {
        return;
    }
    #[cfg(test)]
    for req in &requests {
        played::note(format!("{req:?}"));
    }
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        debug!(
            "sound(ui): {} play(s) dropped — no kit catalog",
            requests.len()
        );
        return;
    };
    for req in requests {
        let kit_ref = match &req {
            SoundRequest::KitName(name) => KitRef::Name(name),
            // The item's own put-down kit (`0x4d0020`); a record not cached or a missing link is silent.
            SoundRequest::ItemPutDown(item_id) => {
                let display = items
                    .as_deref()
                    .and_then(|items| items.template_cached(*item_id))
                    .map(|t| t.display_info_id);
                if let (Some(display_id), Some(displays), Some(sounds)) =
                    (display, displays.as_deref(), sounds.as_deref())
                {
                    play_item_gesture(
                        display_id,
                        ItemGesture::PutDown,
                        displays,
                        sounds,
                        &mut kits,
                        &assets,
                        &mut out,
                        &config,
                    );
                }
                continue;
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
                continue;
            }
        };
        // 2D, on the SFX slider (the client's SoundVolume bucket).
        if let Err(e) = kit::play_kit(
            &mut kits,
            &assets,
            &mut out,
            &config,
            Vec3::ZERO,
            kit_ref,
            None,
            kit::SoundCategory::Sfx,
        ) {
            debug!("sound(ui): {req:?} — {e:#}");
        }
    }
}

/// The `ItemGroupSounds.dbc` catalog: the pickup, put-down and use kits per item sound group.
#[derive(Resource)]
struct ItemSounds(ItemGroupSoundsCatalog);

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

/// `INTERFACESOUND_CURSORGRABOBJECT`/`DROPOBJECT`: the generic cursor gesture pair for a non-item
/// payload, by kit id.
const INTERFACESOUND_CURSORGRABOBJECT: u32 = 902;
/// `LOOTWINDOWCOINSOUND`: kit 895, the coin a money pickup plays.
const LOOTWINDOWCOINSOUND: u32 = 895;
const INTERFACESOUND_CURSORDROPOBJECT: u32 = 903;

/// Which half of a gesture pair plays: `Gain` (the cursor-item set, kit index 0) or `Loss`
/// (`ClearCursor`, kit index 1).
#[derive(Clone, Copy)]
enum CursorGesture {
    Gain,
    Loss,
}

/// Play the cursor-payload gesture sound on every transition: an item lands through the cursor-item
/// set → the item-sound play with `ecx=0` and leaves through `ClearCursor` → the same with `ecx=1`.
/// Another Some → Some change plays the outgoing loss then the incoming gain, as a displaced action
/// lands on the cursor (`PlaceAction`); the same item is no change. A missing link (template,
/// display, group 0, kit 0) is silent, as in the client.
fn play_item_gesture_sounds(
    mut script: crate::ui_script::InTurn,
    mut prev: Local<crate::ui_script::VmMemo<Option<CursorPayload>>>,
    items: Res<Items>,
    displays: Option<Res<ItemDisplays>>,
    sounds: Option<Res<ItemSounds>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    net: Res<NetCommands>,
) {
    let Some(script) = script.turn() else { return };
    let prev = prev.get(&script);
    let now = script.cursor_payload();
    if *prev == now {
        return;
    }
    // Tracked even without catalogs, so a late-loading catalog never replays a stale gesture.
    let old = std::mem::replace(&mut *prev, now.clone());
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };

    let mut play = |payload: &CursorPayload, gesture: CursorGesture| match payload {
        // Mode 5 takes the item arm: the vendor grab is handed the row's `ItemDisplayInfo` id, so
        // it plays the item's own pickup and put-down. Mode 11 too: the virtual cursor-item set and
        // its clear play the item's sounds (`0x520d30`).
        CursorPayload::Item(_) | CursorPayload::Merchant(_) | CursorPayload::GuildBankItem(_) => {
            let item_id = match payload {
                CursorPayload::Item(i) => i.item_id,
                CursorPayload::Merchant(m) => m.item_id,
                CursorPayload::GuildBankItem(g) => g.item_id,
                _ => unreachable!("guarded by the arm's own pattern"),
            };
            let (Some(displays), Some(sounds)) = (&displays, &sounds) else {
                return;
            };
            // The template is cached by now (the bag drew the icon); one still in flight is
            // silent, like the client's null-record return.
            let Some(display_id) = items
                .template(item_id, 0, &net)
                .map(|t| t.display_info_id)
            else {
                return;
            };
            let item_gesture = match gesture {
                CursorGesture::Gain => ItemGesture::Pickup,
                CursorGesture::Loss => ItemGesture::PutDown,
            };
            play_item_gesture(
                display_id,
                item_gesture,
                displays,
                sounds,
                &mut kits,
                &assets,
                &mut out,
                &config,
            );
        }
        // The generic pair: the macro grab (mode 8) reaches the same pair as spells and actions,
        // and the pet-action builder names it outright.
        CursorPayload::Spell(_)
        | CursorPayload::Action(_)
        | CursorPayload::Macro(_)
        | CursorPayload::EquipmentSet(_)
        | CursorPayload::PetAction(_)
        // Mode 10: the stabled-pet grab calls the same generic path.
        | CursorPayload::StablePet(_)
        // Mode 2: money pickup and drop both play `LOOTWINDOWCOINSOUND`, never the generic drop
        // kit; mode 12, bank money, likewise (`0x5208f0`).
        | CursorPayload::Money(_)
        | CursorPayload::GuildBankMoney(_) => {
            let kit_id = match (&payload, gesture) {
                (CursorPayload::Money(_) | CursorPayload::GuildBankMoney(_), _) => {
                    LOOTWINDOWCOINSOUND
                }
                (_, CursorGesture::Gain) => INTERFACESOUND_CURSORGRABOBJECT,
                (_, CursorGesture::Loss) => INTERFACESOUND_CURSORDROPOBJECT,
            };
            if let Err(e) = kit::play_kit(
                &mut kits,
                &assets,
                &mut out,
                &config,
                Vec3::ZERO,
                KitRef::Id(kit_id),
                None,
                kit::SoundCategory::Sfx,
            ) {
                debug!("sound(ui): generic cursor kit {kit_id} — {e:#}");
            }
        }
    };

    #[cfg(test)]
    let mut play = |payload: &CursorPayload, gesture: CursorGesture| {
        played::note(gesture_note(payload, gesture));
        play(payload, gesture);
    };
    match (&old, &now) {
        (None, None) => {}
        (None, Some(n)) => play(n, CursorGesture::Gain),
        (Some(o), None) => play(o, CursorGesture::Loss),
        (Some(CursorPayload::Item(o)), Some(CursorPayload::Item(n))) if o.item_id == n.item_id => {}
        (Some(o), Some(n)) => {
            play(o, CursorGesture::Loss);
            play(n, CursorGesture::Gain);
        }
    }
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
    let group = displays
        .catalog
        .get(display_id)
        .map_or(0, |d| d.group_sounds);
    let Some(kit) = sounds.0.kit(group, gesture) else {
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

/// The item sound play at its caller's step (`0x4d0090`): `gesture`'s kit of the display's sound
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
            let (
                Some(displays),
                Some(sounds),
                Some(mut kits),
                Some(assets),
                Some(mut out),
                Some(config),
            ) = (displays, sounds, kits, assets, out, config)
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

/// A looted row's pickup sound, written by [`crate::ui_loot::drain_loot`]: the client plays it at
/// the loot-slot click.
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

/// The auto-equip gesture pair, written by [`crate::ui_items`] when a right-click auto-equips a bag
/// item. The client's `UseContainerItem` runs a synthetic cursor-item set then `ClearCursor`, so
/// pickup then put-down play; benilla's right-click never touches the cursor, so the pair is
/// emitted here.
#[derive(Message, Clone, Copy)]
pub(crate) struct AutoEquipSound {
    pub(crate) display_id: u32,
}

/// Play the pickup-then-place pair for each [`AutoEquipSound`]; with a catalog missing the queue
/// is dropped.
fn play_auto_equip_sounds(
    mut reqs: MessageReader<AutoEquipSound>,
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
        for gesture in [ItemGesture::Pickup, ItemGesture::PutDown] {
            play_item_gesture(
                req.display_id,
                gesture,
                &displays,
                &sounds,
                &mut kits,
                &assets,
                &mut out,
                &config,
            );
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_message::<LootPickupSound>()
        .add_message::<AutoEquipSound>()
        .add_systems(Startup, load_item_sounds.after(AssetSet::Open))
        .add_systems(
            Update,
            (
                crate::ui_script::raises::then_fire(drain_ui_sounds),
                crate::ui_script::raises::then_fire(play_item_gesture_sounds),
                play_loot_pickup_sounds,
                play_auto_equip_sounds,
            )
                .in_set(crate::ui_script::UiDrain),
        );
}

/// Hand each new VM the cached device list, and every VM a list that moved.
pub(super) fn feed_drivers(
    mut script: crate::ui_script::InTurn,
    drivers: Res<OutputDrivers>,
    out: NonSend<SoundOutput>,
    mut device_changed: ResMut<DeviceChanged>,
    mut seeded: Local<crate::ui_script::VmMemo<bool>>,
) {
    let Some(mut script) = script.turn() else {
        return;
    };
    let fresh = seeded.claim(&script);
    if fresh || drivers.is_changed() {
        // No engine at all (no device, `$WOW_NOSOUND`): the reference's count with no driver, 0.
        script.set_sound_output_drivers(out.mixer.as_ref().map(|_| drivers.0.clone()));
    }
    // `SOUND_DEVICE_UPDATE` (`0x4c66e3`) follows a device change, not a panel restart.
    if std::mem::take(&mut device_changed.0) {
        script.queue_event("SOUND_DEVICE_UPDATE", Vec::new());
    }
}

/// Drain the panel's `Sound_GameSystem_RestartSoundSystem` into a [`SoundRestart`].
pub(super) fn drain_restart_request(
    mut script: crate::ui_script::InTurn,
    mut restarts: MessageWriter<SoundRestart>,
) {
    if script.turn().is_some_and(|mut s| s.take_sound_restart()) {
        #[cfg(test)]
        played::note("Restart".to_string());
        restarts.write(SoundRestart);
    }
}

/// What a cursor gesture plays, as the record notes it.
#[cfg(test)]
fn gesture_note(payload: &CursorPayload, gesture: CursorGesture) -> String {
    let pickup = matches!(gesture, CursorGesture::Gain);
    match payload {
        CursorPayload::Item(i) => format!("Item({}, pickup {pickup})", i.item_id),
        CursorPayload::Merchant(m) => format!("Item({}, pickup {pickup})", m.item_id),
        CursorPayload::GuildBankItem(g) => format!("Item({}, pickup {pickup})", g.item_id),
        CursorPayload::Money(_) | CursorPayload::GuildBankMoney(_) => {
            format!("Kit({LOOTWINDOWCOINSOUND})")
        }
        _ if pickup => format!("Kit({INTERFACESOUND_CURSORGRABOBJECT})"),
        _ => format!("Kit({INTERFACESOUND_CURSORDROPOBJECT})"),
    }
}

/// The UI sounds, music verbs and restarts in the order the engine took them, for the tests.
#[cfg(test)]
pub(crate) mod played {
    static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// Note one take.
    pub(crate) fn note(what: String) {
        LOG.lock().unwrap_or_else(|e| e.into_inner()).push(what);
    }

    /// Everything noted since the last take.
    pub(crate) fn take() -> Vec<String> {
        std::mem::take(&mut *LOG.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
