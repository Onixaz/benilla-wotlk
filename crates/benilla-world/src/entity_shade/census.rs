//! `WOW_SHADE_CENSUS=<secs>` (unparseable: 5): a periodic count of the [`DoodadDefLit`] parts and
//! of the tagged parts under a shade root, the marked ones among them.

use super::*;

/// The census interval, in seconds.
#[derive(Resource)]
struct ShadeCensusEvery(f32);

/// Registers the printer when its switch is set, or for a census of `every` instrument.
pub(crate) fn plugin(app: &mut App, every: bool) {
    let Some(secs) = crate::instruments::secs("WOW_SHADE_CENSUS", 5.0, every) else {
        return;
    };
    app.insert_resource(ShadeCensusEvery(secs)).add_systems(
        Update,
        census_shade_marks
            .after(update_ground_shade)
            .in_set(crate::schedule::WorldWork::Update),
    );
}

/// The `WOW_SHADE_CENSUS` printer.
fn census_shade_marks(
    marked: Query<(), With<DoodadDefLit>>,
    roots: Query<Entity, With<GroundShade>>,
    children: Query<&Children>,
    tagged: Query<(), With<MeshTag>>,
    time: Res<Time>,
    every: Res<ShadeCensusEvery>,
    mut next: Local<f32>,
) {
    let now = time.elapsed_secs();
    if now < *next {
        return;
    }
    *next = now + every.0;
    let mut under_roots = 0usize;
    let mut marked_under_roots = 0usize;
    for r in &roots {
        for e in children.iter_descendants(r) {
            if tagged.get(e).is_ok() {
                under_roots += 1;
                if marked.get(e).is_ok() {
                    marked_under_roots += 1;
                }
            }
        }
    }
    info!(
        "shade-census: DoodadDefLit total {} | tagged parts under a shade root {under_roots}, of which marked {marked_under_roots}",
        marked.iter().count(),
    );
}
