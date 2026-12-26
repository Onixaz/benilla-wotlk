//! The liquid spatial index for per-draw consumers: an XY grid hash, one bucket per [`CELL`]
//! holding every surface whose wet-footprint box overlaps it, so a point query returns a superset
//! the caller's own tests narrow to exactly the full walk's answer. Only a surface that streams in
//! or out, or moves, is filed again; a stale entry self-filters at the consumer's `Query::get`.

use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use super::query::WaterChunkInfo;

/// Cell pitch in yards: one MCNK (100/3).
const CELL: f32 = 100.0 / 3.0;

/// The XY grid hash over every loaded liquid surface.
#[derive(Resource, Default)]
pub(crate) struct WaterIndex {
    cells: HashMap<[i32; 2], Vec<Entity>>,
    /// The first and last cell each surface is filed under.
    spans: EntityHashMap<[[i32; 2]; 2]>,
}

impl WaterIndex {
    /// The cell containing a WoW-space XY.
    fn cell_of(x: f32, y: f32) -> [i32; 2] {
        [(x / CELL).floor() as i32, (y / CELL).floor() as i32]
    }

    /// Files `surface` under the cells of `span`, or under none.
    fn file(&mut self, surface: Entity, span: Option<[[i32; 2]; 2]>) {
        let held = match span {
            Some(span) => self.spans.insert(surface, span),
            None => self.spans.remove(&surface),
        };
        if held == span {
            return;
        }
        for cell in held.into_iter().flat_map(cells_in) {
            let Some(list) = self.cells.get_mut(&cell) else {
                continue;
            };
            list.retain(|&e| e != surface);
            if list.is_empty() {
                self.cells.remove(&cell);
            }
        }
        for cell in span.into_iter().flat_map(cells_in) {
            self.cells.entry(cell).or_default().push(surface);
        }
    }

    /// The surfaces whose box overlaps this WoW XY's cell: a superset the caller's tests narrow.
    pub(crate) fn over(&self, x: f32, y: f32) -> &[Entity] {
        self.cells
            .get(&Self::cell_of(x, y))
            .map_or(&[], Vec::as_slice)
    }

    /// The surfaces in any cell the WoW box `[lo, hi]` touches, deduplicated: a superset, as
    /// [`Self::over`].
    pub(crate) fn over_box(&self, lo: [f32; 2], hi: [f32; 2]) -> Vec<Entity> {
        let [x0, y0] = Self::cell_of(lo[0], lo[1]);
        let [x1, y1] = Self::cell_of(hi[0], hi[1]);
        let mut out = Vec::new();
        for cx in x0..=x1 {
            for cy in y0..=y1 {
                for &e in self.cells.get(&[cx, cy]).map_or(&[][..], Vec::as_slice) {
                    if !out.contains(&e) {
                        out.push(e);
                    }
                }
            }
        }
        out
    }
}

/// Every cell from the first to the last of a span.
fn cells_in([[x0, y0], [x1, y1]]: [[i32; 2]; 2]) -> impl Iterator<Item = [i32; 2]> {
    (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| [x, y]))
}

/// Files a surface that streams in or out, or moves with the GameObject it is in, in
/// [`WaterIndex`]; the index reads as changed on any of them, a move within its cells included.
pub(crate) fn maintain_water_index(
    mut index: ResMut<WaterIndex>,
    changed: Query<(Entity, &WaterChunkInfo), Changed<WaterChunkInfo>>,
    mut removed: RemovedComponents<WaterChunkInfo>,
) {
    // A component taken off and put back in one frame reads as removed and as changed.
    for entity in removed.read() {
        index.file(entity, None);
    }
    for (entity, chunk) in &changed {
        // An empty grid claims no area.
        let span = chunk
            .xy_bounds()
            .map(|b| b.map(|[x, y]| WaterIndex::cell_of(x, y)));
        index.file(entity, span);
    }
}

#[cfg(test)]
mod tests {
    use super::super::query::{LiquidClaim, LiquidSource};
    use super::*;
    use crate::liquid::surfaces_at;
    use benilla_formats::LiquidKind;

    /// A flat all-wet `cols × rows` grid at `z`, vertex `(0, 0)` at `(x0, y0)`, 10 yd pitch.
    fn chunk(x0: f32, y0: f32, z: f32, cols: usize, rows: usize) -> WaterChunkInfo {
        let positions = (0..rows)
            .flat_map(|j| (0..cols).map(move |i| [x0 + 10.0 * i as f32, y0 + 10.0 * j as f32, z]))
            .collect();
        WaterChunkInfo::new(
            LiquidSource::AdtChunk,
            LiquidKind::Still,
            [cols, rows],
            positions,
            vec![true; (cols - 1) * (rows - 1)],
        )
    }

    /// An app with just the maintainer, so `Changed`/`RemovedComponents` drive it as they do live.
    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<WaterIndex>()
            .add_systems(Update, maintain_water_index);
        app
    }

    /// The index answers as the full walk does: inside a footprint, at its edge, on dry land.
    #[test]
    fn indexed_candidates_match_the_full_walk() {
        let mut app = app();
        // One small pool and one large one overlapping it, both crossing CELL boundaries.
        app.world_mut().spawn(chunk(-20.0, -20.0, 5.0, 3, 3));
        app.world_mut().spawn(chunk(-50.0, -50.0, 8.0, 12, 12));
        app.update();
        let world = app.world_mut();
        let index = world.remove_resource::<WaterIndex>().unwrap();
        let mut chunks = world.query::<&WaterChunkInfo>();
        for x in (-60..=70).step_by(7) {
            for y in (-60..=70).step_by(7) {
                let wow = [x as f32, y as f32, 0.0];
                let mut walk: Vec<f32> =
                    surfaces_at(chunks.iter(world), wow, LiquidClaim::Outdoors).collect();
                let candidates: Vec<&WaterChunkInfo> = index
                    .over(wow[0], wow[1])
                    .iter()
                    .filter_map(|&e| chunks.get(world, e).ok())
                    .collect();
                let mut indexed: Vec<f32> =
                    surfaces_at(candidates.into_iter(), wow, LiquidClaim::Outdoors).collect();
                walk.sort_by(f32::total_cmp);
                indexed.sort_by(f32::total_cmp);
                assert_eq!(walk, indexed, "divergence at ({x}, {y})");
            }
        }
    }

    /// A surface that moves with its ship is filed where it now is; one that stays put is not
    /// touched, and the index still reads as changed when a move ends in the same cells.
    #[test]
    fn a_moved_surface_is_filed_again_and_no_other_is() {
        #[derive(Resource, Default)]
        struct Changes(u32);
        let mut app = app();
        app.init_resource::<Changes>().add_systems(
            Update,
            (|index: Res<WaterIndex>, mut n: ResMut<Changes>| n.0 += u32::from(index.is_changed()))
                .after(maintain_water_index),
        );
        let changes = |app: &App| app.world().resource::<Changes>().0;
        let over = |app: &App, x: f32| app.world().resource::<WaterIndex>().over(x, 5.0).to_vec();
        let ship = app.world_mut().spawn(chunk(0.0, 0.0, 5.0, 3, 3)).id();
        let lake = app.world_mut().spawn(chunk(0.0, 0.0, 4.0, 3, 3)).id();
        app.update();
        assert_eq!(over(&app, 5.0), [ship, lake]);
        let before = changes(&app);
        app.update();
        assert_eq!(changes(&app), before, "nothing moved");
        app.world_mut()
            .entity_mut(ship)
            .insert(chunk(1.0, 0.0, 5.0, 3, 3));
        app.update();
        assert_eq!(changes(&app), before + 1, "moved within its cells");
        assert_eq!(over(&app, 5.0), [ship, lake], "neither is filed again");
        app.world_mut()
            .entity_mut(ship)
            .insert(chunk(400.0, 0.0, 5.0, 3, 3));
        app.update();
        assert_eq!(
            (over(&app, 5.0), over(&app, 405.0)),
            (vec![lake], vec![ship])
        );
        app.world_mut()
            .entity_mut(ship)
            .insert(chunk(0.0, 0.0, 5.0, 3, 3));
        app.update();
        assert_eq!(over(&app, 5.0), [lake, ship], "the lake kept its place");
    }

    #[test]
    fn a_despawned_surface_leaves_the_index() {
        let mut app = app();
        let e = app.world_mut().spawn(chunk(0.0, 0.0, 5.0, 3, 3)).id();
        app.update();
        assert!(!app
            .world()
            .resource::<WaterIndex>()
            .over(5.0, 5.0)
            .is_empty());
        app.world_mut().entity_mut(e).despawn();
        app.update();
        assert!(app
            .world()
            .resource::<WaterIndex>()
            .over(5.0, 5.0)
            .is_empty());
    }
}
