//! The placed doodads the frame's culls reach, found from what lists them: the exterior-doodad cull
//! walks the MCRF list of each map chunk the chunk cull kept (`0x799980`, called at `0x799e3f`
//! after `0x799df5`, `0x799e06` and `0x799e18`), the group cull the doodads of each exterior group
//! it kept (`0x7998a0`, from `0x79a242`) and the room walk those of each group it visits
//! (`0x799b70`). No cull visits a doodad of an unlisted chunk or group, so this keeps each chunk's
//! and group's hosts as they stream, and a frame's walk starts there.

use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use benilla_world::doodad_anim::{DoodadAnimHost, DoodadHostEvents, JudgedDoodads};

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

    /// Forgets a host no cull judges from here on, one the last cull held included, so the next does
    /// not stop it ([`Self::end`]).
    fn release(&mut self, entity: Entity) {
        self.unlist(entity);
        for list in [&mut self.born, &mut self.held] {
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

    /// Takes what went or was released off its lists, lists what landed, and the map doodads anew
    /// when a tile changed the chunks' lists.
    fn sync<'a>(
        &mut self,
        events: &mut DoodadHostEvents,
        rooms: &SceneRooms,
        place: impl Fn(Entity) -> Option<DoodadPlace<'a>>,
    ) {
        for entity in events.gone.drain(..) {
            self.unlist(entity);
        }
        for entity in events.released.drain(..) {
            self.release(entity);
        }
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
        for entity in events.landed.drain(..) {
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
    }

    /// Walks the frame's kept chunks and groups for the doodads its culls visit, each once
    /// ([`Self::reached`]).
    #[allow(clippy::too_many_arguments)] // the culls' inputs
    pub fn reach<'a>(
        &mut self,
        events: &mut DoodadHostEvents,
        place: impl Fn(Entity) -> Option<DoodadPlace<'a>>,
        rooms: &SceneRooms,
        view: &SortView,
        cull: &SceneCull,
        occlusion: &OcclusionQueries,
        groups: &mut GroupCulls,
    ) {
        self.sync(events, rooms, place);
        self.marks.begin();
        self.reached.clear();
        self.holds.clear();
        let frame = CullFrame {
            view,
            cull,
            occlusion,
        };
        let marks = &mut self.marks;
        let reached = &mut self.reached;
        let mut reach_list = |list: &[Entity]| {
            for &entity in list {
                if marks.mark(entity) {
                    reached.push(entity);
                }
            }
        };
        for chunk in occlusion.kept_chunks() {
            if let Some(list) = self.chunks.get(chunk) {
                reach_list(list);
            }
        }
        for (&instance, lists) in &self.buildings {
            // A hidden GameObject's placement is down, and no walk comes to its groups.
            if !rooms.stands(instance) {
                continue;
            }
            for (group, list) in lists.iter().enumerate() {
                if list.is_empty() {
                    continue;
                }
                let group = group as u16;
                let kept = match rooms.verdict(instance, group, frame, groups) {
                    GroupCull::Kept(_) | GroupCull::Late | GroupCull::Unread => true,
                    GroupCull::Cut => false,
                    GroupCull::Interior => rooms
                        .room_visit(instance, group, None, frame, groups)
                        .is_some(),
                };
                if kept {
                    reach_list(list);
                }
            }
        }
        reach_list(&self.alone);
    }

    /// The doodads this frame's culls visit.
    pub fn reached(&self) -> &[Entity] {
        &self.reached
    }

    /// Remembers a visited doodad this cull left linked or kept.
    pub fn hold(&mut self, entity: Entity) {
        self.holds.push(entity);
    }

    /// Ends the cull: returns the doodads the last cull left linked or kept, or listed since, that
    /// this frame did not reach, and publishes the judged list to [`JudgedDoodads`].
    pub fn end(&mut self, judged: Option<&mut JudgedDoodads>) -> &[Entity] {
        self.left.clear();
        // The born first: one may have taken the entity index of a held host that despawned.
        for entity in self.born.drain(..).chain(self.held.drain(..)) {
            if self.marks.mark(entity) {
                self.left.push(entity);
            }
        }
        std::mem::swap(&mut self.held, &mut self.holds);
        if let Some(judged) = judged {
            judged.0.clear();
            judged.0.extend(self.reached.iter().copied());
            judged.0.extend(self.left.iter().copied());
        }
        &self.left
    }

    /// How many placed doodads are resident.
    pub fn resident(&self) -> usize {
        self.lanes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_world::doodad_anim::{MoverGate, ObjectProp};
    use benilla_world::scene_list::SceneKept;
    use benilla_world::wmo_portal::WmoGroupVis;

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<SceneDoodads>();
        world.init_resource::<DoodadHostEvents>();
        world
    }

    /// The hosts one frame's cull stops when it visits none.
    fn stopped(world: &mut World) -> Vec<Entity> {
        let mut events = std::mem::take(&mut *world.resource_mut::<DoodadHostEvents>());
        let mut doodads = world.resource_mut::<SceneDoodads>();
        for entity in events.released.drain(..) {
            doodads.release(entity);
        }
        doodads.marks.begin();
        doodads.end(None).to_vec()
    }

    /// The props of a building's old model, which stays up beside the new one, are no cull's to
    /// judge: the last cull kept them, and the next does not take them out.
    #[test]
    fn a_prop_that_leaves_its_rooms_is_not_stopped_by_the_next_cull() {
        let run = |leaves: bool| {
            let mut world = world();
            let instance = world.spawn_empty().id();
            let room = WmoGroupVis {
                instance,
                groups: [0].into(),
            };
            let batch = world.spawn((SceneKept(false), room)).id();
            let host = DoodadAnimHost::staged(1.0, Vec3::ZERO, instance, &[0], false)
                .with_batches(vec![batch]);
            let entity = world.spawn((host, ObjectProp::staged())).id();
            world.resource_mut::<SceneDoodads>().hold(entity);
            assert!(stopped(&mut world).is_empty(), "the cull that kept it");
            if leaves {
                ObjectProp::leave_rooms(world.entity_mut(entity));
                assert!(world.get::<MoverGate>(entity).is_some());
                assert!(world.get::<SceneKept>(batch).unwrap().0);
                assert!(world.get::<WmoGroupVis>(batch).is_none());
            }
            stopped(&mut world) == [entity]
        };
        assert!(run(false), "a listed one it does not visit");
        assert!(!run(true));
    }

    /// A host that landed on the entity index of a held one that despawned is still stopped by the
    /// cull that does not visit it: the marks go by index, so the held one must not take its mark.
    #[test]
    fn a_born_host_on_a_gone_hosts_index_is_still_stopped() {
        let mut world = world();
        let gone = world.spawn_empty().id();
        world.resource_mut::<SceneDoodads>().hold(gone);
        assert!(stopped(&mut world).is_empty(), "the cull that kept it");
        world.despawn(gone);
        let born = world.spawn_empty().id();
        assert_eq!(born.index(), gone.index(), "the index is taken again");
        world.resource_mut::<SceneDoodads>().born.push(born);
        assert_eq!(stopped(&mut world), [born]);
    }
}
