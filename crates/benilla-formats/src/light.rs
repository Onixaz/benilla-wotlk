//! The atmosphere from the lighting DBCs: fog, sun, ambient and sky colours from authored data.
//! `Light.dbc` gives a sphere per area and a `LightParams` id per weather slot; param `P` keys 18
//! `LightIntBand` and 6 `LightFloatBand` rows, row `b` at id `(P − 1)·per + b + 1`.

use std::collections::HashMap;

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{f32_at, parse, str_at, u32_at};
use crate::Chain;

mod atmosphere;
mod skybox;
mod tables;
mod zone_paths;
mod zones;

pub use atmosphere::Atmosphere;
use atmosphere::{
    FB_CLOUD_DENSITY, FB_FOG_END, FB_FOG_START_MULT, IB_AMBIENT, IB_CLOUD_GBASE, IB_CLOUD_SLOPE,
    IB_CLOUD_SUN, IB_DIFFUSE, IB_FOG_COLOR, IB_OCEAN_DEEP, IB_OCEAN_SHALLOW, IB_RIVER_DEEP,
    IB_RIVER_SHALLOW, IB_SKY0, IB_SUN_COLOR, LP_GLOW, LP_HIGHLIGHT, LP_OCEAN_DEEP_ALPHA,
    LP_OCEAN_SHALLOW_ALPHA, LP_SKYBOX, LP_WATER_DEEP_ALPHA, LP_WATER_SHALLOW_ALPHA,
};
pub use atmosphere::{ZERO_KEY_COLOR, ZERO_KEY_SCALAR};

/// The fog a light sample takes on `map` at `farclip` yards: the day-night update picks the mode
/// each frame (`0x7816f0`: mode 1 with pixel shaders, mode 0 below map 530), and the colour pass
/// applies it to every light it computes (`0x7ecd80`), before the blend.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogLaw {
    /// Mode 1: the fog end goes to the far clip and the curve takes [`fog_rate`].
    pub rate_law: bool,
    /// The far clip the rate law reads, the camera's validated `farclip`.
    pub farclip: f32,
}

impl FogLaw {
    /// The law on `map`: the rate law from map 530 (Outland, Northrend and their instances).
    pub fn for_map(map: u32, farclip: f32) -> Self {
        Self {
            rate_law: rate_law_map(map),
            farclip,
        }
    }

    /// `0x7ecd80`'s fog steps on one light: the end floored at 10 yd; under the rate law an end of
    /// at least 250/9 yd takes [`fog_rate`] of its own span and moves to the far clip, and a
    /// negative start fraction is held at 0. NaN fails both compares and stands, as there.
    pub fn apply(self, a: &mut Atmosphere) {
        if a.fog_end < 10.0 {
            a.fog_end = 10.0;
        }
        if !self.rate_law {
            return;
        }
        if a.fog_end >= 27.777_779 {
            a.fog_rate = fog_rate(a.fog_start_frac * a.fog_end, a.fog_end, self.farclip);
            a.fog_end = self.farclip;
        }
        if a.fog_start_frac < 0.0 {
            a.fog_start_frac = 0.0;
        }
    }
}

/// Whether `map` takes the rate law: the day-night update (`0x7816f0`) drops to mode 0 below map
/// id 530.
pub fn rate_law_map(map: u32) -> bool {
    map >= 530
}

/// The fog rate of a `start..end` span (`0x7ecd00`): 1.5 for a span of at least
/// `min(farclip, 700) − 200` yd, rising linearly to 7 as the span shrinks to nothing.
pub fn fog_rate(start: f32, end: f32, farclip: f32) -> f32 {
    let range = farclip.min(700.0) - 200.0;
    let span = end - start;
    if span <= range {
        (1.0 - span / range) * 5.5 + 1.5
    } else {
        1.5
    }
}

/// The far clip the colour-only debug dumps sample at; the fog law never reaches their output.
const DEBUG_FARCLIP: f32 = 777.0;
use skybox::{compact_pairs, merge_pair, seed_pairs, SkyboxPairs};
pub use skybox::{SkyboxDraw, SKYBOX_FLAG_COMBINE, SKYBOX_FLAG_SYNC_TIME};
use tables::{band_schema, load_bands, load_float_bands, sample_color, sample_float, Band, DAY};

const LIGHT: &str = "DBFilesClient\\Light.dbc";
const INT_BAND: &str = "DBFilesClient\\LightIntBand.dbc";
const FLOAT_BAND: &str = "DBFilesClient\\LightFloatBand.dbc";
const LIGHT_PARAMS: &str = "DBFilesClient\\LightParams.dbc";
const LIGHT_SKYBOX: &str = "DBFilesClient\\LightSkybox.dbc";

/// `Light.dbc` positions and radii are inches: yards × 36.
const POS_SCALE: f32 = 36.0;

/// `Light.dbc`'s eight param slots: 0 clear, 1 clear underwater, 2 storm, 3 storm underwater, then 4
/// (death) to 7, which the weather never picks: a `ScreenEffect.dbc` row's `LightParamsID` names any
/// of the eight as the override ([`LightCatalog::sample_blended_with`]).
const SLOTS: usize = 8;
const SLOT_CLEAR: usize = 0;
/// The eye in a liquid whose row has no `LightID`.
const SLOT_CLEAR_UNDERWATER: usize = 1;
const SLOT_STORM: usize = 2;
const SLOT_STORM_UNDERWATER: usize = 3;

/// What the camera eye is in. A liquid row with a `LightID` lights the eye with that row alone; every
/// other liquid takes the underwater slot (`0x7f32e0`, `0x7f33ad`). No depth darkening: 12340's
/// (`0x7f3350`) takes `min(depth, 0)` of a depth positive under water.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Submersion {
    /// Dry: the ordinary clear or storm slot.
    #[default]
    Dry,
    /// Under water or ocean.
    Water,
    /// Under magma.
    Magma,
    /// Under slime.
    Slime,
}

impl Submersion {
    /// Submerged in any liquid.
    pub fn any(self) -> bool {
        self != Submersion::Dry
    }

    /// Water or ocean, for the underwater ambience bed and the reverb; whether the reference swaps
    /// those for magma and slime too is untraced.
    pub fn is_water(self) -> bool {
        self == Submersion::Water
    }
}

/// The `LightParams` slot for the weather and submersion state: every liquid reaches the underwater
/// slots (`0x7f33ad`).
fn weather_slot(stormy: bool, underwater: bool) -> usize {
    match (stormy, underwater) {
        (false, false) => SLOT_CLEAR,
        (false, true) => SLOT_CLEAR_UNDERWATER,
        (true, false) => SLOT_STORM,
        (true, true) => SLOT_STORM_UNDERWATER,
    }
}

/// The zero-match fallback record, by `Light.dbc` ID. When no row matches the map, the light array
/// build writes record 1, the Azeroth global, into slot 0 with the count seeded at 1, so the
/// reference has nothing to blend. Deeprun Tram (369) is the one shipped map reachable in play that
/// needs it.
const FALLBACK_LIGHT_ID: u32 = 1;

struct Light {
    /// The `Light.dbc` ID column, not the row index: the zero-match fallback names a record by id.
    id: u32,
    map: u32,
    /// World coordinates in yards (see [`dbc_to_world`]); meaningless when `global`.
    pos: [f32; 3],
    falloff_start: f32,
    falloff_end: f32,
    /// The continent's `(0,0,0)` light: matches everywhere, lowest priority.
    global: bool,
    /// `LightParams` id per slot (`SLOT_*`); 0 = unset.
    params: [u32; SLOTS],
}

/// A `Light.dbc` position to world yards: the DBC stores inches in a mirrored, axis-swapped frame
/// (the light record's coordinate conversion), and 17066.666 is half the 34133⅓-yard map.
fn dbc_to_world(x: f32, y: f32, z: f32) -> [f32; 3] {
    const MAP_HALF: f32 = 17066.666;
    [
        MAP_HALF - z / POS_SCALE,
        MAP_HALF - x / POS_SCALE,
        y / POS_SCALE,
    ]
}

/// Parsed lighting tables; query with [`LightCatalog::sample`].
pub struct LightCatalog {
    lights: Vec<Light>,
    int_bands: HashMap<u32, Band<u32>>,
    float_bands: HashMap<u32, Band<f32>>,
    /// `LightParams` id → glow ([`LP_GLOW`]), the per-zone bloom composite weight.
    light_params_glow: HashMap<u32, f32>,
    /// `LightParams` id → `highlightSky` as 0.0/1.0, gating the dawn and dusk sky-dome warp.
    light_params_highlight: HashMap<u32, f32>,
    /// `LightParams` id → the four water-blend alphas, the swatch's depth-alpha endpoints.
    light_params_water_alpha: HashMap<u32, [f32; 4]>,
    /// `LightParams` id → `lightSkyboxID` ([`LP_SKYBOX`]), for its non-zero rows only.
    light_params_skybox: HashMap<u32, u32>,
    /// `LightSkybox.dbc` id → (model chain path, `Flags`), the path spelled as a WMO MOSB skybox is
    /// so one model never builds twice. The zone skies ([`Self::skybox_blend`]) and the override sky
    /// ([`Self::slot_skybox`]) both resolve through it.
    skyboxes: HashMap<u32, (String, u32)>,
}

pub(crate) fn light_int_band_schema() -> Schema {
    band_schema("LightIntBand", FieldType::UInt32)
}

pub(crate) fn light_float_band_schema() -> Schema {
    band_schema("LightFloatBand", FieldType::Float32)
}

/// `LightSkybox.dbc`: `ID`, the model path, and the `Flags` column 12340 closes the record with.
pub(crate) fn light_skybox_schema() -> Schema {
    let mut s = Schema::new("LightSkybox");
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new("Name", FieldType::String));
    s.add_field(SchemaField::new("Flags", FieldType::UInt32));
    s
}

pub(crate) fn light_schema() -> Schema {
    let mut s = Schema::new("Light");
    for (n, t) in [
        ("ID", FieldType::UInt32),
        ("continent", FieldType::UInt32),
        ("x", FieldType::Float32),
        ("y", FieldType::Float32),
        ("z", FieldType::Float32),
        ("falloffStart", FieldType::Float32),
        ("falloffEnd", FieldType::Float32),
    ] {
        s.add_field(SchemaField::new(n, t));
    }
    for i in 0..SLOTS {
        s.add_field(SchemaField::new(format!("param{i}"), FieldType::UInt32));
    }
    s
}

/// `LightParams.dbc`: 9 fields, 36-byte records, types per the client's reader (5875).
/// `cloudTypeID` (+0x0C) is 0 in every 5875 and 12340 record; the glow is +0x10, up to 1.0 in
/// 12340's 850 rows (0 on 47 of them), and the four water alphas follow it.
pub(crate) fn light_params_schema() -> Schema {
    let mut s = Schema::new("LightParams");
    for (n, t) in [
        ("ID", FieldType::UInt32),
        ("highlightSky", FieldType::UInt32),
        ("lightSkyboxID", FieldType::UInt32),
        ("cloudTypeID", FieldType::UInt32),
        ("glow", FieldType::Float32),
        ("waterShallowAlpha", FieldType::Float32),
        ("waterDeepAlpha", FieldType::Float32),
        ("oceanShallowAlpha", FieldType::Float32),
        ("oceanDeepAlpha", FieldType::Float32),
    ] {
        s.add_field(SchemaField::new(n, t));
    }
    s
}

/// An area light's strength: 1 within `start`, linear to 0 at `end` (which admits a sphere only at
/// `dist ≤ end`), so a sphere enters at 0 and the blend stays continuous.
fn blend_alpha(dist: f32, start: f32, end: f32) -> f32 {
    if dist >= end {
        0.0
    } else if dist <= start || end <= start {
        1.0
    } else {
        (end - dist) / (end - start)
    }
}

/// A server light override (`SMSG_OVERRIDE_LIGHT`) at its current fade: `Light.dbc` row `light`
/// takes row `override_id`'s params at `light`'s own position and falloff (`0x7f10a0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightOverride {
    pub light: u32,
    pub override_id: u32,
    /// The fade, `[0, 1]`, which caps the falloff weight (`0x7ee5d0`).
    pub fade: f32,
}

impl LightCatalog {
    /// Read the lighting DBCs off the patch chain.
    pub fn load(chain: &mut Chain) -> Result<Self> {
        let lights = {
            let bytes = chain
                .read_file(LIGHT)
                .with_context(|| format!("reading {LIGHT}"))?;
            let rs = parse(&bytes, light_schema(), "Light")?;
            let mut v = Vec::with_capacity(rs.records().len());
            for r in rs.records() {
                if let (Some(id), Some(map), Some(x), Some(y), Some(z), Some(start), Some(end)) = (
                    u32_at(r, 0),
                    u32_at(r, 1),
                    f32_at(r, 2),
                    f32_at(r, 3),
                    f32_at(r, 4),
                    f32_at(r, 5),
                    f32_at(r, 6),
                ) {
                    let mut params = [0u32; SLOTS];
                    for (i, p) in params.iter_mut().enumerate() {
                        *p = u32_at(r, 7 + i).unwrap_or(0);
                    }
                    // `(0,0,0)` marks the global; test it raw, since the transform moves it.
                    let global = x == 0.0 && y == 0.0 && z == 0.0;
                    v.push(Light {
                        id,
                        map,
                        pos: if global {
                            [0.0; 3]
                        } else {
                            dbc_to_world(x, y, z)
                        },
                        falloff_start: start / POS_SCALE,
                        falloff_end: end / POS_SCALE,
                        global,
                        params,
                    });
                }
            }
            v
        };
        let int_bands = load_bands(chain, INT_BAND, light_int_band_schema())?;
        let float_bands = load_float_bands(chain, FLOAT_BAND, light_float_band_schema())?;
        let (
            light_params_glow,
            light_params_highlight,
            light_params_water_alpha,
            light_params_skybox,
        ) = {
            let bytes = chain
                .read_file(LIGHT_PARAMS)
                .with_context(|| format!("reading {LIGHT_PARAMS}"))?;
            let rs = parse(&bytes, light_params_schema(), "LightParams")?;
            let mut glow = HashMap::with_capacity(rs.records().len());
            let mut highlight = HashMap::with_capacity(rs.records().len());
            let mut water_alpha = HashMap::with_capacity(rs.records().len());
            let mut skybox = HashMap::new();
            for r in rs.records() {
                let Some(id) = u32_at(r, 0) else { continue };
                if let Some(g) = f32_at(r, LP_GLOW) {
                    glow.insert(id, g);
                }
                if let Some(h) = u32_at(r, LP_HIGHLIGHT) {
                    highlight.insert(id, if h != 0 { 1.0 } else { 0.0 });
                }
                if let (Some(ws), Some(wd), Some(os), Some(od)) = (
                    f32_at(r, LP_WATER_SHALLOW_ALPHA),
                    f32_at(r, LP_WATER_DEEP_ALPHA),
                    f32_at(r, LP_OCEAN_SHALLOW_ALPHA),
                    f32_at(r, LP_OCEAN_DEEP_ALPHA),
                ) {
                    water_alpha.insert(id, [ws, wd, os, od]);
                }
                // 0 is no skybox; storing only the others makes a miss and a 0 the same answer.
                match u32_at(r, LP_SKYBOX) {
                    Some(0) | None => {}
                    Some(sky) => {
                        skybox.insert(id, sky);
                    }
                }
            }
            (glow, highlight, water_alpha, skybox)
        };
        let skyboxes = {
            let bytes = chain
                .read_file(LIGHT_SKYBOX)
                .with_context(|| format!("reading {LIGHT_SKYBOX}"))?;
            let rs = parse(&bytes, light_skybox_schema(), "LightSkybox")?;
            let mut m = HashMap::with_capacity(rs.records().len());
            for r in rs.records() {
                if let (Some(id), Some(path)) = (u32_at(r, 0), str_at(&rs, r, 1)) {
                    // An unnamed record is a null sky that still holds its list place (`0x7f30c0`).
                    let flags = u32_at(r, 2).unwrap_or(0);
                    let path = if path.is_empty() {
                        String::new()
                    } else {
                        crate::models::model_path(&path)
                    };
                    m.insert(id, (path, flags));
                }
            }
            m
        };
        Ok(LightCatalog {
            lights,
            int_bands,
            float_bands,
            light_params_glow,
            light_params_highlight,
            light_params_water_alpha,
            light_params_skybox,
            skyboxes,
        })
    }

    /// The atmosphere at `pos` (world yards) on `map` at `time` (half-minutes, 1440 = noon): the
    /// smallest sphere containing `pos`, else the map's global light, else record 1 on a map with
    /// no rows, else [`Atmosphere::DEFAULT`]. `stormy` picks the storm slot.
    pub fn sample(&self, map: u32, pos: [f32; 3], time: u32, stormy: bool) -> Atmosphere {
        let Some(light) = self.pick_light(map, pos) else {
            return Atmosphere::DEFAULT;
        };
        // An unset slot falls back to clear.
        let slot = if stormy { SLOT_STORM } else { SLOT_CLEAR };
        let param = match light.params[slot] {
            0 => light.params[SLOT_CLEAR],
            p => p,
        };
        if param < 1 {
            return Atmosphere::DEFAULT;
        }
        self.sample_param(param, time)
    }

    /// [`LightCatalog::sample`] at noon, clear weather.
    pub fn sample_noon(&self, map: u32, pos: [f32; 3]) -> Atmosphere {
        self.sample(map, pos, DAY / 2, false)
    }

    /// Debug: print the band rows of the clear `LightParams` covering `pos`, at `time`.
    pub fn debug_bands(&self, map: u32, pos: [f32; 3], time: u32) {
        let Some(light) = self.pick_light(map, pos) else {
            println!("(no light covers this position)");
            return;
        };
        let p = match light.params[SLOT_CLEAR] {
            0 => {
                println!("(no clear LightParams)");
                return;
            }
            x => x,
        };
        self.debug_param(p, time);
    }

    /// One `LightParams` id at a time of day. Band rows key by id, not ordinal: the ids run 1..499
    /// with 73 gaps.
    pub fn sample_params_id(&self, p: u32, time: u32) -> Option<Atmosphere> {
        (p >= 1 && self.has_param(p)).then(|| self.sample_param(p, time))
    }

    /// Debug: the band rows of a named `LightParams` id, such as the magma and slime rows 7 and 6
    /// that only reads.
    pub fn debug_param(&self, p: u32, time: u32) {
        if p < 1 {
            println!("(LightParams ids are 1-based)");
            return;
        }
        println!("LightParams {p} @ time {time} half-min — all int rows (sRGB 0..255):");
        for b in 0..18u32 {
            let key = (p - 1) * 18 + b + 1;
            match self
                .int_bands
                .get(&key)
                .and_then(|band| sample_color(band, time))
            {
                Some(c) => println!(
                    "  int[{b:2}] = [{:3}, {:3}, {:3}]",
                    (c[0] * 255.0) as u8,
                    (c[1] * 255.0) as u8,
                    (c[2] * 255.0) as u8
                ),
                None => println!("  int[{b:2}] = (unset)"),
            }
        }
        for b in 0..6u32 {
            let key = (p - 1) * 6 + b + 1;
            match self
                .float_bands
                .get(&key)
                .and_then(|band| sample_float(band, time))
            {
                Some(v) => println!("  float[{b}] = {v:.4}"),
                None => println!("  float[{b}] = (unset)"),
            }
        }
    }

    /// The light a slot override reads, the light array's first (`0x7f346c`): the map's global, else
    /// record 1 (`0x7ecb30`), never the sphere the eye is in.
    fn first_light(&self, map: u32) -> Option<&Light> {
        self.lights
            .iter()
            .find(|l| l.map == map && l.global)
            .or_else(|| self.light_by_id(FALLBACK_LIGHT_ID))
    }

    /// The params [`Self::first_light`] names in `slot`, with no clear-slot fallback (`0x7eb180` at
    /// `0x7f346f`): `None` past slot 7 (`0x7ecec0`), for an unset slot and for an id with no row.
    fn slot_param(&self, map: u32, slot: usize) -> Option<u32> {
        let p = *self.first_light(map)?.params.get(slot)?;
        self.has_param(p).then_some(p)
    }

    /// The sky a slot override draws over the blend's at full weight (`0x7f3522`-`0x7f3563`), `None`
    /// where the override is off or its params name no sky. In a liquid with a light of its own
    /// (`liquid_light`) there is no override (`0x7f3336` jumps past it).
    pub fn slot_skybox(&self, map: u32, slot: usize, liquid_light: u32) -> Option<SkyboxDraw> {
        if self.has_param(liquid_light) {
            return None;
        }
        let sky = self.light_params_skybox.get(&self.slot_param(map, slot)?)?;
        let (path, flags) = self.skyboxes.get(sky)?;
        (!path.is_empty()).then(|| SkyboxDraw {
            path: path.clone(),
            weight: 1.0,
            flags: *flags,
        })
    }

    /// A `Light.dbc` row by id, on any map.
    fn light_by_id(&self, id: u32) -> Option<&Light> {
        self.lights.iter().find(|l| l.id == id)
    }

    /// The zone lights at `pos` with their blend weights, in table order (`0x77eed0`, `0x7ee6b0`).
    fn zone_lights(&self, map: u32, pos: [f32; 3]) -> Vec<(&Light, f32)> {
        if !zones::USE_ZONE_LIGHTS {
            return Vec::new();
        }
        zones::zone_lights(map, pos, |id| self.light_by_id(id).is_some())
            .into_iter()
            .filter_map(|(id, dist)| {
                Some((self.light_by_id(id)?, zones::zone_weight(dist).min(1.0)))
            })
            .filter(|(_, w)| *w > 0.0)
            .collect()
    }

    /// A zone light's own row (falloff end under 3 yards), which `0x7f1360` skips as a sphere.
    fn zone_marker(l: &Light) -> bool {
        zones::USE_ZONE_LIGHTS && l.falloff_end < 3.0
    }

    /// The zone skies this frame, at most three in draw order: the global light's sky seeded at 1.0
    /// (`0x7ebff0`), then the zone lights, the area spheres farthest first and the server overrides
    /// folded in at their weights (`0x7f1360`, `0x7ed4c0`), compacted (`0x7f3230`). A liquid's
    /// `LightID` row gives its sky alone (`0x7f3331`); storm leaves the skies alone (`0x7ec220`);
    /// the slot override's sky is its own ([`Self::slot_skybox`]).
    pub fn skybox_blend(
        &self,
        map: u32,
        pos: [f32; 3],
        submersion: Submersion,
        overrides: &[LightOverride],
        liquid_light: u32,
    ) -> Vec<SkyboxDraw> {
        let sky_of = |param: u32| self.light_params_skybox.get(&param).copied().unwrap_or(0);
        let record = |id: u32| self.skyboxes.get(&id).cloned();
        if self.has_param(liquid_light) {
            return compact_pairs(&seed_pairs(sky_of(liquid_light)), record);
        }
        let slot = weather_slot(false, submersion.any());
        // The row's params for the slot, the clear slot standing in for an unset one (`0x7eb180`).
        let param_of = |l: &Light| -> Option<u32> {
            let p = match l.params[slot] {
                0 => l.params[SLOT_CLEAR],
                p => p,
            };
            (p >= 1).then_some(p)
        };
        // The base, as the atmosphere's: the global, else the zero-match record for a rowless map.
        // The seven maps with rows but no global start from the constructor's empty pairs.
        let map_has_no_light = !self.lights.iter().any(|l| l.map == map);
        let base = self
            .lights
            .iter()
            .find(|l| l.map == map && l.global)
            .or_else(|| {
                map_has_no_light
                    .then(|| self.light_by_id(FALLBACK_LIGHT_ID))
                    .flatten()
            })
            .and_then(param_of);
        let mut pairs = base.map_or_else(SkyboxPairs::default, |p| seed_pairs(sky_of(p)));

        let dist = |l: &Light| {
            (0..3)
                .map(|i| (l.pos[i] - pos[i]).powi(2))
                .sum::<f32>()
                .sqrt()
        };
        for (light, weight) in self.zone_lights(map, pos) {
            if let Some(p) = param_of(light) {
                merge_pair(&mut pairs, sky_of(p), weight);
            }
        }
        let mut locals: Vec<(f32, &Light)> = self
            .lights
            .iter()
            .filter(|l| l.map == map && !l.global && !Self::zone_marker(l))
            .filter_map(|l| {
                let d = dist(l);
                (d <= l.falloff_end).then_some((d, l))
            })
            .collect();
        locals.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (d, l) in locals {
            if let Some(p) = param_of(l) {
                merge_pair(
                    &mut pairs,
                    sky_of(p),
                    blend_alpha(d, l.falloff_start, l.falloff_end),
                );
            }
        }
        for o in overrides.iter().filter(|o| o.fade > 0.0) {
            let (Some(base), Some(with)) =
                (self.light_by_id(o.light), self.light_by_id(o.override_id))
            else {
                continue;
            };
            let d = dist(base);
            if d >= base.falloff_end {
                continue;
            }
            if let Some(p) = param_of(with) {
                let weight = blend_alpha(d, base.falloff_start, base.falloff_end).min(o.fade);
                merge_pair(&mut pairs, sky_of(p), weight);
            }
        }
        compact_pairs(&pairs, record)
    }

    /// The reference's area-light blend: from the map's global light, lerp toward each local
    /// sphere containing `pos` by its [`blend_alpha`], farthest first, each light under the map's
    /// [`FogLaw`] at `farclip`.
    #[allow(clippy::too_many_arguments)]
    pub fn sample_blended(
        &self,
        map: u32,
        pos: [f32; 3],
        time: u32,
        stormy: bool,
        submersion: Submersion,
        slot: Option<usize>,
        farclip: f32,
    ) -> Atmosphere {
        self.sample_blended_with(map, pos, time, stormy, submersion, slot, farclip, &[], 0)
    }

    /// [`Self::sample_blended`], then each server override in order (`0x7f1360`): inside its
    /// base light's sphere it blends by the falloff weight capped at its fade (`0x7ee5d0`). An id
    /// with no row adds nothing, as `0x7f10a0` makes no override for it. `liquid_light`, the eye
    /// liquid's `LightID`, replaces all of it (`0x7f3331`).
    ///
    /// `slot` is the screen effect's light slot (`0x7f345a`): the first light's params there
    /// ([`Self::slot_param`]) light the world alone, unblended, under the blend's own glow and water
    /// alphas (`0x7f34a9`-`0x7f34f4`); a slot the light leaves unset keeps the blend (`0x7f347b`).
    #[allow(clippy::too_many_arguments)]
    pub fn sample_blended_with(
        &self,
        map: u32,
        pos: [f32; 3],
        time: u32,
        stormy: bool,
        submersion: Submersion,
        slot: Option<usize>,
        farclip: f32,
        overrides: &[LightOverride],
        liquid_light: u32,
    ) -> Atmosphere {
        let law = FogLaw::for_map(map, farclip);
        // Every light the blend reads takes the fog law first, as the colour pass computes it.
        let lit = |p: u32| {
            let mut a = self.sample_param(p, time);
            law.apply(&mut a);
            a
        };
        // The liquid's row alone, over the areas, the storm, the overrides and the ghost slot
        // (`0x7f3336` jumps past them). An id with no row, on which 12340 reads null, blends as 0.
        if self.has_param(liquid_light) {
            return lit(liquid_light);
        }
        let over = slot.and_then(|s| self.slot_param(map, s));
        let slot = weather_slot(stormy, submersion.any());
        let atmo_of = |l: &Light| -> Option<Atmosphere> {
            // An unset slot falls back to clear.
            let param = match l.params[slot] {
                0 => l.params[SLOT_CLEAR],
                p => p,
            };
            (param >= 1).then(|| lit(param))
        };

        // The base: the map's global, else the zero-match record for a rowless map. The seven maps
        // with rows but no global (33/37/129/169/209/489/531) start from `DEFAULT`: the reference
        // leaves slot 0 unwritten there, and what it blends against is untraced.
        let map_has_no_light = !self.lights.iter().any(|l| l.map == map);
        let mut acc = self
            .lights
            .iter()
            .find(|l| l.map == map && l.global)
            .or_else(|| {
                map_has_no_light
                    .then(|| self.lights.iter().find(|l| l.id == FALLBACK_LIGHT_ID))
                    .flatten()
            })
            .and_then(atmo_of)
            .unwrap_or(Atmosphere::DEFAULT);

        // The zone lights first, in table order (`0x7f1360`, `0x7ee6b0`).
        for (light, weight) in self.zone_lights(map, pos) {
            if let Some(atmo) = atmo_of(light) {
                acc = acc.lerp(&atmo, weight);
            }
        }

        // Farthest first, so the nearest lands last: the reference drains a max-heap keyed on
        // distance, not weight, blending `(dst, row, w)` for every entry, a lone one too.
        let mut locals: Vec<(f32, &Light)> = self
            .lights
            .iter()
            .filter(|l| l.map == map && !l.global && !Self::zone_marker(l))
            .filter_map(|l| {
                let d = (0..3)
                    .map(|i| (l.pos[i] - pos[i]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                (d <= l.falloff_end).then_some((d, l))
            })
            .collect();
        locals.sort_by(|a, b| b.0.total_cmp(&a.0));

        for (dist, l) in locals {
            if let Some(atmo) = atmo_of(l) {
                acc = acc.lerp(&atmo, blend_alpha(dist, l.falloff_start, l.falloff_end));
            }
        }
        for o in overrides.iter().filter(|o| o.fade > 0.0) {
            let (Some(base), Some(with)) =
                (self.light_by_id(o.light), self.light_by_id(o.override_id))
            else {
                continue;
            };
            let d = (0..3)
                .map(|i| (base.pos[i] - pos[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            if d >= base.falloff_end {
                continue;
            }
            if let Some(atmo) = atmo_of(with) {
                let weight = blend_alpha(d, base.falloff_start, base.falloff_end).min(o.fade);
                acc = acc.lerp(&atmo, weight);
            }
        }
        match over {
            Some(p) => Atmosphere {
                glow: acc.glow,
                water_river_alpha: acc.water_river_alpha,
                water_ocean_alpha: acc.water_ocean_alpha,
                ..lit(p)
            },
            None => acc,
        }
    }

    /// Debug: the spheres near `pos`, nearest first (the blend applies them farthest first), then
    /// the blended result against the `pick_light` sample and the water swatch endpoints.
    pub fn debug_blend(&self, map: u32, pos: [f32; 3], time: u32) {
        let mut rows: Vec<(f32, f32, &Light)> = self
            .lights
            .iter()
            .filter(|l| l.map == map && !l.global)
            .map(|l| {
                let d = (0..3)
                    .map(|i| (l.pos[i] - pos[i]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                (d, blend_alpha(d, l.falloff_start, l.falloff_end), l)
            })
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));

        let c = |x: [f32; 3]| {
            format!(
                "[{:3} {:3} {:3}]",
                (x[0] * 255.0) as u8,
                (x[1] * 255.0) as u8,
                (x[2] * 255.0) as u8
            )
        };
        println!(
            "Lights on map {map} near [{:.0} {:.0} {:.0}] (nearest 8) — dist | start->end | alpha | amb / sun:",
            pos[0], pos[1], pos[2]
        );
        for (d, alpha, l) in rows.iter().take(8) {
            let a = if l.params[SLOT_CLEAR] >= 1 {
                self.sample_param(l.params[SLOT_CLEAR], time)
            } else {
                Atmosphere::DEFAULT
            };
            println!(
                "  id {:4} d={d:7.0} | {:6.0}->{:6.0} | a={alpha:.3} | amb {} sun {}",
                l.id,
                l.falloff_start,
                l.falloff_end,
                c(a.ambient),
                c(a.sun_diffuse)
            );
        }
        let global = self
            .lights
            .iter()
            .find(|l| l.map == map && l.global)
            .and_then(|l| {
                (l.params[SLOT_CLEAR] >= 1).then(|| self.sample_param(l.params[SLOT_CLEAR], time))
            });
        if let Some(g) = global {
            println!(
                "  GLOBAL (0,0,0) base      | amb {} sun {}",
                c(g.ambient),
                c(g.sun_diffuse)
            );
        }
        let picked = self.sample(map, pos, time, false);
        let blended =
            self.sample_blended(map, pos, time, false, Submersion::Dry, None, DEBUG_FARCLIP);
        println!(
            "  => pick_light : amb {} sun {}",
            c(picked.ambient),
            c(picked.sun_diffuse)
        );
        println!(
            "  => blended    : amb {} sun {}",
            c(blended.ambient),
            c(blended.sun_diffuse)
        );
        println!(
            "  => water river: shallow {} a={:.2}  deep {} a={:.2}",
            c(blended.water_river[0]),
            blended.water_river_alpha[0],
            c(blended.water_river[1]),
            blended.water_river_alpha[1],
        );
        println!(
            "  => water ocean: shallow {} a={:.2}  deep {} a={:.2}",
            c(blended.water_ocean[0]),
            blended.water_ocean_alpha[0],
            c(blended.water_ocean[1]),
            blended.water_ocean_alpha[1],
        );
    }

    /// Debug: per slot, the `LightParams` ids the picked sphere and the global name, and the light:
    /// the blend for the weather's four, the override for the rest.
    pub fn debug_slots(&self, map: u32, pos: [f32; 3], time: u32) {
        const NAMES: [&str; SLOTS] = [
            "clear",
            "clear-underwater",
            "storm",
            "storm-underwater",
            "death",
            "5",
            "6",
            "7",
        ];
        let c = |x: [f32; 3]| {
            format!(
                "[{:3} {:3} {:3}]",
                (x[0] * 255.0) as u8,
                (x[1] * 255.0) as u8,
                (x[2] * 255.0) as u8
            )
        };
        let picked = self.pick_light(map, pos);
        let global = self.lights.iter().find(|l| l.map == map && l.global);
        println!(
            "Light slots on map {map} at [{:.1} {:.1} {:.1}], time {time} half-min:",
            pos[0], pos[1], pos[2]
        );
        match picked {
            Some(l) if l.global => {
                println!("  picked sphere : (none local — the continent global)")
            }
            Some(l) => println!(
                "  picked sphere : local, falloff {:.0}->{:.0} yd, params {:?}",
                l.falloff_start, l.falloff_end, l.params
            ),
            None => println!("  picked sphere : (no light covers this position)"),
        }
        if let Some(g) = global {
            println!("  continent glob: params {:?}", g.params);
        }
        println!(
            "  {:<17} {:>6} {:>6} {:>9} {:>6}  {:<15} {:<15} {:<15}",
            "slot", "picked", "global", "fog_end", "frac", "fog_color", "ambient", "diffuse"
        );
        for (slot, name) in NAMES.iter().enumerate() {
            let show = |l: Option<&Light>| match l.map(|l| l.params[slot]) {
                None => "     -".to_string(),
                Some(0) => " unset".to_string(),
                Some(p) => format!("{p:>6}"),
            };
            let a = self.sample_blended(
                map,
                pos,
                time,
                slot == SLOT_STORM || slot == SLOT_STORM_UNDERWATER,
                if slot == SLOT_CLEAR_UNDERWATER || slot == SLOT_STORM_UNDERWATER {
                    Submersion::Water
                } else {
                    Submersion::Dry
                },
                (slot > SLOT_STORM_UNDERWATER).then_some(slot),
                DEBUG_FARCLIP,
            );
            println!(
                "  {name:<17} {} {} {:>9.1} {:>6.2}  {:<15} {:<15} {:<15}",
                show(picked),
                show(global),
                a.fog_end,
                a.fog_start_frac,
                c(a.fog_color),
                c(a.ambient),
                c(a.sun_diffuse)
            );
        }
    }

    fn pick_light(&self, map: u32, pos: [f32; 3]) -> Option<&Light> {
        let mut local: Option<&Light> = None;
        let mut global: Option<&Light> = None;
        let mut any = false;
        for l in self.lights.iter().filter(|l| l.map == map) {
            any = true;
            if l.global {
                global = Some(l);
                continue;
            }
            let d2 = (0..3).map(|i| (l.pos[i] - pos[i]).powi(2)).sum::<f32>();
            if d2 <= l.falloff_end * l.falloff_end
                && local.is_none_or(|b| l.falloff_end < b.falloff_end)
            {
                local = Some(l);
            }
        }
        // The same zero-match tail as `sample_blended` ([`FALLBACK_LIGHT_ID`]), so a map with no
        // rows resolves the same record on both paths.
        local.or(global).or_else(|| {
            (!any)
                .then(|| self.lights.iter().find(|l| l.id == FALLBACK_LIGHT_ID))
                .flatten()
        })
    }

    /// Whether `LightParams` `p` has band rows in this chain, 0 none; checks the fog-colour row,
    /// which every real record carries.
    pub fn has_param(&self, p: u32) -> bool {
        p >= 1
            && self
                .int_bands
                .contains_key(&((p - 1) * 18 + IB_FOG_COLOR + 1))
    }

    fn sample_param(&self, p: u32, t: u32) -> Atmosphere {
        let ib = |b: u32| self.int_bands.get(&((p - 1) * 18 + b + 1));
        let fb = |b: u32| self.float_bands.get(&((p - 1) * 6 + b + 1));
        // `d` serves only the record fields; a keyless band row takes the zero-key constant.
        let d = Atmosphere::DEFAULT;
        // Only the fog end is stored × 36. The reference scales it once at load (on rows with
        // `rowIndex % 6 == 0`); scaling the interpolated value here is the same. A 0 end (params 9
        // and 93) is floored at 10 yd by the fog law ([`FogLaw::apply`]).
        let fog_end = fb(FB_FOG_END)
            .and_then(|b| sample_float(b, t))
            .map(|v| v / POS_SCALE)
            .unwrap_or(ZERO_KEY_SCALAR);
        let fog_start_frac = fb(FB_FOG_START_MULT)
            .and_then(|b| sample_float(b, t))
            .unwrap_or(ZERO_KEY_SCALAR);
        let col = |idx: u32| {
            ib(idx)
                .and_then(|b| sample_color(b, t))
                .unwrap_or(ZERO_KEY_COLOR)
        };
        Atmosphere {
            fog_end,
            // Unclamped: negative under storm (Elwynn −0.5), the reference's near veil in rain.
            fog_start_frac,
            // The band load commits 1 (`0x7ebff0`); the rate law replaces it per light.
            fog_rate: 1.0,
            fog_color: col(IB_FOG_COLOR),
            sun_diffuse: col(IB_DIFFUSE),
            sun_color: col(IB_SUN_COLOR),
            ambient: col(IB_AMBIENT),
            sky: std::array::from_fn(|i| col(IB_SKY0 + i as u32)),
            // Water-tint rows, the swatch endpoints. An unkeyed row is black, as in the reference;
            // 53 clear-slot spheres on maps 0 and 1 leave one unkeyed.
            water_river: [col(IB_RIVER_SHALLOW), col(IB_RIVER_DEEP)],
            water_ocean: [col(IB_OCEAN_SHALLOW), col(IB_OCEAN_DEEP)],
            water_river_alpha: self
                .light_params_water_alpha
                .get(&p)
                .map(|a| [a[0], a[1]])
                .unwrap_or(d.water_river_alpha),
            water_ocean_alpha: self
                .light_params_water_alpha
                .get(&p)
                .map(|a| [a[2], a[3]])
                .unwrap_or(d.water_ocean_alpha),
            glow: self.light_params_glow.get(&p).copied().unwrap_or(d.glow),
            // Cloud density and the three cloud palette rows, gathered.
            cloud_density: fb(FB_CLOUD_DENSITY)
                .and_then(|b| sample_float(b, t))
                .unwrap_or(ZERO_KEY_SCALAR),
            cloud_colors: [col(IB_CLOUD_SUN), col(IB_CLOUD_SLOPE), col(IB_CLOUD_GBASE)],
            highlight_sky: self
                .light_params_highlight
                .get(&p)
                .copied()
                .unwrap_or(d.highlight_sky),
        }
    }
}

#[cfg(test)]
mod liquid_tests {
    use super::*;

    /// One global light with params 1..=5 by slot, and `LightParams` 9 as a liquid's row; each
    /// param's ambient is its own id.
    fn catalog() -> LightCatalog {
        let band = |p: u32, b: u32| ((p - 1) * 18 + b + 1, Band::flat(p));
        LightCatalog {
            lights: vec![Light {
                id: 1,
                map: 0,
                pos: [0.0; 3],
                falloff_start: 0.0,
                falloff_end: 0.0,
                global: true,
                params: [1, 2, 3, 4, 5, 0, 0, 0],
            }],
            int_bands: [1, 2, 3, 4, 5, 9]
                .into_iter()
                .flat_map(|p| [band(p, IB_AMBIENT), band(p, IB_FOG_COLOR)])
                .collect(),
            float_bands: HashMap::new(),
            light_params_glow: HashMap::new(),
            light_params_highlight: HashMap::new(),
            light_params_water_alpha: HashMap::new(),
            light_params_skybox: HashMap::new(),
            skyboxes: HashMap::new(),
        }
    }

    /// The `LightParams` id the eye is lit by.
    fn param(s: Submersion, stormy: bool, slot: Option<usize>, liquid_light: u32) -> u32 {
        let a = catalog().sample_blended_with(
            0,
            [0.0; 3],
            0,
            stormy,
            s,
            slot,
            777.0,
            &[],
            liquid_light,
        );
        (a.ambient[2] * 255.0).round() as u32
    }

    #[test]
    fn a_light_id_row_stands_alone() {
        for s in [Submersion::Water, Submersion::Magma, Submersion::Slime] {
            for (stormy, slot) in [(false, None), (true, None), (false, Some(4))] {
                assert_eq!(param(s, stormy, slot, 9), 9, "{s:?} {stormy} {slot:?}");
            }
        }
    }

    #[test]
    fn every_liquid_without_one_takes_the_underwater_slot() {
        for s in [Submersion::Water, Submersion::Magma, Submersion::Slime] {
            assert_eq!(param(s, false, None, 0), 2, "{s:?}");
            assert_eq!(param(s, true, None, 0), 4, "{s:?}");
            // An id with no `LightParams` row blends as none.
            assert_eq!(param(s, false, None, 77), 2, "{s:?}");
            // The slot override still lights it (`0x7f32e0`).
            assert_eq!(param(s, false, Some(4), 0), 5, "{s:?}");
        }
        assert_eq!(param(Submersion::Dry, false, None, 0), 1);
        assert_eq!(param(Submersion::Dry, true, None, 0), 3);
    }

    /// `0x7f3230`: the slot of the map's global light alone, over the area light the eye stands in;
    /// the blend stays where that light leaves the slot unset, and past slot 7.
    #[test]
    fn a_slot_override_is_the_global_lights_alone() {
        let mut cat = catalog();
        cat.lights[0].params[6] = 9;
        cat.lights.push(Light {
            id: 2,
            map: 0,
            pos: [0.0; 3],
            falloff_start: 10.0,
            falloff_end: 20.0,
            global: false,
            params: [2, 2, 2, 2, 2, 3, 2, 2],
        });
        cat.light_params_glow = HashMap::from([(2, 0.25), (5, 0.75), (9, 0.75)]);
        cat.light_params_water_alpha =
            HashMap::from([(2, [0.125, 0.25, 0.5, 0.75]), (5, [1.0; 4]), (9, [1.0; 4])]);
        let at = |slot| {
            let a = cat.sample_blended(0, [0.0; 3], 0, false, Submersion::Dry, slot, 777.0);
            assert_eq!(a.glow, 0.25, "{slot:?} keeps the blend's glow");
            assert_eq!(a.water_river_alpha, [0.125, 0.25], "{slot:?}");
            assert_eq!(a.water_ocean_alpha, [0.5, 0.75], "{slot:?}");
            (a.ambient[2] * 255.0).round() as u32
        };
        assert_eq!(at(None), 2, "the area light");
        assert_eq!(at(Some(4)), 5, "the global's death slot");
        assert_eq!(at(Some(6)), 9);
        assert_eq!(
            at(Some(5)),
            2,
            "unset on the global, though the area light sets it"
        );
        assert_eq!(at(Some(7)), 2, "unset");
        assert_eq!(at(Some(8)), 2, "past the slots");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbc_to_world_matches_wiki_convertdbtogamecoords() {
        // The `(0,0,0)` global sentinel maps to the map centre (the loader special-cases it).
        assert_eq!(dbc_to_world(0.0, 0.0, 0.0), [17066.666, 17066.666, 0.0]);

        // Light #51 at (-8480, 548, 81), through the inverse transform and back.
        let world = [-8480.4f32, 548.3, 80.9];
        let dbc = [
            (17066.666 - world[1]) * POS_SCALE,
            world[2] * POS_SCALE,
            (17066.666 - world[0]) * POS_SCALE,
        ];
        let back = dbc_to_world(dbc[0], dbc[1], dbc[2]);
        for i in 0..3 {
            assert!(
                (back[i] - world[i]).abs() < 0.1,
                "axis {i}: {} != {}",
                back[i],
                world[i]
            );
        }
    }

    #[test]
    fn glow_defaults_blends_and_quantises() {
        // The binary's "no active world light" glow.
        assert_eq!(Atmosphere::DEFAULT.glow, 0.5);
        // Duskwood's 0.50 against a 0.85 area.
        let a = Atmosphere {
            glow: 0.50,
            ..Atmosphere::DEFAULT
        };
        let b = Atmosphere {
            glow: 0.85,
            ..Atmosphere::DEFAULT
        };
        assert!((a.lerp(&b, 0.5).glow - 0.675).abs() < 1e-6);
        // floor(glow·255)/255: Elwynn's 0.65 gives the reference's 165/255 composite weight.
        let q = |g: f32| (g * 255.0).floor() / 255.0;
        assert!((q(0.65) - 165.0 / 255.0).abs() < 1e-6);
        assert!((q(0.50) - 127.0 / 255.0).abs() < 1e-6); // Duskwood → 0.498
    }
}

#[cfg(test)]
mod fog_law_tests {
    use super::*;

    fn atmo(end: f32, frac: f32) -> Atmosphere {
        Atmosphere {
            fog_end: end,
            fog_start_frac: frac,
            ..Atmosphere::DEFAULT
        }
    }

    /// `0x7ecd00`'s line: 7 at no span, 1.5 from `min(farclip, 700) − 200` yd on.
    #[test]
    fn the_rate_falls_from_seven_to_one_and_a_half_over_the_span() {
        assert_eq!(fog_rate(100.0, 100.0, 777.0), 7.0);
        assert_eq!(fog_rate(0.0, 500.0, 777.0), 1.5);
        assert_eq!(fog_rate(0.0, 900.0, 777.0), 1.5);
        assert!((fog_rate(75.0, 300.0, 1277.0) - (0.55 * 5.5 + 1.5)).abs() < 1e-5);
        // Below 700 yd the range follows the far clip: 177 − 200 is negative, so every span is 1.5.
        assert_eq!(fog_rate(0.0, 1.0, 177.0), 1.5);
        assert!((fog_rate(0.0, 150.0, 500.0) - (0.5 * 5.5 + 1.5)).abs() < 1e-5);
    }

    /// The old world keeps the sampled end and a linear curve; only the 10 yd floor applies.
    #[test]
    fn below_map_530_the_fog_stays_linear() {
        let law = FogLaw::for_map(1, 777.0);
        let mut a = atmo(300.0, -0.5);
        law.apply(&mut a);
        assert_eq!(
            (a.fog_end, a.fog_start_frac, a.fog_rate),
            (300.0, -0.5, 1.0)
        );
        let mut zero = atmo(0.0, 0.25);
        law.apply(&mut zero);
        assert_eq!(zero.fog_end, 10.0, "the end floor holds in both modes");
    }

    /// Outland: the end goes to the far clip, the rate comes off the zone's own span, and a
    /// negative start fraction is held at 0.
    #[test]
    fn from_map_530_the_end_moves_to_the_far_clip_and_the_curve_takes_the_rate() {
        let law = FogLaw::for_map(530, 1277.0);
        assert!(law.rate_law && FogLaw::for_map(571, 777.0).rate_law);
        let mut a = atmo(300.0, 0.25);
        law.apply(&mut a);
        assert_eq!(a.fog_end, 1277.0);
        assert_eq!(a.fog_start_frac, 0.25);
        assert_eq!(a.fog_rate, fog_rate(75.0, 300.0, 1277.0));
        // A negative fraction widens the span the rate reads, then is held at 0.
        let mut storm = atmo(300.0, -0.5);
        law.apply(&mut storm);
        assert_eq!(storm.fog_rate, fog_rate(-150.0, 300.0, 1277.0));
        assert_eq!(storm.fog_start_frac, 0.0);
        // Under 250/9 yd (magma's 27) the end and rate stand; the fraction is still held.
        let mut magma = atmo(27.0, -2.0);
        law.apply(&mut magma);
        assert_eq!(
            (magma.fog_end, magma.fog_rate, magma.fog_start_frac),
            (27.0, 1.0, 0.0)
        );
    }
}
