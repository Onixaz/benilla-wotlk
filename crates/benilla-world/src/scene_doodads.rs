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
use crate::frame_marks::FrameMarks;
use crate::occlusion::OcclusionQueries;
use crate::scene_list::{CullFrame, GroupCull, GroupCulls, SceneCull, SceneRooms, SortView};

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
    /// The hosts this frame reached: the first list naming a doodad visits it, the others skip it
    /// (`0x7999dc`).
    marks: FrameMarks,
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
    pub(crate) fn unlist(&mut self, entity: Entity) {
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

    /// Forgets a host no cull judges from here on, one the last cull held included, so the next does
    /// not stop it ([`Self::end`]).
    pub(crate) fn release(&mut self, entity: Entity) {
        self.unlist(entity);
        for list in [&mut self.landed, &mut self.born, &mut self.held] {
            list.retain(|&e| e != entity);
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
        self.marks.begin();
        self.reached.clear();
        let Self {
            chunks,
            buildings,
            alone,
            marks,
            reached,
            ..
        } = self;
        let mut visit = |list: &[Entity]| {
            for &entity in list {
                if marks.mark(entity) {
                    reached.push(entity);
                }
            }
        };
        for chunk in occlusion.kept_chunks() {
            if let Some(list) = chunks.get(chunk) {
                visit(list);
            }
        }
        let frame = CullFrame {
            view,
            cull,
            occlusion,
        };
        for (&instance, lists) in buildings.iter() {
            // A hidden GameObject's placement is down, and no walk comes to its groups.
            if !rooms.stands(instance) {
                continue;
            }
            for (group, list) in lists.iter().enumerate() {
                let group = group as u16;
                if list.is_empty() {
                    continue;
                }
                let walked = match rooms.verdict(instance, group, frame, groups_culled) {
                    GroupCull::Kept(_) | GroupCull::Late | GroupCull::Unread => true,
                    GroupCull::Interior => rooms
                        .room_visit(instance, group, None, frame, groups_culled)
                        .is_some(),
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

    /// The doodads whose verdict this frame's culls may have moved: the ones they visited, then the
    /// ones they stopped ([`Self::end`]). A resident one outside both is as the last frame left it,
    /// neither linked nor kept.
    pub fn judged(&self) -> impl Iterator<Item = Entity> + '_ {
        self.reached.iter().chain(&self.left).copied()
    }

    /// Stands in for a frame's culls over `hosts`, whose verdicts a test wrote by hand.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stand_in(&mut self, hosts: impl IntoIterator<Item = Entity>) {
        self.left.clear();
        self.reached.clear();
        self.reached.extend(hosts);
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
            marks,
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
                .filter(|&e| marks.mark(e)),
        );
        std::mem::swap(held, holds);
        &self.left
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doodad_anim::{MoverGate, ObjectProp};
    use crate::scene_list::SceneKept;

    /// The hosts one frame's cull stops when it visits none.
    fn stopped(world: &mut World) -> Vec<Entity> {
        let mut doodads = world.resource_mut::<SceneDoodads>();
        doodads.marks.begin();
        doodads.end().to_vec()
    }

    /// The props of a building's old model, which stays up beside the new one, are no cull's to
    /// judge: the last cull kept them, and the next does not take them out.
    #[test]
    fn a_prop_that_leaves_its_rooms_is_not_stopped_by_the_next_cull() {
        let run = |leaves: bool| {
            let mut world = World::new();
            world.init_resource::<SceneDoodads>();
            let room = crate::wmo_portal::WmoGroupVis {
                instance: world.spawn_empty().id(),
                groups: [0].into(),
            };
            let batch = world.spawn((SceneKept(false), room)).id();
            let host = DoodadAnimHost {
                meshes: vec![batch],
                fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                clip: None,
                armed_at: 0.0,
                window_hi: f32::NEG_INFINITY,
                anim_id: None,
                linked: false,
                kept: false,
                active: false,
                drawn: false,
                parked_at: 0.0,
                fade_out: None,
            };
            let prop = ObjectProp {
                center: Vec3::ZERO,
                radius: 1.0,
            };
            let entity = world.spawn((host, prop)).id();
            let mut doodads = world.resource_mut::<SceneDoodads>();
            doodads.landed.clear();
            doodads.hold(entity);
            assert!(stopped(&mut world).is_empty(), "the cull that kept it");
            if leaves {
                ObjectProp::leave_rooms(world.entity_mut(entity));
                assert!(world.get::<MoverGate>(entity).is_some());
                assert!(world.get::<SceneKept>(batch).unwrap().0);
                assert!(world.get::<crate::wmo_portal::WmoGroupVis>(batch).is_none());
            }
            stopped(&mut world) == [entity]
        };
        assert!(run(false), "a listed one it does not visit");
        assert!(!run(true));
    }
}
