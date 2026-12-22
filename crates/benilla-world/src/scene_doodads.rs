//! The placed doodads the frame's culls reach, found from what lists them: the exterior-doodad cull
//! walks the MCRF list of each map chunk the chunk cull kept (`0x799980`, called at `0x799e3f`
//! after `0x799df5`, `0x799e06` and `0x799e18`), the group cull the doodads of each exterior group
//! it kept (`0x7998a0`, from `0x79a242`) and the room walk those of each group it visits
//! (`0x799b70`). No cull visits a doodad of an unlisted chunk or group, so this keeps each chunk's
//! and group's hosts as they stream, and a frame's walk starts there.

use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::doodad_anim::DoodadAnimHost;
use crate::occlusion::OcclusionQueries;
use crate::scene_list::{GroupCull, GroupCulls, SceneCull, SceneRooms, SortView};

/// What lists a resident doodad.
enum Lane {
    /// The map chunks naming its placement id; with none it stands on its own box.
    Map { uid: Option<u32>, chunks: Vec<u32> },
    /// The groups of its building; with none it stands on its own box.
    Building { instance: Entity, groups: Vec<u16> },
}

/// What a doodad's lane is read from.
pub struct DoodadPlace<'a> {
    pub host: &'a DoodadAnimHost,
    /// Its map placement's unique id, the one the chunks' MCRF lists name.
    pub map_id: Option<u32>,
    /// It rides a moving object, which no map cull visits.
    pub rides: bool,
}

/// The resident doodads by what lists them, and the ones the last cull left linked or kept.
#[derive(Resource, Default)]
pub struct SceneDoodads {
    /// Hosts that landed since the last cull, which reads their placement.
    landed: Vec<Entity>,
    lanes: EntityHashMap<Lane>,
    /// By map chunk, `y * 1024 + x`.
    chunks: HashMap<u32, Vec<Entity>>,
    /// By building, then group.
    buildings: EntityHashMap<Vec<Vec<Entity>>>,
    /// The hosts nothing lists.
    alone: Vec<Entity>,
    /// The facet map's list revision the chunk lanes were read at.
    revision: Option<u64>,
    frame: u32,
    /// By entity index, the frame that reached it: the first list naming a doodad visits it, the
    /// others skip it (`0x7999dc`).
    stamps: Vec<u32>,
    reached: Vec<Entity>,
    /// The hosts listed since the last cull, born kept.
    born: Vec<Entity>,
    /// The hosts linked or kept when the last cull ended.
    held: Vec<Entity>,
    /// The same of the cull under way.
    holds: Vec<Entity>,
    left: Vec<Entity>,
}

/// A host landed: the next cull reads its placement, tagged after it.
pub(crate) fn host_lands(mut world: DeferredWorld, ctx: HookContext) {
    if let Some(mut doodads) = world.get_resource_mut::<SceneDoodads>() {
        doodads.landed.push(ctx.entity);
    }
}

pub(crate) fn host_goes(mut world: DeferredWorld, ctx: HookContext) {
    if let Some(mut doodads) = world.get_resource_mut::<SceneDoodads>() {
        doodads.unlist(ctx.entity);
    }
}

fn take(list: &mut Vec<Entity>, entity: Entity) {
    if let Some(at) = list.iter().position(|&e| e == entity) {
        list.swap_remove(at);
    }
}

impl SceneDoodads {
    fn unlist(&mut self, entity: Entity) {
        match self.lanes.remove(&entity) {
            Some(Lane::Map { chunks, .. }) if !chunks.is_empty() => {
                for chunk in chunks {
                    if let Some(list) = self.chunks.get_mut(&chunk) {
                        take(list, entity);
                        if list.is_empty() {
                            self.chunks.remove(&chunk);
                        }
                    }
                }
            }
            Some(Lane::Building { instance, groups }) if !groups.is_empty() => {
                if let Some(lists) = self.buildings.get_mut(&instance) {
                    for group in groups {
                        if let Some(list) = lists.get_mut(usize::from(group)) {
                            take(list, entity);
                        }
                    }
                    if lists.iter().all(Vec::is_empty) {
                        self.buildings.remove(&instance);
                    }
                }
            }
            Some(_) => take(&mut self.alone, entity),
            None => {}
        }
    }

    /// Lists a map doodad under each chunk naming it.
    fn list_by_chunk(&mut self, entity: Entity, uid: Option<u32>, rooms: &SceneRooms) {
        let mut chunks = Vec::new();
        if let (Some(map), Some(uid)) = (rooms.map(), uid) {
            for r in map.doodad_chunks(uid) {
                let chunk = r.chunk_y * 1024 + r.chunk_x;
                // An MCRF list may name a doodad twice.
                if !chunks.contains(&chunk) {
                    chunks.push(chunk);
                    self.chunks.entry(chunk).or_default().push(entity);
                }
            }
        }
        if chunks.is_empty() {
            self.alone.push(entity);
        }
        self.lanes.insert(entity, Lane::Map { uid, chunks });
    }

    /// Lists what landed, and the map doodads anew when a tile changed the chunks' lists.
    fn sync<'a>(&mut self, rooms: &SceneRooms, place: impl Fn(Entity) -> Option<DoodadPlace<'a>>) {
        let revision = rooms.map().map(|m| m.list_revision());
        if self.revision != revision {
            self.revision = revision;
            self.chunks.clear();
            self.alone.clear();
            let lanes = std::mem::take(&mut self.lanes);
            for (entity, lane) in lanes {
                match lane {
                    Lane::Map { uid, .. } => self.list_by_chunk(entity, uid, rooms),
                    Lane::Building { ref groups, .. } => {
                        if groups.is_empty() {
                            self.alone.push(entity);
                        }
                        self.lanes.insert(entity, lane);
                    }
                }
            }
        }
        let mut landed = std::mem::take(&mut self.landed);
        for entity in landed.drain(..) {
            let Some(at) = place(entity) else {
                continue; // gone since
            };
            if at.rides {
                continue;
            }
            self.unlist(entity);
            // Born kept, so a cull that does not reach it leaves it out.
            self.born.push(entity);
            let fade = &at.host.fade;
            let Some(instance) = fade.instance else {
                self.list_by_chunk(entity, at.map_id, rooms);
                continue;
            };
            let groups = fade.room.as_ref().map_or(Vec::new(), |r| r.groups.to_vec());
            if groups.is_empty() {
                self.alone.push(entity);
            } else {
                let lists = self.buildings.entry(instance).or_default();
                for &group in &groups {
                    let at = usize::from(group);
                    if lists.len() <= at {
                        lists.resize_with(at + 1, Vec::new);
                    }
                    lists[at].push(entity);
                }
            }
            self.lanes
                .insert(entity, Lane::Building { instance, groups });
        }
        self.landed = landed;
    }

    /// Walks the frame's kept chunks and groups for the doodads its culls visit, each once
    /// ([`Self::reached`]).
    #[allow(clippy::too_many_arguments)] // the culls' inputs
    pub fn reach<'a>(
        &mut self,
        place: impl Fn(Entity) -> Option<DoodadPlace<'a>>,
        rooms: &SceneRooms,
        view: &SortView,
        cull: &SceneCull,
        occlusion: &OcclusionQueries,
        groups_culled: &mut GroupCulls,
    ) {
        self.sync(rooms, place);
        // Frame zero marks an entity never reached.
        self.frame = self.frame.wrapping_add(1).max(1);
        self.reached.clear();
        let Self {
            chunks,
            buildings,
            alone,
            frame,
            stamps,
            reached,
            ..
        } = self;
        let mut visit = |list: &[Entity]| {
            for &entity in list {
                if crate::scene_draw::mark(stamps, entity, *frame) {
                    reached.push(entity);
                }
            }
        };
        for chunk in occlusion.kept_chunks() {
            if let Some(list) = chunks.get(chunk) {
                visit(list);
            }
        }
        for (&instance, lists) in buildings.iter() {
            for (group, list) in lists.iter().enumerate() {
                let group = group as u16;
                if list.is_empty() {
                    continue;
                }
                let walked = match groups_culled.verdict(instance, group, || {
                    rooms.group_cull(instance, group, view, cull, occlusion)
                }) {
                    GroupCull::Kept(_) | GroupCull::Unread => true,
                    GroupCull::Interior => rooms.visited(instance, group),
                    GroupCull::Cut => false,
                };
                if walked {
                    visit(list);
                }
            }
        }
        visit(alone);
    }

    /// The doodads this frame's culls visit.
    pub fn reached(&self) -> &[Entity] {
        &self.reached
    }

    /// How many doodads are resident.
    pub fn resident(&self) -> usize {
        self.lanes.len()
    }

    /// The cull left `entity` linked or kept.
    pub fn hold(&mut self, entity: Entity) {
        self.holds.push(entity);
    }

    /// Ends the frame's cull: the hosts the last one left linked or kept and this one did not
    /// visit, for it to stop.
    pub fn end(&mut self) -> &[Entity] {
        let Self {
            stamps,
            frame,
            born,
            held,
            holds,
            left,
            ..
        } = self;
        left.clear();
        // The born first: one may have taken the entity index of a held host that despawned.
        left.extend(
            born.drain(..)
                .chain(held.drain(..))
                .filter(|&e| crate::scene_draw::mark(stamps, e, *frame)),
        );
        std::mem::swap(held, holds);
        &self.left
    }
}
