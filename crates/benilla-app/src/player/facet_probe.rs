//! `WOW_FACET_PROBE=<path>`: every two seconds in world, asks the map's facet query (`0x7a5f20`)
//! a few boxes about our feet, the widest 80 yards across, from the movement idle and appends one
//! line per answer to `<path>`: the map, the boxes and flags as bits, the answer's success, count
//! and hash, the time it took, the ids it carries and the placed WMOs in the order the query walks
//! them, so a run's answers can be replayed against the install's files. A dev instrument with no
//! 12340 counterpart.

use std::io::Write;
use std::time::Instant;

use benilla_assets::coords::bevy_to_wow;
use benilla_movement::map::{query_facets, MapData, Tile};
use benilla_movement::math::{Bounds, Vec3};
use benilla_movement::terrain::MAP_ORIGIN;
use benilla_world::terrain_stream::{answer_hash, WorldFacets};
use benilla_world::world_map::CurrentMap;
use bevy::prelude::*;

use super::Player;

/// The probe's log and its clock.
#[derive(Resource)]
pub(crate) struct FacetProbe {
    path: String,
    next: f64,
}

/// The probe, when `WOW_FACET_PROBE` names a file.
pub(crate) fn from_env() -> Option<FacetProbe> {
    let path = std::env::var("WOW_FACET_PROBE").ok()?;
    (!path.is_empty()).then_some(FacetProbe { path, next: 0.0 })
}

/// A tile's side in yards.
const TILE: f64 = 1600.0 / 3.0;

/// The kinds asked: terrain; terrain, doodads, WMOs and objects; the same for the unit the client
/// moves; with the flight bounds; the WMO faces alone; the doodads alone.
const FLAGS: [u32; 6] = [0x100, 0x10_0111, 0x8010_0111, 0x10_0311, 0xf0, 0xf];

fn bits(b: &Bounds) -> String {
    [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z]
        .map(|v| format!("{:08x}", v.to_bits()))
        .join(",")
}

/// Asks the boxes about our feet and logs each answer.
pub(super) fn probe_facets(
    mut probe: ResMut<FacetProbe>,
    time: Res<Time<Real>>,
    player: Res<Player>,
    map: Option<Res<CurrentMap>>,
    facets: WorldFacets,
) {
    let now = time.elapsed_secs_f64();
    if !player.active || now < probe.next {
        return;
    }
    probe.next = now + 2.0;
    let [x, y, z] = bevy_to_wow(player.pos);
    let body = Bounds::new(
        Vec3::new(x - 0.4, y - 0.4, z),
        Vec3::new(x + 0.4, y + 0.4, z + 2.0),
    );
    let boxes = [
        Bounds::new(
            Vec3::new(x - 2.0, y - 2.0, z - 2.0),
            Vec3::new(x + 2.0, y + 2.0, z + 3.0),
        ),
        Bounds::new(
            Vec3::new(x - 8.0, y - 8.0, z - 8.0),
            Vec3::new(x + 8.0, y + 8.0, z + 8.0),
        ),
        // Wide enough to reach the game objects about the player.
        Bounds::new(
            Vec3::new(x - 40.0, y - 40.0, z - 20.0),
            Vec3::new(x + 40.0, y + 40.0, z + 20.0),
        ),
    ];
    let source = facets.map();
    let defs: Vec<String> = MapData::map_objects(source)
        .iter()
        .map(|d| d.unique_id.to_string())
        .collect();
    let defs = defs.join(",");
    let map_id = map.map_or(u32::MAX, |m| m.0);
    let (mut out, mut ids) = (Vec::new(), Vec::new());
    let mut lines = String::new();
    for query in &boxes {
        // A tile the box reaches still loading: the answer then is the streaming one.
        let tile = |v: f32| ((f64::from(MAP_ORIGIN) - f64::from(v)) / TILE) as u32;
        let pending = (tile(query.max.x)..=tile(query.min.x)).any(|row| {
            (tile(query.max.y)..=tile(query.min.y))
                .any(|col| !matches!(MapData::tile(source, row, col), Tile::Loaded(_)))
        });
        for flags in FLAGS {
            let t0 = Instant::now();
            let ok = query_facets(source, &body, query, flags, &mut out, &mut ids);
            let us = t0.elapsed().as_secs_f64() * 1e6;
            // The ids in answer order, each run of one id as `id:count`.
            let mut runs: Vec<(u64, usize)> = Vec::new();
            for &id in &ids {
                match runs.last_mut() {
                    Some((last, n)) if *last == id => *n += 1,
                    _ => runs.push((id, 1)),
                }
            }
            let runs: Vec<String> = runs
                .iter()
                .filter(|(id, _)| *id != 0)
                .map(|(id, n)| format!("{id:x}:{n}"))
                .collect();
            lines += &format!(
                "facets map={map_id} q={} b={} flags={flags:#x} pending={} ok={} n={} hash={:016x} us={us:.1} ids={} defs={defs}\n",
                bits(query),
                bits(&body),
                u8::from(pending),
                u8::from(ok),
                out.len(),
                answer_hash(ok, &out, &ids),
                runs.join(","),
            );
        }
    }
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&probe.path)
        .and_then(|mut f| f.write_all(lines.as_bytes()));
    if let Err(e) = written {
        warn!("facet probe: {}: {e}", probe.path);
    }
}
