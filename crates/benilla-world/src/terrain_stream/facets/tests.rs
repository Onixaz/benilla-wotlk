//! The streamed map's facet query against the same query over a map read straight from the
//! install's files, bit for bit.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use benilla_formats::{Chain, LiquidTypes, WmoDoodad};
use benilla_movement::doodad::{self, Doodad, Placement};
use benilla_movement::floor::Floor;
use benilla_movement::liquid::{self as liq, ChunkLiquid, GroupLiquid};
use benilla_movement::map::{query_facets, MapData, Tile, TileData};
use benilla_movement::math::{Bounds, Facet, Vec3};
use benilla_movement::terrain::{Chunk, MAP_ORIGIN};
use benilla_movement::wmo::{self, PlacedWmo};

use super::{answer_hash, FacetMap, FacetModels, FacetObject, WalkLevels};
use benilla_assets::WmoModel;

/// A tile's side in yards.
const TILE: f64 = 1600.0 / 3.0;

/// An M2 path as the chain holds it.
fn m2_path(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match lower
        .strip_suffix(".mdx")
        .or_else(|| lower.strip_suffix(".mdl"))
    {
        Some(stem) => format!("{stem}.m2"),
        None => lower,
    }
}

/// The app's side: the models through the loaders' conversions.
struct AppModels<'a> {
    chain: &'a Chain,
    m2: RefCell<HashMap<String, Option<Arc<doodad::Model>>>>,
    wmo: HashMap<String, Option<WmoModel>>,
}

impl AppModels<'_> {
    fn load_wmo(&mut self, name: &str) {
        let key = name.to_ascii_lowercase();
        if self.wmo.contains_key(&key) {
            return;
        }
        let model = (|| {
            let bytes = self.chain.read(name).ok()?;
            let root = benilla_formats::parse_wmo_root(&bytes).ok()?;
            let stem = name.strip_suffix(".wmo").or(name.strip_suffix(".WMO"))?;
            let (mut groups, mut refs) = (Vec::new(), Vec::new());
            for i in 0..root.group_count() {
                let g = self.chain.read(&format!("{stem}_{i:03}.wmo")).ok();
                refs.push(
                    g.as_deref()
                        .map(benilla_formats::wmo_group_doodad_refs)
                        .unwrap_or_default(),
                );
                groups.push(
                    g.as_deref()
                        .and_then(|g| {
                            benilla_assets::movement::wmo_group(g, u32::from(root.flags()))
                        })
                        .map(Arc::new),
                );
            }
            let movement = benilla_assets::movement::wmo_model(
                &bytes,
                root.group_infos(),
                root.material_ground_types(),
                root.material_blended(),
                root.portals(),
                groups,
            );
            Some(WmoModel {
                doodads: root.doodads().to_vec(),
                doodad_sets: root.doodad_sets().to_vec(),
                group_doodad_refs: refs,
                movement: Some(Arc::new(movement)),
                ..WmoModel::default()
            })
        })();
        self.wmo.insert(key, model);
    }
}

impl FacetModels for AppModels<'_> {
    fn m2(&self, name: &str) -> Option<Arc<doodad::Model>> {
        let path = m2_path(name);
        self.m2
            .borrow_mut()
            .entry(path.clone())
            .or_insert_with(|| {
                let m = benilla_formats::read_m2(self.chain, &path).ok()?;
                Some(Arc::new(benilla_assets::movement::m2_hull(&m)))
            })
            .clone()
    }

    fn wmo(&self, name: &str) -> Option<&WmoModel> {
        self.wmo.get(&name.to_ascii_lowercase())?.as_ref()
    }
}

/// The file side: a map read from the ADT, M2 and WMO bytes by their own parsers.
struct FileTile {
    chunks: Vec<Option<Chunk>>,
    mfbo: Option<[[i16; 9]; 2]>,
}

impl TileData for FileTile {
    fn chunk(&self, row: u32, col: u32) -> Option<&Chunk> {
        self.chunks[(row * 16 + col) as usize].as_ref()
    }
    fn flight_bounds(&self) -> Option<&[[i16; 9]; 2]> {
        self.mfbo.as_ref()
    }
}

struct FileMap<'a> {
    chain: &'a Chain,
    map_id: u32,
    types: &'a LiquidTypes,
    tiles: HashMap<(u32, u32), FileTile>,
    models: HashMap<String, Arc<doodad::Model>>,
    doodads: HashMap<u32, Arc<Doodad>>,
    defs: Vec<Arc<PlacedWmo>>,
    def_ids: HashSet<u32>,
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize
}
fn vec_at(b: &[u8], o: usize) -> Vec3 {
    Vec3::new(f32_at(b, o), f32_at(b, o + 4), f32_at(b, o + 8))
}

impl FileMap<'_> {
    fn model(&mut self, name: &str) -> Arc<doodad::Model> {
        let path = m2_path(name);
        if let Some(m) = self.models.get(&path) {
            return m.clone();
        }
        let m = Arc::new(match self.chain.read(&path) {
            Ok(b) if b.len() > 0xf0 && &b[..4] == b"MD20" => {
                let (nt, ot) = (u32_at(&b, 0xd8), u32_at(&b, 0xdc));
                let (nv, ov) = (u32_at(&b, 0xe0), u32_at(&b, 0xe4));
                let (nn, on) = (u32_at(&b, 0xe8), u32_at(&b, 0xec));
                doodad::Model {
                    bounds: Bounds::new(vec_at(&b, 0xa0), vec_at(&b, 0xac)),
                    collision_box: Bounds::new(vec_at(&b, 0xbc), vec_at(&b, 0xc8)),
                    vertices: (0..nv).map(|i| vec_at(&b, ov + 12 * i)).collect(),
                    indices: (0..nt)
                        .map(|i| u16::from_le_bytes([b[ot + 2 * i], b[ot + 2 * i + 1]]))
                        .collect(),
                    normals: (0..nn).map(|i| vec_at(&b, on + 12 * i)).collect(),
                }
            }
            _ => doodad::Model::default(),
        });
        self.models.insert(path, m.clone());
        m
    }

    fn wmo_def(&mut self, name: &str, p: &benilla_adt::WmoPlacement) -> PlacedWmo {
        let place = wmo::Placement {
            unique_id: p.unique_id,
            position: p.position,
            rotation: p.rotation,
            extents: p.extents,
        };
        let mut def = PlacedWmo::new(&place, Vec3::new(MAP_ORIGIN, MAP_ORIGIN, 0.0));
        let Ok(bytes) = self.chain.read(name) else {
            return def;
        };
        let root = benilla_formats::parse_wmo_root(&bytes).expect("wmo root");
        let Ok(benilla_wmo::ParsedWmo::Root(raw)) =
            benilla_wmo::parse_wmo(&mut Cursor::new(&bytes[..]))
        else {
            panic!("{name}: no root");
        };
        let v = |a: benilla_wmo::Vec3| Vec3::new(a.x, a.y, a.z);
        let stem = name.trim_end_matches(".wmo").trim_end_matches(".WMO");
        let (mut groups, mut refs) = (Vec::new(), Vec::new());
        for i in 0..root.group_count() {
            let gb = self
                .chain
                .read(&format!("{stem}_{i:03}.wmo"))
                .unwrap_or_default();
            refs.push(benilla_formats::wmo_group_doodad_refs(&gb));
            groups.push(match benilla_wmo::parse_wmo(&mut Cursor::new(&gb[..])) {
                Ok(benilla_wmo::ParsedWmo::Group(g)) => Some(Arc::new(wmo::Group {
                    flags: g.flags,
                    bounds: Bounds::new(v(g.bounds[0]), v(g.bounds[1])),
                    vertices: g.vertex_positions.iter().map(|&p| v(p)).collect(),
                    indices: g.vertex_indices.clone(),
                    face_flags: g.material_info.iter().map(|m| m.flags).collect(),
                    face_materials: g.material_info.iter().map(|m| m.material_id).collect(),
                    nodes: g
                        .bsp_nodes
                        .iter()
                        .map(|n| wmo::BspNode {
                            flags: n.flags,
                            neg: n.neg_child as u16,
                            pos: n.pos_child as u16,
                            count: n.face_count,
                            start: n.face_start,
                            dist: n.plane_dist,
                        })
                        .collect(),
                    refs: g.bsp_faces.clone(),
                    portal_refs: benilla_formats::wmo_group_header(&gb)
                        .map_or((0, 0), |h| (h.portal_ref_start, h.portal_ref_count)),
                    liquid: g.liquid.as_ref().and_then(|l| {
                        GroupLiquid::new(
                            u32::from(raw.flags),
                            g.flags,
                            g.group_liquid,
                            [l.xverts as i32, l.yverts as i32],
                            [l.xtiles as i32, l.ytiles as i32],
                            [l.base[0], l.base[1]],
                            &l.heights,
                            l.tile_flags.clone(),
                        )
                    }),
                    digests: wmo::Digests::default(),
                })),
                _ => None,
            });
        }
        let model = Arc::new(wmo::Model {
            bounds: Bounds::new(v(raw.bounds[0]), v(raw.bounds[1])),
            group_bounds: root
                .group_infos()
                .iter()
                .map(|g| {
                    Bounds::new(
                        Vec3::new(g.bbox_min[0], g.bbox_min[1], g.bbox_min[2]),
                        Vec3::new(g.bbox_max[0], g.bbox_max[1], g.bbox_max[2]),
                    )
                })
                .collect(),
            group_flags: root.group_infos().iter().map(|g| g.flags).collect(),
            ground_types: root.material_ground_types(),
            blended: Vec::new(),
            portals: benilla_assets::movement::portals(root.portals()),
            loaded: true,
            groups,
        });
        def.prepare(model);
        let sets: Vec<(u32, u32)> = root
            .doodad_sets()
            .iter()
            .map(|s| (s.start, s.count))
            .collect();
        let modd: Vec<WmoDoodad> = root.doodads().to_vec();
        let mut made: HashMap<u16, Arc<Doodad>> = HashMap::new();
        for gi in 0..def.groups.len() {
            let index = def.groups[gi].index as usize;
            for &r in refs.get(index).into_iter().flatten() {
                let s = sets
                    .iter()
                    .position(|&(a, n)| u32::from(r) >= a && u32::from(r) < a + n);
                if s != Some(0) && s != Some(usize::from(p.doodad_set)) {
                    continue;
                }
                let Some(md) = modd.get(usize::from(r)) else {
                    continue;
                };
                let d = match made.get(&r) {
                    Some(d) => d.clone(),
                    None => {
                        let model = self.model(&md.model);
                        let at = Vec3::new(md.position[0], md.position[1], md.position[2]);
                        let d =
                            Arc::new(def.doodad(u32::from(r), at, md.orientation, md.scale, model));
                        made.insert(r, d.clone());
                        d
                    }
                };
                def.add_doodad(gi, d);
            }
        }
        def
    }

    fn load(&mut self, dir: &str, tile_x: u32, tile_y: u32) {
        let name = format!("World\\Maps\\{dir}\\{dir}_{tile_x}_{tile_y}.adt");
        if self.tiles.contains_key(&(tile_y, tile_x)) {
            return;
        }
        let Ok(bytes) = self.chain.read(&name) else {
            return;
        };
        let benilla_adt::ParsedAdt::Root(adt) =
            benilla_adt::parse_adt(&mut Cursor::new(&bytes[..])).expect("adt parse");
        let mut placed: Vec<Option<Arc<Doodad>>> = Vec::new();
        for p in &adt.doodad_placements {
            if let Some(d) = self.doodads.get(&p.unique_id) {
                placed.push(Some(d.clone()));
                continue;
            }
            let Some(name) = adt.models.get(p.name_id as usize) else {
                placed.push(None);
                continue;
            };
            let place = Placement {
                unique_id: p.unique_id,
                position: p.position,
                rotation: p.rotation,
                scale: p.scale,
            };
            let model = self.model(name);
            let d = Arc::new(Doodad::new(&place, 0, model));
            self.doodads.insert(p.unique_id, d.clone());
            placed.push(Some(d));
        }
        let mut chunks: Vec<Option<Chunk>> = (0..256).map(|_| None).collect();
        for m in &adt.mcnk_chunks {
            let h = &m.header;
            let Some(mcvt) = &m.heights else { continue };
            for &r in m.refs.iter().skip(h.doodad_refs as usize) {
                let Some(p) = adt.wmo_placements.get(r as usize) else {
                    continue;
                };
                if p.flags & 1 != 0 || !self.def_ids.insert(p.unique_id) {
                    continue;
                }
                let Some(n) = adt.wmos.get(p.name_id as usize) else {
                    continue;
                };
                let def = self.wmo_def(n, p);
                self.defs.push(Arc::new(def));
            }
            let mut heights = [0f32; 145];
            heights.copy_from_slice(&mcvt.heights[..145]);
            let mut chunk = Chunk {
                row: (tile_y * 16 + h.index_y) as i32,
                col: (tile_x * 16 + h.index_x) as i32,
                z: h.position[2],
                heights,
                holes: h.holes_low_res,
                impassable: h.impassable(),
                doodads: m.refs[..(h.doodad_refs as usize).min(m.refs.len())]
                    .iter()
                    .filter_map(|&r| placed.get(r as usize).cloned().flatten())
                    .collect(),
                objects: Vec::new(),
                liquids: Vec::new(),
            };
            // MCLQ blocks in slot order, their heights where the type's format has them, then the
            // MH2O instances in layer order.
            for b in &m.liquids {
                let kind = liq::mclq_kind(u32::from(b.slot), self.map_id);
                let has = self
                    .types
                    .get(kind)
                    .and_then(|r| r.vertex_format)
                    .is_some_and(|f| f.has_height());
                let hs: Vec<f32> = b
                    .vertices
                    .iter()
                    .map(|v| if has { v.height } else { 0.0 })
                    .collect();
                let l =
                    ChunkLiquid::mclq(&chunk, kind, &hs, b.tile_flags, b.min_height, b.max_height);
                chunk.liquids.push(l);
            }
            for i in adt.mh2o_instances(h.index_x, h.index_y) {
                let hs: Vec<f32> = (0..i.vertex_count()).map(|k| i.height_at(k)).collect();
                let l = ChunkLiquid::mh2o(
                    &chunk,
                    u32::from(i.liquid_type),
                    i.x_offset,
                    i.y_offset,
                    i.width,
                    i.height,
                    i.exists.clone(),
                    &hs,
                    i.min_height,
                    i.max_height,
                );
                chunk.liquids.push(l);
            }
            chunks[(h.index_y * 16 + h.index_x) as usize] = Some(chunk);
        }
        self.tiles.insert(
            (tile_y, tile_x),
            FileTile {
                chunks,
                mfbo: adt.flight_bounds,
            },
        );
    }
}

impl MapData for FileMap<'_> {
    fn wmo_only(&self) -> bool {
        false
    }
    fn tile(&self, row: u32, col: u32) -> Tile<'_> {
        match self.tiles.get(&(row, col)) {
            Some(t) => Tile::Loaded(t),
            None => Tile::Pending,
        }
    }
    fn map_objects(&self) -> &[Arc<PlacedWmo>] {
        &self.defs
    }
    fn liquid_type_flags(&self, id: u32) -> u32 {
        self.types.get(id).map_or(0, |r| r.flags)
    }
}

fn words(f: &Facet) -> [u32; 13] {
    let mut w = [0u32; 13];
    w[..4].copy_from_slice(&[f.plane.n.x, f.plane.n.y, f.plane.n.z, f.plane.d].map(f32::to_bits));
    for (j, v) in f.v.iter().enumerate() {
        w[4 + 3 * j..7 + 3 * j].copy_from_slice(&[v.x, v.y, v.z].map(f32::to_bits));
    }
    w
}

/// Every query kind the movement layer asks: the terrain, its doodads and objects, the unit the
/// client moves, a flight query, the WMO faces alone, and the liquids: those of a kept type, all,
/// both, and with the mover's kinds.
const FLAGS: [u32; 10] = [
    0x100,
    0x10_0111,
    0x8010_0111,
    0x10_0311,
    0xf0,
    0xf,
    0x1_0000,
    0x2_0000,
    0x3_0000,
    0x8013_0111,
];

#[test]
fn the_streamed_map_answers_the_facet_query_as_its_files_do() {
    let data = benilla_formats::wow_data_or_skip!();
    let chain = Chain::open(&data).expect("open the chain");
    let liquid = benilla_formats::TerrainLiquid::load(&chain).expect("liquid tables");
    // Goldshire and Dalaran: terrain, doodads, an inn and a city of WMOs. Then liquids: a
    // Teldrassil shore (MH2O water), Booty Bay (MH2O ocean), the Dalaran sewers (WMO water), the
    // Undercity canals (WMO slime) and Zangarmarsh (MCLQ).
    let spots: [(&str, u32, [f32; 3]); 7] = [
        ("Azeroth", 0, [-9464.0, 62.0, 55.9]),
        ("Northrend", 571, [5842.4, 595.6, 650.7]),
        ("Kalimdor", 1, [9761.0, 2361.0, 1313.8]),
        ("Azeroth", 0, [-14297.0, 530.0, 8.8]),
        ("Northrend", 571, [5843.0, 680.0, 609.9]),
        ("Azeroth", 0, [1633.0, 240.0, -66.0]),
        ("Expansion01", 530, [-183.0, 5483.0, 19.0]),
    ];
    let (mut queries, mut facets_total, mut wmo_facets, mut doodad_facets) = (0, 0, 0, 0);
    let (mut liquid_facets, mut kept_facets) = (0, 0);
    let mut by_spot = Vec::new();
    for (dir, map_id, at) in spots {
        assert_eq!(liquid.map_id(dir), map_id, "{dir}");
        let mut spot_liquid = 0;
        let reach = 50.0;
        let tile = |v: f32| ((f64::from(MAP_ORIGIN) - f64::from(v)) / TILE) as u32;
        let mut keys = Vec::new();
        for ty in tile(at[0] + reach)..=tile(at[0] - reach) {
            for tx in tile(at[1] + reach)..=tile(at[1] - reach) {
                keys.push((tx, ty));
            }
        }
        let mut chain_mut = Chain::open(&data).expect("open the chain");
        let mut app = AppModels {
            chain: &chain,
            m2: RefCell::default(),
            wmo: HashMap::new(),
        };
        let mut map = FacetMap::new(false, |_, _| true);
        map.set_liquid_types(Arc::new(liquid.types.clone()));
        let meshes: Vec<_> = keys
            .iter()
            .map(|&(tx, ty)| {
                benilla_formats::load_tile_mesh_with(&mut chain_mut, &liquid, dir, tx, ty)
                    .expect("tile")
            })
            .collect();
        for m in &meshes {
            for w in &m.wmos {
                app.load_wmo(&w.model);
            }
        }
        for (&(tx, ty), m) in keys.iter().zip(&meshes) {
            map.insert_tile(
                tx,
                ty,
                &m.chunks,
                &m.doodads,
                &m.wmos,
                m.flight_bounds,
                &app,
            );
        }
        let mut files = FileMap {
            chain: &chain,
            map_id,
            types: &liquid.types,
            tiles: HashMap::new(),
            models: HashMap::new(),
            doodads: HashMap::new(),
            defs: Vec::new(),
            def_ids: HashSet::new(),
        };
        for &(tx, ty) in &keys {
            files.load(dir, tx, ty);
        }
        assert_eq!(map.defs.len(), files.defs.len(), "{dir}: map objects");
        for dx in [-30.0, -10.0, 0.0, 10.0, 30.0] {
            for dy in [-30.0, -10.0, 0.0, 10.0, 30.0] {
                for dz in [-8.0, -1.0, 0.0, 3.0] {
                    for half in [Vec3::new(0.6, 0.6, 1.0), Vec3::new(6.0, 6.0, 6.0)] {
                        let c = Vec3::new(at[0] + dx, at[1] + dy, at[2] + dz);
                        let query = Bounds::new(
                            Vec3::new(c.x - half.x, c.y - half.y, c.z - half.z),
                            Vec3::new(c.x + half.x, c.y + half.y, c.z + half.z),
                        );
                        let body = Bounds::new(
                            Vec3::new(c.x - 0.3, c.y - 0.3, c.z),
                            Vec3::new(c.x + 0.3, c.y + 0.3, c.z + 2.0),
                        );
                        for flags in FLAGS {
                            let (mut ours, mut our_ids) = (Vec::new(), Vec::new());
                            let ok =
                                query_facets(&map, &body, &query, flags, &mut ours, &mut our_ids);
                            let (mut theirs, mut their_ids) = (Vec::new(), Vec::new());
                            let their_ok = query_facets(
                                &files,
                                &body,
                                &query,
                                flags,
                                &mut theirs,
                                &mut their_ids,
                            );
                            let a: Vec<_> = ours.iter().map(words).collect();
                            let b: Vec<_> = theirs.iter().map(words).collect();
                            assert!(
                                ok == their_ok && a == b && our_ids == their_ids,
                                "{dir} at {c:?} half {half:?} flags {flags:#x}: {} ({ok}) vs {} ({their_ok})",
                                a.len(),
                                b.len()
                            );
                            queries += 1;
                            facets_total += a.len();
                            if flags == 0xf0 {
                                wmo_facets += a.len();
                            }
                            if flags == 0xf {
                                doodad_facets += a.len();
                            }
                            if flags == 0x2_0000 {
                                liquid_facets += a.len();
                                spot_liquid += a.len();
                            }
                            if flags == 0x1_0000 {
                                kept_facets += a.len();
                            }
                        }
                    }
                }
            }
        }
        // Every doodad and WMO goes with the last tile holding it.
        for &(tx, ty) in &keys {
            map.remove_tile(tx, ty);
        }
        assert!(map.doodads.is_empty() && map.defs.is_empty() && map.def_refs.is_empty());
        by_spot.push(spot_liquid);
    }
    eprintln!(
        "{queries} queries agree: {facets_total} facets, {wmo_facets} WMO faces, {doodad_facets} doodad faces, {liquid_facets} liquid facets ({kept_facets} of a kept type), by spot {by_spot:?}"
    );
    assert!(
        wmo_facets > 0 && doodad_facets > 0,
        "the spots reach WMOs and doodads"
    );
    assert!(
        by_spot[2..].iter().all(|&n| n > 0),
        "every liquid spot answers liquid: {by_spot:?}"
    );
}

/// The map directory of a map id the probe visits.
fn map_dir(id: u32) -> &'static str {
    match id {
        0 => "Azeroth",
        1 => "Kalimdor",
        530 => "Expansion01",
        571 => "Northrend",
        _ => panic!("map {id} not named here"),
    }
}

fn bounds_from(hex: &str) -> Bounds {
    let v: Vec<f32> = hex
        .split(',')
        .map(|w| f32::from_bits(u32::from_str_radix(w, 16).expect("hex word")))
        .collect();
    Bounds::new(Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5]))
}

/// `WOW_FACET_REPLAY=<log>`: each answer a `WOW_FACET_PROBE` run logged equals the answer of the
/// map read from the install's files, its WMOs walked in the order the run walked them.
#[test]
#[ignore = "replays a WOW_FACET_PROBE log"]
fn a_probed_run_answers_as_its_files_do() {
    let Ok(log) = std::env::var("WOW_FACET_REPLAY") else {
        return;
    };
    let data = benilla_formats::wow_data_or_skip!();
    let chain = Chain::open(&data).expect("open the chain");
    let liquid = benilla_formats::TerrainLiquid::load(&chain).expect("liquid tables");
    let text = std::fs::read_to_string(&log).expect("read the log");
    let mut maps: HashMap<u32, FileMap> = HashMap::new();
    let (mut same, mut total) = (0, 0);
    let mut streaming = 0;
    for line in text.lines().filter(|l| l.starts_with("facets ")) {
        // An answer given while a tile it reaches was still loading is the streaming one.
        if line.contains(" pending=1 ") {
            streaming += 1;
            continue;
        }
        let field = |k: &str| {
            line.split(' ')
                .find_map(|f| f.strip_prefix(k))
                .unwrap_or_else(|| panic!("{k} in {line}"))
        };
        let id: u32 = field("map=").parse().expect("map");
        let query = bounds_from(field("q="));
        let body = bounds_from(field("b="));
        let flags =
            u32::from_str_radix(field("flags=").trim_start_matches("0x"), 16).expect("flags");
        let hash = u64::from_str_radix(field("hash="), 16).expect("hash");
        let order: Vec<u32> = field("defs=")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().expect("uid"))
            .collect();
        let dir = map_dir(id);
        let files = maps.entry(id).or_insert_with(|| FileMap {
            chain: &chain,
            map_id: id,
            types: &liquid.types,
            tiles: HashMap::new(),
            models: HashMap::new(),
            doodads: HashMap::new(),
            defs: Vec::new(),
            def_ids: HashSet::new(),
        });
        let tile = |v: f32| ((f64::from(MAP_ORIGIN) - f64::from(v)) / TILE) as u32;
        let (tx, ty) = (
            tile((query.min.y + query.max.y) * 0.5),
            tile((query.min.x + query.max.x) * 0.5),
        );
        for y in ty.saturating_sub(1)..=ty + 1 {
            for x in tx.saturating_sub(1)..=tx + 1 {
                files.load(dir, x, y);
            }
        }
        // The run's walk order; a WMO of a tile not read here is too far to answer.
        let all = std::mem::take(&mut files.defs);
        files.defs = order
            .iter()
            .filter_map(|uid| all.iter().find(|d| d.unique_id == *uid).cloned())
            .collect();
        let (mut out, mut ids) = (Vec::new(), Vec::new());
        let ok = query_facets(&*files, &body, &query, flags, &mut out, &mut ids);
        files.defs = all;
        total += 1;
        let ours = answer_hash(ok, &out, &ids);
        if ours == hash {
            same += 1;
        } else {
            eprintln!(
                "differs: {line}\n  files {} facets ({ok}) hash {ours:016x}",
                out.len()
            );
        }
    }
    eprintln!("{same}/{total} logged answers equal the files'; {streaming} given while streaming");
    assert!(total > 0 && same == total);
}

/// The ids a query answers with, other than the map's own (0).
fn object_ids(map: &FacetMap, query: Bounds, flags: u32) -> Vec<u64> {
    let (mut facets, mut ids) = (Vec::new(), Vec::new());
    query_facets(map, &query, &query, flags, &mut facets, &mut ids);
    let mut out: Vec<u64> = ids.into_iter().filter(|&id| id != 0).collect();
    out.dedup();
    out
}

#[test]
fn the_streamed_objects_link_and_answer_where_the_map_puts_them() {
    let data = benilla_formats::wow_data_or_skip!();
    let chain = Chain::open(&data).expect("open the chain");
    let liquid = benilla_formats::TerrainLiquid::load(&chain).expect("liquid tables");
    // The Undercity's tile.
    let spot = Vec3::new(1633.0, 240.0, -66.0);
    let tile = |v: f32| ((f64::from(MAP_ORIGIN) - f64::from(v)) / TILE) as u32;
    let (tx, ty) = (tile(spot.y), tile(spot.x));
    let mut chain_mut = Chain::open(&data).expect("open the chain");
    let mut app = AppModels {
        chain: &chain,
        m2: RefCell::default(),
        wmo: HashMap::new(),
    };
    let mesh = benilla_formats::load_tile_mesh_with(&mut chain_mut, &liquid, "Azeroth", tx, ty)
        .expect("tile");
    for w in &mesh.wmos {
        app.load_wmo(&w.model);
    }
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(
        tx,
        ty,
        &mesh.chunks,
        &mesh.doodads,
        &mesh.wmos,
        mesh.flight_bounds,
        &app,
    );
    // The centre of an outdoor group of the city.
    let at = map
        .defs
        .iter()
        .find_map(|d| {
            d.groups.iter().find_map(|g| {
                let b = g.bounds;
                let c = Vec3::new(
                    (b.min.x + b.max.x) / 2.0,
                    (b.min.y + b.max.y) / 2.0,
                    (b.min.z + b.max.z) / 2.0,
                );
                let point = Bounds::new(c, c);
                (!benilla_movement::link::outdoor_groups(d, &point).is_empty()).then_some(c)
            })
        })
        .expect("an outdoor group");
    // A model of the tile's own with faces to answer by.
    let model = mesh
        .doodads
        .iter()
        .map(|d| d.model.clone())
        .find(|m| app.m2(m).is_some_and(|h| !h.indices.is_empty()))
        .expect("a doodad with collision");
    let hull = app.m2(&model).expect("read");
    let place = |guid: u64, go_type: u32, offset: Vec3, solid: bool, doodad: bool| FacetObject {
        guid,
        model: model.clone(),
        position: [at.x + offset.x, at.y + offset.y, at.z + offset.z],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: 1.0,
        go_type,
        id: guid,
        solid,
        doodad,
        room: None,
    };
    let (lift, chest, door) = (
        0xf120_0000_0000_0001,
        0xf110_0000_0000_0002,
        0xf110_0000_0000_0003,
    );
    let objects = [
        place(lift, 11, Vec3::new(0.0, 0.0, 0.0), false, true),
        place(chest, 3, Vec3::new(6.0, 0.0, 0.0), true, false),
        place(door, 0, Vec3::new(-6.0, 0.0, 0.0), true, false),
    ];
    let lift_extent = {
        let o = &objects[0];
        let m = benilla_movement::object::object_matrix(at, o.rotation, o.scale);
        doodad::extent(&m, &hull.bounds, at)
    };
    let reached: Vec<(u32, Vec<usize>)> = map
        .defs
        .iter()
        .map(|d| {
            (
                d.unique_id,
                benilla_movement::link::outdoor_groups(d, &lift_extent),
            )
        })
        .filter(|(_, g)| !g.is_empty())
        .collect();
    let before: Vec<_> = map
        .defs
        .iter()
        .map(|d| d.groups.iter().map(|g| g.doodads.len()).collect::<Vec<_>>())
        .collect();
    let models = |name: &str| app.m2(name);
    map.set_objects(&objects, &models);

    // The lift's M2 is a doodad with its guid: at the tail of every outdoor group it reaches,
    // whose box grows round it, and answered by the id kinds only.
    assert!(!reached.is_empty(), "the lift reaches an outdoor group");
    for (uid, groups) in &reached {
        let def = map.defs.iter().find(|d| d.unique_id == *uid).expect("def");
        for &g in groups {
            let group = &def.groups[g];
            assert_eq!(
                group.doodads.last().map(|d| d.id),
                Some(lift),
                "def {uid} group {g}"
            );
            assert_eq!(
                group.bounds.union(&lift_extent),
                group.bounds,
                "def {uid} group {g}"
            );
        }
    }
    // Each object's model box where it stands.
    let center = |o: &FacetObject| {
        let d = Vec3::new(
            o.position[0] - at.x,
            o.position[1] - at.y,
            o.position[2] - at.z,
        );
        Bounds::new(
            Vec3::new(
                lift_extent.min.x + d.x,
                lift_extent.min.y + d.y,
                lift_extent.min.z + d.z,
            ),
            Vec3::new(
                lift_extent.max.x + d.x,
                lift_extent.max.y + d.y,
                lift_extent.max.z + d.z,
            ),
        )
    };
    let lifted = object_ids(&map, center(&objects[0]), 0x10_0000);
    assert!(lifted.contains(&lift), "{lifted:x?}");
    assert!(!object_ids(&map, center(&objects[0]), 0xf).contains(&lift));
    // A map entity answers through the object layer; a door not for kind 0x8000.
    assert!(object_ids(&map, center(&objects[1]), 0x10_0000).contains(&chest));
    assert!(object_ids(&map, center(&objects[2]), 0x10_0000).contains(&door));
    assert!(!object_ids(&map, center(&objects[2]), 0x10_8000).contains(&door));
    // An open door is not solid.
    let mut open = objects.clone();
    open[2].solid = false;
    map.set_objects(&open, &models);
    assert!(!object_ids(&map, center(&objects[2]), 0x10_0000).contains(&door));

    // An object whose cast hit a group links into that group first and into no chunk.
    let (uid, groups) = &reached[0];
    let def = map.defs.iter().find(|d| d.unique_id == *uid).expect("def");
    let hit = def.groups[groups[0]].index;
    let inside = 0xf110_0000_0000_0004;
    let mut with_inside = open.to_vec();
    with_inside.push(FacetObject {
        room: Some((*uid, hit)),
        ..place(inside, 3, Vec3::new(0.0, 0.0, 0.0), true, false)
    });
    map.set_objects(&with_inside, &models);
    let def = map.defs.iter().find(|d| d.unique_id == *uid).expect("def");
    assert_eq!(def.groups[groups[0]].objects[0].guid, inside);
    assert!(map
        .tiles
        .iter()
        .flatten()
        .flat_map(|t| t.chunks.iter().flatten())
        .all(|c| c.objects.iter().all(|e| e.guid != inside)));

    // Gone, every list is as the tile left it, the grown boxes kept.
    map.set_objects(&[], &models);
    let after: Vec<_> = map
        .defs
        .iter()
        .map(|d| d.groups.iter().map(|g| g.doodads.len()).collect::<Vec<_>>())
        .collect();
    assert_eq!(before, after);
    for o in &objects {
        assert!(object_ids(&map, center(o), 0x10_0000)
            .iter()
            .all(|&id| id != o.guid));
    }
    let chunk_objects: usize = map
        .tiles
        .iter()
        .flatten()
        .flat_map(|t| t.chunks.iter().flatten())
        .map(|c| c.objects.len())
        .sum();
    assert_eq!(chunk_objects, 0);
}

/// No model reads.
struct NoModels;

impl FacetModels for NoModels {
    fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
        None
    }
    fn wmo(&self, _: &str) -> Option<&WmoModel> {
        None
    }
}

/// A placed WMO group's sphere query (`0x7ae670`) returns the centre and radius together, looked
/// up once on the placement's def.
#[test]
fn a_placed_wmos_group_sphere_returns_its_centre_and_radius_together() {
    struct OneWmo(benilla_assets::WmoModel);
    impl FacetModels for OneWmo {
        fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
            None
        }
        fn wmo(&self, _: &str) -> Option<&WmoModel> {
            Some(&self.0)
        }
    }
    let bounds = Bounds::new(Vec3::new(10.0, -5.0, -3.0), Vec3::new(20.0, 5.0, 3.0));
    let movement = wmo::Model {
        bounds,
        group_bounds: vec![bounds],
        ..Default::default()
    };
    let models = OneWmo(benilla_assets::WmoModel {
        movement: Some(Arc::new(movement.clone())),
        ..Default::default()
    });
    let w = benilla_formats::WmoInstance {
        model: "world\\wmo\\none.wmo".into(),
        position: [0.0; 3],
        rotation: [0.0; 3],
        unique_id: 2,
        doodad_set: 0,
        name_set: 0,
        flags: 0,
        raw_position: [0.0; 3],
    };
    let mut map = FacetMap::new(true, |_, _| false);
    map.insert_global_wmo(&w, &models);
    let (center, radius) = map
        .wmo_group_sphere(super::GLOBAL_WMO_UID, 0)
        .expect("the group sphere");
    let place = wmo::Placement {
        unique_id: super::GLOBAL_WMO_UID,
        ..Default::default()
    };
    let mut def = PlacedWmo::new(&place, Vec3::default());
    def.prepare(Arc::new(movement));
    assert_eq!(
        (center, radius),
        def.group_sphere(0).expect("the def's group")
    );
    assert!(
        (radius * radius - 59.0).abs() < 1e-4,
        "half-diagonal of 10×10×6"
    );
}

/// A one-WMO map fails every query until its building is placed (`0x7a57c6` -> `0x7a59f7`), so a
/// unit created there does not fall through a floor not read yet; once placed it answers.
#[test]
fn a_one_wmo_map_fails_the_query_until_its_building_is_placed() {
    let ask = |map: &FacetMap| {
        let q = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0));
        let (mut f, mut i) = (Vec::new(), Vec::new());
        query_facets(map, &q, &q, 0x0010_0111, &mut f, &mut i)
    };
    let mut map = FacetMap::new(true, |_, _| false);
    assert!(!ask(&map), "the building is not placed");
    let w = benilla_formats::WmoInstance {
        model: "world\\wmo\\none.wmo".into(),
        position: [0.0; 3],
        rotation: [0.0; 3],
        unique_id: 1,
        doodad_set: 0,
        name_set: 0,
        flags: 0,
        raw_position: [0.0; 3],
    };
    map.insert_global_wmo(&w, &NoModels);
    assert!(ask(&map), "placed, the map answers");
    assert!(
        ask(&FacetMap::new(false, |_, _| false)),
        "a terrain map has no building to wait on"
    );
}

/// A WMO game object is a map object of its own (`0x783500` -> `0x7bf120`): Orgrim's Hammer's
/// faces answer the query with the ship's guid where it stands, and where it moves to
/// (`0x7b67b0`), never where it was; once it leaves the stream it answers nothing.
#[test]
fn a_wmo_game_object_answers_with_its_guid_where_it_stands() {
    use benilla_movement::object::object_matrix;
    let data = benilla_formats::wow_data_or_skip!();
    let chain = Chain::open(&data).expect("open the chain");
    let mut app = AppModels {
        chain: &chain,
        m2: RefCell::default(),
        wmo: HashMap::new(),
    };
    let model = "World\\wmo\\Northrend\\Buildings\\WinterOrc\\ND_HordeGunship.wmo";
    app.load_wmo(model);
    let root = app
        .wmo(model)
        .and_then(|m| m.movement.clone())
        .expect("the gunship reads");
    let b = root.bounds;
    // A column through the hull's middle, in model space.
    let (cx, cy) = ((b.min.x + b.max.x) * 0.5, (b.min.y + b.max.y) * 0.5);
    let column = |at: Vec3| {
        Bounds::new(
            Vec3::new(at.x + cx - 1.0, at.y + cy - 1.0, at.z + b.min.z - 1.0),
            Vec3::new(at.x + cx + 1.0, at.y + cy + 1.0, at.z + b.max.z + 1.0),
        )
    };
    const GUID: u64 = 0x1fc0_0000_0000_0014;
    let placed = |at: Vec3| super::FacetWmoObject {
        guid: GUID,
        part: 0,
        model: model.into(),
        matrix: object_matrix(at, [0.0, 0.0, 0.0, 1.0], 1.0),
        id: GUID,
        hidden: false,
        solid: true,
        moved: true,
    };
    let (here, there) = (
        Vec3::new(7400.0, 2100.0, 600.0),
        Vec3::new(7500.0, 2100.0, 610.0),
    );
    let mut map = FacetMap::new(false, |_, _| false);
    // Each write the ship makes gives the defs a revision none had, which the link casts' memo
    // keys on; a write that changes nothing keeps it.
    let mut seen = vec![map.wmo_defs_revision()];
    let mut written = |map: &FacetMap, what: &str| {
        let r = map.wmo_defs_revision();
        assert!(!seen.contains(&r), "{what}: revision {r} again");
        seen.push(r);
    };
    map.set_wmo_objects(&[placed(here)], &app);
    written(&map, "joins");
    assert!(map.holds_wmo_object(GUID));
    assert_eq!(object_ids(&map, column(here), wmo::WMO), vec![GUID]);
    assert!(object_ids(&map, column(there), wmo::WMO).is_empty());

    // A deck of its answers a unit in the room over it with its own terrain type, until the ship is
    // hidden.
    let floors = |map: &FacetMap| {
        let height = (b.max.z - b.min.z) as u32;
        let over = |z: u32| Vec3::new(here.x + cx, here.y + cy, here.z + b.min.z + z as f32);
        (0..height)
            .map(|z| benilla_movement::floor::under(map.wmo_defs(), over(z), None))
            .filter(|f| matches!(f, Floor::Wmo(Some(_))))
            .count()
    };
    assert!(floors(&map) > 0);
    let hidden = super::FacetWmoObject {
        hidden: true,
        ..placed(here)
    };
    map.set_wmo_objects(&[hidden], &app);
    written(&map, "hidden, its flags alone");
    assert_eq!(floors(&map), 0);
    // It still collides: that is another flag of the def.
    assert_eq!(object_ids(&map, column(here), wmo::WMO), vec![GUID]);
    map.set_wmo_objects(&[placed(here)], &app);
    written(&map, "shown");
    assert!(floors(&map) > 0, "shown again");
    let kept = map.wmo_defs_revision();
    map.set_wmo_objects(&[placed(here)], &app);
    map.move_wmo_object(GUID, placed(here).matrix, GUID, false);
    assert_eq!(map.wmo_defs_revision(), kept, "standing as it did");

    map.move_wmo_object(GUID, placed(there).matrix, GUID, false);
    written(&map, "moved");
    map.move_wmo_object(GUID, placed(there).matrix, GUID, true);
    written(&map, "hidden where it moved to");
    map.move_wmo_object(GUID, placed(there).matrix, GUID, false);
    written(&map, "shown where it moved to");
    assert_eq!(object_ids(&map, column(there), wmo::WMO), vec![GUID]);
    assert!(object_ids(&map, column(here), wmo::WMO).is_empty());
    // Moved in place, it is the def a ship placed there takes: every box and every doodad.
    let mut fresh = FacetMap::new(false, |_, _| false);
    fresh.set_wmo_objects(&[placed(there)], &app);
    assert_eq!(format!("{:?}", map.defs), format!("{:?}", fresh.defs));

    map.set_wmo_objects(&[], &app);
    written(&map, "leaves");
    assert!(!map.holds_wmo_object(GUID));
    assert!(object_ids(&map, column(there), wmo::WMO).is_empty());
}

/// A def that leaves the map's list leaves the ones behind it in their order, each still found by
/// its own unique id.
#[test]
fn a_def_that_leaves_keeps_the_others_found_by_id() {
    let mut map = FacetMap::new(false, |_, _| false);
    let def = |uid: u32, x: f32| {
        let at = Vec3::new(x, 0.0, 0.0);
        let mut def = PlacedWmo::new(
            &wmo::Placement {
                unique_id: uid,
                position: [0.0; 3],
                rotation: [0.0; 3],
                extents: [[0.0; 3]; 2],
            },
            at,
        );
        def.groups = vec![wmo::PlacedGroup {
            bounds: Bounds::new(at, at),
            ..Default::default()
        }];
        def
    };
    for (uid, x) in [(7, 1.0), (3, 2.0), (9, 3.0)] {
        map.push_def(def(uid, x));
    }
    map.remove_def(7);
    let x_of = |uid| map.wmo_group_box(uid, 0).map(|b| b.min.x);
    assert_eq!(
        (x_of(7), x_of(3), x_of(9)),
        (None, Some(2.0), Some(3.0)),
        "the two behind the gap answer for themselves"
    );
    let order: Vec<u32> = map.defs.iter().map(|d| d.unique_id).collect();
    assert_eq!(order, [3, 9]);
    assert!(map.wmo_group_box(3, 1).is_none(), "no such group");
}

/// One model for every name: a level floor of terrain type 4 at its origin, under an outdoor
/// group's box 9 yards high.
struct Floors(WmoModel);

impl FacetModels for Floors {
    fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
        None
    }
    fn wmo(&self, _: &str) -> Option<&WmoModel> {
        Some(&self.0)
    }
}

fn floors() -> Floors {
    let bounds = Bounds::new(Vec3::new(-9.0, -9.0, 0.0), Vec3::new(9.0, 9.0, 9.0));
    let group = wmo::Group {
        vertices: vec![
            Vec3::new(-9.0, -9.0, 0.0),
            Vec3::new(9.0, -9.0, 0.0),
            Vec3::new(9.0, 9.0, 0.0),
        ],
        indices: vec![0, 1, 2],
        face_flags: vec![0x20],
        face_materials: vec![0],
        nodes: vec![wmo::BspNode {
            flags: 4,
            neg: 0xffff,
            pos: 0xffff,
            count: 1,
            ..Default::default()
        }],
        refs: vec![0],
        ..Default::default()
    };
    Floors(WmoModel {
        movement: Some(Arc::new(wmo::Model {
            bounds,
            group_bounds: vec![bounds],
            group_flags: vec![0x8],
            ground_types: vec![4],
            blended: Vec::new(),
            portals: Default::default(),
            loaded: true,
            groups: vec![Some(Arc::new(group))],
        })),
        ..Default::default()
    })
}

/// The defs of one object are shown (`0x783a60`) and solid (`0x7801a0`) each on its own: the floor
/// ray meets a shown one and the body's query a solid one, whatever the other flag says. A def moved
/// after its creation answers the floor ray from inside its box alone.
#[test]
fn each_def_of_an_object_is_shown_and_solid_on_its_own() {
    use benilla_movement::object::object_matrix;
    const GUID: u64 = 0xf110_0000_0000_0001;
    let models = floors();
    // One def every 100 yards.
    let def = |part: u8, hidden: bool, solid: bool| super::FacetWmoObject {
        guid: GUID,
        part,
        model: "floor.wmo".into(),
        matrix: object_matrix(
            Vec3::new(f32::from(part) * 100.0, 0.0, 0.0),
            [0.0, 0.0, 0.0, 1.0],
            1.0,
        ),
        id: GUID,
        hidden,
        solid,
        moved: false,
    };
    let mut map = FacetMap::new(false, |_, _| false);
    let answers = |map: &FacetMap, part: u8, z: f32| {
        let at = Vec3::new(f32::from(part) * 100.0 + 2.0, 1.0, z);
        let around = Bounds::new(
            Vec3::new(at.x - 1.0, at.y - 1.0, -1.0),
            Vec3::new(at.x + 1.0, at.y + 1.0, 1.0),
        );
        let floor = benilla_movement::floor::under(map.wmo_defs(), at, None);
        let solid = !object_ids(map, around, wmo::WMO).is_empty();
        (floor == Floor::Wmo(Some(4)), solid)
    };
    let all = [(true, true), (true, false), (false, true), (false, false)];
    let list: Vec<_> = (0u8..)
        .zip(all)
        .map(|(part, (shown, solid))| def(part, !shown, solid))
        .collect();
    map.set_wmo_objects(&list, &models);
    for (part, want) in (0u8..).zip(all) {
        assert_eq!(answers(&map, part, 1.0), want, "part {part}");
        let model = map.wmo_object_box(GUID, part).expect("read");
        assert_eq!((model.min.z, model.max.z), (0.0, 9.0));
    }
    assert_eq!(map.wmo_object_box(GUID, 4), None, "not one of its defs");

    for (shown, solid) in all {
        map.place_wmo_object(&def(0, !shown, solid));
        assert_eq!(answers(&map, 0, 1.0), (shown, solid));
        assert_eq!(answers(&map, 1, 1.0), all[1], "the next one is as it was");
    }
    // One whose flags and place come with the list again, and one that is none of its defs.
    map.set_wmo_objects(&list, &models);
    assert_eq!(answers(&map, 0, 1.0), all[0]);
    map.place_wmo_object(&def(9, false, true));
    assert_eq!(map.defs.len(), 4);

    // From over its box, a placed def's floor answers and a moved one's does not.
    assert!(answers(&map, 0, 20.0).0);
    map.place_wmo_object(&super::FacetWmoObject {
        moved: true,
        ..def(0, false, true)
    });
    assert!(!answers(&map, 0, 20.0).0);
    assert!(answers(&map, 0, 1.0).0);

    // One def gone leaves the others.
    map.set_wmo_objects(&list[1..], &models);
    assert_eq!(answers(&map, 0, 1.0), (false, false));
    assert_eq!(answers(&map, 1, 1.0), all[1]);
}

/// An object links into a shown def alone, solid or not (`0x7c2c25`). Hiding or showing a def links
/// afresh the objects on it and no others (`0x783a60`), and the solid flag touches no link.
#[test]
fn an_object_links_into_shown_defs_alone() {
    use benilla_movement::object::object_matrix;
    const GUID: u64 = 0xf110_0000_0000_0001;
    let models = floors();
    // Both defs stand in one place.
    let def = |part: u8, shown: bool, solid: bool| super::FacetWmoObject {
        guid: GUID,
        part,
        model: "floor.wmo".into(),
        matrix: object_matrix(Vec3::default(), [0.0, 0.0, 0.0, 1.0], 1.0),
        id: GUID,
        hidden: !shown,
        solid,
        moved: false,
    };
    let chest = |x: f32| FacetObject {
        guid: 2,
        model: "chest.m2".into(),
        position: [x, 1.0, 1.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: 1.0,
        go_type: 3,
        id: 2,
        solid: true,
        doodad: false,
        room: None,
    };
    let on = |map: &FacetMap| [0, 1].map(|d| map.defs[d].groups[0].objects.len());
    let mut map = FacetMap::new(false, |_, _| false);
    map.set_wmo_objects(&[def(0, true, true), def(1, false, true)], &models);
    map.set_objects(&[chest(2.0)], &|_| None);
    assert_eq!(on(&map), [1, 0], "a hidden one takes none, though solid");
    map.place_wmo_object(&def(0, true, false));
    assert_eq!(on(&map), [1, 0], "not solid");
    map.place_wmo_object(&def(1, true, true));
    assert_eq!(on(&map), [1, 0], "one shown takes none that is not on it");
    map.place_wmo_object(&def(0, false, false));
    assert_eq!(on(&map), [0, 1], "one hidden gives its own to the other");
    map.set_objects(&[chest(3.0)], &|_| None);
    assert_eq!(on(&map), [0, 1], "moved");
    // An object with one def takes the same way when the client hides it.
    let at = def(0, true, true).matrix;
    map.move_wmo_object(GUID, at, GUID, false);
    map.set_objects(&[chest(4.0)], &|_| None);
    assert_eq!(on(&map), [1, 1], "in both once it moves");
    map.move_wmo_object(GUID, at, GUID, true);
    assert_eq!(on(&map), [0, 1]);
}

/// A destructible building's placement is the def of the damage state it shows, and keeps the place
/// its defs took together (`0x710be0`); any other object's new model takes the list's tail
/// (`0x7bf1a5`).
#[test]
fn a_buildings_placement_is_the_def_of_the_state_it_shows() {
    use crate::terrain_stream::Placements;
    use crate::wmo_portal::{place_wmo_objects, WmoObject, WmoPlacementId, WmoPlacementOrder};
    use benilla_assets::WmoModel;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    const GUID: u64 = 0xf110_0000_0000_0001;
    let state = |part: u8| super::FacetWmoObject {
        guid: GUID,
        part,
        model: "floor.wmo".into(),
        matrix: benilla_movement::object::object_matrix(
            benilla_movement::math::Vec3::default(),
            [0.0, 0.0, 0.0, 1.0],
            1.0,
        ),
        id: GUID,
        hidden: part != 0,
        solid: part == 0,
        moved: false,
    };
    let mut map = FacetMap::new(false, |_, _| false);
    map.set_wmo_objects(&[state(0), state(1)], &floors());
    let uids = [0, 1].map(|part| map.wmo_object_uid(GUID, part));
    assert!(uids[0].is_some() && uids[1].is_some() && uids[0] != uids[1]);

    let mut world = World::new();
    world.insert_resource(map);
    world.init_resource::<Placements>();
    world.init_resource::<Assets<WmoModel>>();
    let entity = world
        .spawn((Transform::default(), Visibility::default()))
        .id();
    let mut show = |state: Option<u8>| {
        let model = world
            .resource_mut::<Assets<WmoModel>>()
            .add(WmoModel::default());
        world.entity_mut(entity).insert(WmoObject {
            model,
            guid: GUID,
            state,
        });
        world.run_system_once(place_wmo_objects).unwrap();
        // Another object made since.
        world.resource_mut::<Placements>().take_placement_order();
        (
            world.get::<WmoPlacementId>(entity).map(|id| id.0),
            world.get::<WmoPlacementOrder>(entity).map(|o| o.0),
        )
    };
    let intact = show(Some(0));
    assert_eq!(intact.0, uids[0]);
    assert_eq!(show(Some(1)), (uids[1], intact.1));
    assert_ne!(show(None).1, intact.1);
}

/// A walk that ends at the first doodad below its class (`0x799b41`) comes to each one that no such
/// doodad is ahead of, however the levels were set.
#[test]
fn a_walk_comes_to_a_doodad_no_lower_one_is_ahead_of() {
    let mut seed = 12340u32;
    let mut roll = move |n: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % n
    };
    let mut levels = WalkLevels::new(vec![0; 40]);
    let check = |levels: &WalkLevels| {
        for i in 0..40 {
            for class in 0..6 {
                let walked = levels.own[..i].iter().all(|&l| usize::from(l) >= class);
                assert_eq!(levels.reaches(i, class), walked, "{i} at {class}");
            }
        }
    };
    check(&levels);
    for _ in 0..400 {
        levels.set(roll(40) as usize, roll(6) as u8);
        check(&levels);
    }
    check(&WalkLevels::new(levels.own.clone()));
}

/// The defs' revision names what they hold: each map's is its own, and any write, even one that
/// leaves them as they were, gives a new one that no list had before. The link casts' memo keys on
/// it (the link casts' per-frame memo).
#[test]
fn every_write_to_the_map_objects_gives_them_a_new_revision() {
    let (mut a, b) = (FacetMap::default(), FacetMap::default());
    let mut seen = vec![a.wmo_defs_revision(), b.wmo_defs_revision()];
    assert_ne!(seen[0], seen[1], "two maps");
    let def = |uid: u32| PlacedWmo {
        unique_id: uid,
        ..PlacedWmo::default()
    };
    a.mirror_defs(&[], vec![def(1), def(2)]);
    seen.push(a.wmo_defs_revision());
    a.mirror_defs(&[1], Vec::new());
    seen.push(a.wmo_defs_revision());
    a.mirror_defs(&[], Vec::new());
    assert_eq!(
        a.wmo_defs_revision(),
        seen[3],
        "no write, the same revision"
    );
    a.defs.edit();
    seen.push(a.wmo_defs_revision());
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), seen.len(), "{seen:?}");
}
