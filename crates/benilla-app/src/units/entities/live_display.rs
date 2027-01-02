//! Live appearance changes: a values delta that moves `UNIT_FIELD_DISPLAYID` or
//! `GAMEOBJECT_DISPLAYID` swaps the entity's model in place, and one that moves
//! `OBJECT_FIELD_SCALE_X` or the unit's model scale eases its render scale.
//!
//! The reference's display handler rebuilds the model when the display record changed (against
//! `[unit+0xb34]`), re-resolving its model facts and the stand or ride animation: an instant swap,
//! a ghost's revive too. Its scale handler eases over 2 s with a cosine smoothstep. Here a swap
//! tears the visual down for `attach_entity_visuals` to rebuild without the spawn fade; the unit's
//! [`super::spell_fx::FxAttached`] list outlives it, as the reference's per-object `+0xa8` effect
//! list does, so persistent effects re-spawn on the new body.

use benilla_protocol::EntityKind;
use bevy::prelude::*;

use benilla_session::net::{Guid, NetEntity, ObjectStore};

use super::collision_height::{box_height, client_controlled, BoxInputs, CollisionHeight};
use super::{Creatures, VisualAttached};

/// The reference's scale-ease window: 2 s, cosine smoothstep.
const SCALE_EASE_SECS: f32 = 2.0;

/// The display id the visual was built with, cube included: [`refresh_live_display`]'s diff key.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(super) struct AppliedDisplay(pub(super) Option<u32>);

/// A live display swap tore this entity's visual down. The reference's rebuild ends by replaying
/// the pending morph's impact kit, which `crate::units::creature_anim`'s morph-latch watcher does
/// on this edge.
#[derive(Message, Clone, Copy)]
pub(crate) struct DisplaySwapped {
    pub(crate) entity: Entity,
}

/// A render-scale ease toward the true scale ([`super::model_scale::true_scale`]), written
/// absolutely each tick so a mid-ease rebuild's snap is overwritten.
#[derive(Component)]
pub(super) struct ScaleEase {
    from: f32,
    to: f32,
    elapsed: f32,
}

/// The live display id, read per kind as `benilla_protocol` reads it at create: `0` is absent, so
/// it never tears a visual down to a cube. A destructible building shows its damage state's model
/// in place of `GAMEOBJECT_DISPLAYID` (`0x70dfa0`).
fn live_display_id(
    kind: EntityKind,
    store: &ObjectStore,
    destructible: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    if kind == EntityKind::GameObject {
        if let Some(state) = destructible() {
            return Some(state);
        }
    }
    match kind {
        EntityKind::Unit | EntityKind::Player => store
            .0
            .unit_displayid()
            .filter(|&d| d > 0)
            .map(|d| d as u32),
        EntityKind::GameObject => store
            .0
            .gameobject_displayid()
            .filter(|&d| d > 0)
            .map(|d| d as u32),
        // A death-time snapshot. The in-place flesh-to-bones flip, which the reference's
        // `CORPSE_FIELD_FLAGS` handler reloads on, is not built: vmangos removes the corpse and
        // adds a separate bones object under the same guid (`Map.cpp:3608-3649`).
        EntityKind::Corpse => store.0.corpse_display_id(),
        _ => None,
    }
}

/// Diff each attached entity's live appearance against what its visual was built with: a display
/// move swaps the model, a `SCALE_X` or model-scale move arms the 2 s ease (a model-scale move
/// eases from the old true scale, `0x72cbea`), and a change of either restamps [`CollisionHeight`]. Mount children carry no [`ObjectStore`]: their display
/// is the host's field, diffed by `mount::reseat_mounts`.
#[allow(clippy::type_complexity)]
pub(super) fn refresh_live_display(
    mut commands: Commands,
    creatures: Option<Res<Creatures>>,
    buildings: BuildingInputs,
    mut entities: Query<
        (
            Entity,
            &Guid,
            &mut NetEntity,
            Ref<ObjectStore>,
            Ref<AppliedDisplay>,
            Option<Ref<CollisionHeight>>,
            Option<&BoxInputs>,
            &Transform,
            Option<Ref<super::model_scale::ModelScale>>,
            Has<super::destructible::DestructibleBuilding>,
            Option<&super::seen_as::SeenAsCreature>,
        ),
        // A torn-down unit is freed, not rebuilt.
        (
            With<VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
        ),
    >,
    mut swapped: MessageWriter<DisplaySwapped>,
    carry: crate::units::creature_anim::SwapCarry,
    (index, stores): (
        Option<Res<benilla_session::net::GuidIndex>>,
        Query<&ObjectStore>,
    ),
) {
    // The prism reads only the static catalog of `Creatures`, whose model cache changes often.
    let catalog_new = creatures.as_ref().is_some_and(|c| c.is_added());
    // A building's state model waits on its template.
    let templates_new = buildings.templates.as_ref().is_some_and(|t| t.is_changed());
    for (entity, guid, mut net, store, applied, height, last_box, tf, model, building, seen_as) in
        &mut entities
    {
        // Every answer below is a function of these rows and the catalog: with none changed since
        // the last pass, each diff would find what it found then.
        if !catalog_new
            && !templates_new
            && !store.is_changed()
            && !applied.is_changed()
            && !net.is_changed()
            && !height.as_ref().is_some_and(|h| h.is_changed())
            && !model.as_ref().is_some_and(|m| m.is_changed())
        {
            continue;
        }
        let model_moved = model.as_ref().is_some_and(|m| m.is_changed());
        let (store, applied, height, model) =
            (&*store, &*applied, height.as_deref(), model.as_deref());
        // ── The display-id swap ──────────────────────────────────────────────────────────────
        let live = seen_as.and_then(|s| s.display_over(store)).or_else(|| {
            live_display_id(net.kind, store, || buildings.state_display(guid.0, store))
        });
        if let Some(live) = live {
            if applied.0 != Some(live) {
                info!(
                    "display swap: guid {:016x} {:?} {:?} -> {} (instant)",
                    guid.0, net.kind, applied.0, live
                );
                net.display_id = Some(live);
                swapped.write(DisplaySwapped { entity });
                carry.carry(&mut commands, entity);
                rebuild_visual(&mut commands, entity);
                // Its WMO leaves the map's defs (`0x70b290`); a building's states keep theirs (`0x710be0`).
                if !building {
                    commands
                        .entity(entity)
                        .remove::<benilla_world::wmo_portal::WmoObject>();
                }
            }
        }

        // ── The scale ease ───────────────────────────────────────────────────────────────────
        // The kinds the create path scales: a kind whose create ignored the field ignores its
        // deltas too, or the first delta would undo the create's 1.0.
        let scaled_kind = matches!(
            net.kind,
            EntityKind::Unit | EntityKind::Player | EntityKind::GameObject | EntityKind::Corpse
        );
        let mut scale_moved = false;
        let old_scale = net.scale;
        if let Some(live) = store.0.object_scale_x().filter(|s| *s > 0.0 && scaled_kind) {
            if live != net.scale {
                info!(
                    "scale change: guid {:016x} {} -> {} (2 s cosine ease)",
                    guid.0, net.scale, live
                );
                net.scale = live;
                scale_moved = true;
            }
        }
        let target = super::model_scale::true_scale(&net, model);
        if (scale_moved || model_moved) && tf.scale.x != target {
            commands.entity(entity).insert(ScaleEase {
                from: tf.scale.x,
                to: target,
                elapsed: 0.0,
            });
        }

        // ── The collision prism ──────────────────────────────────────────────────────────────
        // From the native display and `SCALE_X`, not the rendered swap above; a box call fires on
        // a move of its inputs alone, so a height the server set holds until one. It snaps to the
        // target scale: easing it would drag the depth lines through two seconds of depths.
        let prism = super::collision_height::prism_display_id(Some(store), net.display_id);
        let inputs = BoxInputs::of(prism, net.scale, model, store.0.unit_mount_display_id());
        if last_box == Some(&inputs) {
            continue;
        }
        // Mounted, 12340 compounds the radius (`0x6d7882`); ours is fresh (docs/deviations/bugs.md).
        commands
            .entity(entity)
            .insert(super::collision_height::collision_radius_for(
                creatures.as_deref(),
                prism,
                net.scale,
                model,
            ))
            .insert(inputs);
        // Unstamped, the server's height came first and stands.
        if last_box.is_none() {
            continue;
        }
        // The box writes the height of a unit no client drives (`0x6e95b7`-`0x6e95c6`); a mounted
        // player's scale passes the write flag too, unless it grew (`0x72a571`-`0x72a584`,
        // `0x72a5ea`).
        let mounted = net.kind == EntityKind::Player && inputs.mount != 0;
        let shrank = scale_moved && net.scale <= old_scale;
        let writes = (mounted && shrank)
            || !client_controlled(&store.0, |g| {
                index
                    .as_ref()
                    .and_then(|i| i.0.get(&g))
                    .and_then(|&e| stores.get(e).ok())
                    .map(|s| &s.0)
            });
        let h = box_height(creatures.as_deref(), net.kind, inputs, model);
        if writes && height != Some(&h) {
            debug!(
                "collision height restamp: guid {:016x} {:?} -> {:.3} (native display {:?}, \
                 rendered {:?}, scale {:.3}, mount {})",
                guid.0,
                height.map(|c| c.0),
                h.0,
                prism,
                net.display_id,
                net.scale,
                inputs.mount
            );
            commands.entity(entity).insert(h);
        }
    }
}

/// What a destructible building's state model is read from.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct BuildingInputs<'w> {
    templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
    destructibles: Option<Res<'w, super::destructible::Destructibles>>,
    gameobjects: Option<Res<'w, super::GameObjects>>,
}

impl BuildingInputs<'_> {
    fn state_display(&self, guid: u64, store: &ObjectStore) -> Option<u32> {
        super::destructible::live_state_display(
            store,
            self.templates.as_deref()?.get(guid),
            self.destructibles.as_deref(),
            &self.gameobjects.as_deref()?.catalog,
        )
    }
}

/// Tick every [`ScaleEase`], `from + (to − from) · (0.5 − 0.5·cos(π·t/2 s))`, then land exactly on
/// the target.
pub(super) fn tick_scale_ease(
    mut commands: Commands,
    time: Res<Time>,
    mut easing: Query<(Entity, &mut Transform, &mut ScaleEase)>,
) {
    for (entity, mut tf, mut ease) in &mut easing {
        ease.elapsed += time.delta_secs();
        let t = (ease.elapsed / SCALE_EASE_SECS).min(1.0);
        let w = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        tf.scale = Vec3::splat(ease.from + (ease.to - ease.from) * w);
        if t >= 1.0 {
            tf.scale = Vec3::splat(ease.to);
            commands.entity(entity).remove::<ScaleEase>();
        }
    }
}

/// A rebuild of a body that was drawn, benilla's own palette heal: its composite is forced, so the
/// body never drops out for frames as an arriving one waits, and rebuilds at once as it always has.
#[derive(Component)]
pub(super) struct ShownRebuild;

/// Palette headroom the healer waits for, under the doodad reaper's low-water (256) so the reaper
/// makes room first; rebuilding into a tight table would starve again.
const HEAL_MIN_HEADROOM: usize = 128;

/// Rebuilds per frame, so a starved stream-in burst heals over a second or two, not in one spike.
const HEAL_PER_FRAME: usize = 2;

/// Rebuild units whose attach was denied a palette rig (`RigStarved`), which otherwise stay at bind
/// pose: the display swap's teardown, fade-skipped; a table full again re-marks them.
#[allow(clippy::type_complexity)] // one query's two-marker filter
pub(super) fn heal_rig_starved(
    mut commands: Commands,
    palettes: Res<benilla_world::rig_palette::RigPalettes>,
    starved: Query<
        (Entity, &Guid),
        (
            With<benilla_world::rig_palette::RigStarved>,
            With<VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
        ),
    >,
) {
    if starved.is_empty() || palettes.slot_headroom() < HEAL_MIN_HEADROOM {
        return;
    }
    for (entity, guid) in starved.iter().take(HEAL_PER_FRAME) {
        info!(
            "rig heal: guid {:016x} was denied a palette rig at attach — rebuilding",
            guid.0
        );
        commands
            .entity(entity)
            .despawn_related::<Children>()
            .remove::<(
                VisualAttached,
                AppliedDisplay,
                super::equipment::AppliedEquipment,
                super::mount::AppliedMount,
                super::mount::MountChild,
                benilla_world::rig_anim::AnimPlayer,
                benilla_assets::ModelAnimations,
                crate::units::creature_anim::AnimDriver,
                (
                    super::IdleSeqBounds,
                    // A model starts with its clock running.
                    crate::spell::aura_visual::AnimRateFreeze,
                    benilla_world::rig_anim::RigPose,
                    crate::units::creature_anim::BodyTwist,
                    crate::units::creature_anim::Wheels,
                    benilla_world::rig_anim::GlobalSeqDrive,
                ),
                benilla_world::rig_palette::RigSkin,
                super::BoneAttach,
                super::equipment::HeldAttached,
                (
                    benilla_world::rig_palette::RigStarved,
                    // The art kit goes on the new body again, as each model load applies it.
                    super::art_kit::AppliedArtKit,
                    super::art_kit::ArtKitPending,
                    // A WMO GameObject's props are children of the visual: resolve them again.
                    super::wmo_props::WmoPropsResolved,
                    super::wmo_props::WmoProps,
                    crate::game_world::transport::ShipProps,
                ),
            )>()
            .insert((
                super::equipment::Reattached,
                ShownRebuild,
                crate::units::creature_anim::ModelAsked::now(),
            ));
    }
}

/// Registers the `SMSG_FORCE_DISPLAY_UPDATE` handler.
pub(super) fn register(app: &mut App) {
    use crate::net::NetHandlerApp;
    app.net_handler(
        benilla_protocol::SessionEventKind::ForceDisplayUpdate,
        on_force_display_update,
    );
}

/// `SMSG_FORCE_DISPLAY_UPDATE` (`0x716cd0`): the unit's display update with force set
/// (`0x716d0a`), which rebuilds even when no display field moved (`0x73e41d`), as a swap does.
fn on_force_display_update(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut commands: Commands,
    index: Res<benilla_session::net::GuidIndex>,
    units: Query<&NetEntity, With<VisualAttached>>,
    mut swapped: MessageWriter<DisplaySwapped>,
    carry: crate::units::creature_anim::SwapCarry,
) {
    let benilla_protocol::SessionEvent::ForceDisplayUpdate { guid } = ev else {
        return;
    };
    let Some(&entity) = index.0.get(&guid) else {
        return;
    };
    let is_unit = units
        .get(entity)
        .is_ok_and(|n| matches!(n.kind, EntityKind::Unit | EntityKind::Player));
    if is_unit {
        swapped.write(DisplaySwapped { entity });
        carry.carry(&mut commands, entity);
        rebuild_visual(&mut commands, entity);
    }
}

/// Tear a unit's visual down for `attach_entity_visuals` to rebuild from scratch, fade-skipped by
/// `Reattached`: the rebuild of a display swap and of a clone's look landing.
pub(crate) fn rebuild_visual(commands: &mut Commands, entity: Entity) {
    commands
        .entity(entity)
        .despawn_related::<Children>()
        .remove::<(
            VisualAttached,
            AppliedDisplay,
            super::equipment::AppliedEquipment,
            super::mount::AppliedMount,
            super::mount::MountChild,
            benilla_world::rig_anim::AnimPlayer,
            benilla_assets::ModelAnimations,
            crate::units::creature_anim::AnimDriver,
            // What the old model had queued goes with it.
            crate::units::creature_anim::LoadSeat,
            (
                super::IdleSeqBounds,
                // A model starts with its clock running.
                crate::spell::aura_visual::AnimRateFreeze,
                benilla_world::rig_anim::RigPose,
                crate::units::creature_anim::BodyTwist,
                crate::units::creature_anim::Wheels,
                benilla_world::rig_anim::GlobalSeqDrive,
            ),
            benilla_world::rig_palette::RigSkin,
            super::BoneAttach,
            super::equipment::HeldAttached,
            (
                // The art kit goes on the new body again, as each model load applies it.
                super::art_kit::AppliedArtKit,
                super::art_kit::ArtKitPending,
                // A WMO GameObject's props are children of the visual: resolve them again.
                super::wmo_props::WmoPropsResolved,
                super::wmo_props::WmoProps,
                crate::game_world::transport::ShipProps,
            ),
        )>()
        .insert((
            super::equipment::Reattached,
            crate::units::creature_anim::ModelAsked::now(),
        ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starved_unit_rebuilds_when_the_table_has_room_and_waits_when_it_has_not() {
        let mut app = App::new();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.add_systems(Update, heal_rig_starved);
        let child = app.world_mut().spawn_empty().id();
        let unit = app
            .world_mut()
            .spawn((
                benilla_world::rig_palette::RigStarved,
                VisualAttached,
                benilla_session::net::Guid(0xB0B),
                AppliedDisplay(Some(7)),
            ))
            .add_child(child)
            .id();

        // Fill the table past the heal's minimum headroom: the unit is left alone.
        let hoard: Vec<benilla_world::rig_palette::RigSkin> = {
            let mut palettes = app
                .world_mut()
                .resource_mut::<benilla_world::rig_palette::RigPalettes>();
            (0..(benilla_world::mesh_tag::MAX_RIG_SLOTS - 1 - HEAL_MIN_HEADROOM / 2))
                .filter_map(|_| {
                    benilla_world::rig_palette::RigSkin::allocate_bones(
                        &mut palettes,
                        1,
                        Handle::default(),
                    )
                })
                .collect()
        };
        app.update();
        assert!(
            app.world().entity(unit).contains::<VisualAttached>(),
            "no headroom ⇒ the healer waits"
        );

        // Room opens, as the reaper makes it in the app: the rebuild teardown lands.
        {
            let mut palettes = app
                .world_mut()
                .resource_mut::<benilla_world::rig_palette::RigPalettes>();
            for rig in hoard.iter().take(HEAL_MIN_HEADROOM) {
                let slot = rig.slot;
                palettes.free(slot);
            }
        }
        app.update();
        let e = app.world().entity(unit);
        assert!(!e.contains::<VisualAttached>(), "attach re-armed");
        assert!(
            !e.contains::<benilla_world::rig_palette::RigStarved>(),
            "marker consumed"
        );
        assert!(
            e.contains::<super::super::equipment::Reattached>(),
            "fade-skipped rebuild — a heal is not a spawn"
        );
        assert!(
            app.world().get_entity(child).is_err(),
            "the old visual's children despawned"
        );
    }

    /// A GameObject that shows another display leaves the map object defs at once, not when its new
    /// model stands; a destructible building's state change keeps the def it stands on.
    #[test]
    fn a_swapped_object_leaves_the_defs_and_a_building_does_not() {
        use benilla_protocol::field::FIELD_GAMEOBJECT_DISPLAYID;
        use benilla_world::wmo_portal::WmoObject;
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Messages<DisplaySwapped>>();
        let mut object = |building: bool| {
            let mut object = world.spawn((
                VisualAttached,
                Guid(0xf110_0000_0000_0007),
                NetEntity {
                    kind: EntityKind::GameObject,
                    display_id: Some(1),
                    scale: 1.0,
                },
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    FIELD_GAMEOBJECT_DISPLAYID,
                    2,
                )])),
                AppliedDisplay(Some(1)),
                Transform::IDENTITY,
                WmoObject {
                    model: Handle::default(),
                    guid: 7,
                    state: None,
                },
            ));
            if building {
                object.insert(super::super::destructible::DestructibleBuilding);
            }
            object.id()
        };
        let (ship, building) = (object(false), object(true));
        world.run_system_once(refresh_live_display).unwrap();
        let state = |e: Entity| {
            let e = world.entity(e);
            (e.contains::<VisualAttached>(), e.contains::<WmoObject>())
        };
        assert_eq!(state(ship), (false, false));
        assert_eq!(state(building), (false, true));
    }

    /// A player's scale change rewrites the height the server set only mounted, and only when it
    /// did not grow (`0x72a571`-`0x72a584`, `0x72a5ea`).
    #[test]
    fn a_mounted_players_height_follows_a_shrink_and_not_a_growth() {
        use benilla_protocol::field::{
            FIELD_OBJECT_SCALE_X, FIELD_OBJECT_TYPE, FIELD_UNIT_MOUNTDISPLAYID,
        };
        use bevy::ecs::system::RunSystemOnce;
        const SERVER: CollisionHeight = CollisionHeight(9.0);
        let after = |mount: u32, from: f32, to: f32| {
            let mut world = World::new();
            world.init_resource::<Messages<DisplaySwapped>>();
            let rider = world
                .spawn((
                    VisualAttached,
                    Guid(7),
                    NetEntity {
                        kind: EntityKind::Player,
                        display_id: None,
                        scale: from,
                    },
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x19),
                        (FIELD_OBJECT_SCALE_X, to.to_bits()),
                        (FIELD_UNIT_MOUNTDISPLAYID, mount),
                    ])),
                    AppliedDisplay(None),
                    Transform::from_scale(Vec3::splat(from)),
                    SERVER,
                    BoxInputs::of(None, from, None, mount),
                ))
                .id();
            world.run_system_once(refresh_live_display).unwrap();
            *world.get::<CollisionHeight>(rider).expect("a height")
        };
        let own = |scale: f32| CollisionHeight(crate::player::DEFAULT_COLLISION_HEIGHT * scale);
        assert_eq!(after(1, 2.0, 1.5), own(1.5), "mounted, shrinking");
        assert_eq!(after(1, 1.5, 2.0), SERVER, "mounted, growing");
        assert_eq!(after(0, 2.0, 1.5), SERVER, "on foot");
    }

    #[test]
    fn a_torn_down_starved_unit_is_not_rebuilt() {
        let mut app = App::new();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.add_systems(Update, heal_rig_starved);
        let unit = app
            .world_mut()
            .spawn((
                benilla_world::rig_palette::RigStarved,
                VisualAttached,
                benilla_world::model_fade::DespawnFade::default(),
                benilla_session::net::Guid(0xB0B),
            ))
            .id();
        app.update();
        let e = app.world().entity(unit);
        assert!(
            e.contains::<VisualAttached>(),
            "a fading unit keeps its visual"
        );
        assert!(!e.contains::<super::super::equipment::Reattached>());
    }

    #[test]
    fn scale_ease_is_the_2s_cosine_smoothstep() {
        let w = |elapsed: f32| {
            let t = (elapsed / SCALE_EASE_SECS).min(1.0);
            0.5 - 0.5 * (std::f32::consts::PI * t).cos()
        };
        assert_eq!(w(0.0), 0.0);
        assert!((w(1.0) - 0.5).abs() < 1e-6); // cos(π/2) = 0: half-way in value at 1 s
        assert_eq!(w(2.0), 1.0);
        assert_eq!(w(3.0), 1.0); // clamped past the window
        assert!(w(0.5) < 0.25);
        assert!(w(1.5) > 0.75);
    }
}
