//! The HUD minimap renderer, the app half of the `<Minimap>` widget: [`emit_minimap`] fills the
//! widget's `QuadContent::Minimap` hole with the tiles around the player, masked to
//! `MinimapMask.blp`, and the player arrow on top; the widget's FrameXML children draw above.
//!
//! - Tiles: one 256² BLP per ADT tile (533.33 yd), `map<X>_<Y>.blp` resolved through
//!   `md5translate.trs` ([`benilla_formats::MinimapTranslate`]), indexed in ADT order.
//! - Zoom to radius: two zoom indices, picked by WMO containment, each persisted (`minimapZoom`,
//!   `minimapInsideZoom`); outdoors a chunk-count half-extent, indoors a radius in yards
//!   ([`benilla_ui::widget::minimap_view_radius`]).
//! - North up: screen up is world +X, screen left world +Y. With `rotateMinimap` the whole map,
//!   its blips and the ping turn clockwise by the followed object's facing so it points up
//!   (`0x581e80`), the player arrow stays still (`0x57bcc0`) and `MinimapCompassTexture` turns
//!   the other way (`0x57d5b0`).

pub(crate) mod blips;
mod composite;
mod interior;
/// The minimap ping, engine-owned and pinned to a world point.
mod ping;
pub(crate) use ping::MinimapPing;

use std::collections::HashMap;

use bevy::math::{Affine3A, Rect};
use bevy::prelude::*;

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::minimap_grid::group_axis_grid;
use benilla_assets::WmoModel;
use benilla_formats::{tile_to_world, world_to_tile, MinimapTranslate};

use interior::{interior_group_selection, wmo_minimap_mode, wmo_minimap_stem, WmoMinimapMode};

use benilla_ui::widget::MINIMAP_DEFAULT_ZOOM;

use crate::player::Player;
use crate::ui_pass::{UiQuad, UiQuadMask, UiQuads, UvRect};
use benilla_assets::MapCatalogRes;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::wmo_portal::{
    down_ray_seeds, standing_group, terrain_z_local, WmoPortalInstance, INTERIOR_PROBE_HEIGHT,
};
use benilla_world::world_map::CurrentMap;

/// Yards per ADT tile.
const TILE_YARDS: f32 = 533.333_3;

/// How far the map reaches, in yards (`0x7f3b90`); both branches of [`emit_minimap`] read it.
fn view_radius_yd(zoom: u8, inside_zoom: u8, inside: bool) -> f32 {
    benilla_ui::widget::minimap_view_radius(zoom, inside_zoom, inside)
}

/// The outer-edge bleed: a tile on its group grid's boundary grows 1 yd on that side, so groups
/// whose bboxes touch overlap by 2 yd (`0.5 + 0.5` per side).
const EDGE_BLEED_YD: f32 = 1.0;

/// The reference's half-texel UV inset as a quad scale: a tile of `extent` yd baked at
/// [`YD_PER_TEXEL`](benilla_assets::minimap_grid::YD_PER_TEXEL) is `W` texels wide, and mapping
/// texel centres to the quad's edges stretches it by `W / (W − 1)`.
fn texel_stretch(extent_yd: f32) -> f32 {
    let texels = extent_yd / benilla_assets::minimap_grid::YD_PER_TEXEL;
    if texels > 1.0 {
        texels / (texels - 1.0)
    } else {
        1.0
    }
}

/// The interior tile draw's alpha-test reference, the reference's `GL_GEQUAL` 224/255. Device blend
/// 1 (blending off) leaves it to `SetRenderState`'s cascade, a static table's 224 times the f32
/// reciprocal of 255: one ULP above 224/255, and fragments are compared against those exact bits.
pub(crate) const INTERIOR_TILE_ALPHA_REF: f32 = f32::from_bits(0x3F60_E0E2);

/// The day-night tint the reference modulates outdoor tiles by, from `color_a`, the Direct band
/// (`LightIntBand` 0), and `color_b`, the Ambient band (1):
///
/// ```text
///   L  = luma601(color_b)                # (r·77 + g·151 + b·28) >> 8, on 0..255 bytes
///   t  = min(L + 96, 255) / 256          # a +96 floor: even pitch-dark tints ~0.375 toward white
///   B' = lerp(color_b, white, t)
///   A' = lerp(color_a, B', 0.75) = 0.25·color_a + 0.75·B'
/// ```
///
/// Gamma-space in and out, handed to the UI quad as its vertex colour. Interior tiles draw white.
fn minimap_day_tint(ambient: [f32; 3], diffuse: [f32; 3]) -> [f32; 3] {
    let (color_a, color_b) = (diffuse, ambient);
    // Rec.601 luma: the weights sum to 256, so ×255/256 gives the byte the reference's `>> 8` does.
    let l_byte = 255.0 * (color_b[0] * 77.0 + color_b[1] * 151.0 + color_b[2] * 28.0) / 256.0;
    let t = (l_byte + 96.0).min(255.0) / 256.0;
    let mut out = [0.0_f32; 3];
    for c in 0..3 {
        let b_prime = color_b[c] + (1.0 - color_b[c]) * t; // lerp(color_b, white, t)
        out[c] = color_a[c] * 0.25 + b_prime * 0.75; // lerp(color_a, B', 0.75)
    }
    out
}

/// Stream a `md5translate.trs` hit off-thread as a minimap tile (`BlpVariant::MapTile`: gamma
/// bytes, no sRGB decode, as the reference's `GL_SKIP_DECODE_EXT` sampler; clamp, mip 0, linear).
/// Every consumer must decode after the filter or draw ~2× too bright: the outdoor quads set
/// [`UiQuad::gamma_texel`](crate::ui_pass::UiQuad::gamma_texel), and the interior composite's
/// alpha-test arm decodes itself.
fn load_tile(asset_server: &AssetServer) -> impl Fn(&str) -> Handle<Image> + '_ {
    move |hash: &str| {
        asset_server.load_with_settings(
            format!("mpq://textures/Minimap/{hash}"),
            |s: &mut benilla_assets::BlpLoaderSettings| {
                s.variant = benilla_assets::BlpVariant::MapTile;
            },
        )
    }
}

/// The synthetic slot's z, which tells it from a FrameXML one.
const PROBE_SLOT_Z: u64 = u64::MAX / 2;

/// `WOW_MM_PROBE`'s synthetic slot, which the dev build registers when the variable is set.
pub(crate) fn probe_widget_systems(app: &mut App) {
    app.add_systems(
        PostUpdate,
        // Ahead of the draw that reads it.
        probe_minimap_widget
            .in_set(crate::game_loop::RenderStep::UiBatches)
            .after(crate::ui_pass::OverlayClear)
            .before(draw_minimap),
    );
}

/// Under `WOW_MM_PROBE` alone, a synthetic minimap slot for a server-less capture
/// ([`crate::capture`]), which has no FrameXML to publish one: a top-right square at zoom 3.
/// It has no layer update either, so it keeps the body's facing as its own slot's facing.
fn probe_minimap_widget(
    mut widget: ResMut<MinimapWidget>,
    windows: Query<&Window>,
    player: Option<Res<Player>>,
    mut in_world: ResMut<MinimapInWorld>,
) {
    // No world entry runs server-less; the probe stands in for it (`0x5831c5`).
    in_world.0 = true;
    let facing = player.map_or(0.0, |p| p.facing().rem_euclid(std::f32::consts::TAU));
    if let Some(slot) = widget.0.as_mut() {
        if slot.z == PROBE_SLOT_Z {
            slot.facing = facing;
        }
        return;
    }
    let Ok(win) = windows.single() else { return };
    let side = (win.height() * 0.22).min(win.width() * 0.22);
    let margin = side * 0.15;
    let min = Vec2::new(win.width() - side - margin, margin);
    widget.0 = Some(MinimapSlot {
        rect: Rect::from_corners(min, min + Vec2::splat(side)),
        z: PROBE_SLOT_Z,
        alpha: 1.0,
        // The stock 40 units of the 140-unit widget (`Minimap.lua:11-12`).
        player_texture: Vec2::splat(side * 40.0 / 140.0),
        facing,
    });
}

/// This frame's `<Minimap>` slot, from `ui_script::extract::paint_script`; `None` when hidden.
#[derive(Resource, Default)]
pub(crate) struct MinimapWidget(pub(crate) Option<MinimapSlot>);

/// The minimap update's held state, which the world leave clears (`0x57fbd9` -> `0x7f4e50`,
/// `0x7f4eb9`).
#[derive(Resource, Default)]
pub(crate) struct MinimapIndoorAt {
    /// The point and map the indoor verdict was last taken at, that verdict (`0xd39454`,
    /// `0xd39458`, `0xaf4e48`), and the zoom index of its side as the update last saw it.
    held: Option<((f32, f32, u32), bool, u8)>,
    /// An interior tile still loading: bit 1 of `0xd3922c`, set by the indoor tile setup
    /// (`0x7f5f8a`-`0x7f5f95`), cleared once every tile has loaded (`0x7f60dd`, `0x7f610c`).
    tiles_pending: bool,
}

/// The update's head (`0x7f5ba0`): `(inside, ran)`. A moved x, y or map re-takes the verdict
/// (`found`, `0x7f5c0f`-`0x7f5c39`). On a still point the update still runs, holding the verdict,
/// when a zoom bit or the tile bit is set (`0x7f5bb1`; `SetZoom` sets the zoom bit, `0x7f3b0d`) or
/// the gossip point `expired` (`0x7f5bec`): `0x7f5c47` jumps past the verdict's writes
/// (`0x7f5d24`, `0x7f5fd9`). Otherwise nothing runs (`0x7f5c41`).
fn indoor_verdict(
    held: &mut MinimapIndoorAt,
    at: (f32, f32, u32),
    zoom: u8,
    inside_zoom: u8,
    expired: bool,
    found: impl FnOnce() -> bool,
) -> (bool, bool) {
    let side = |inside: bool| if inside { inside_zoom } else { zoom };
    match held.held {
        Some((last, inside, z)) if last == at => {
            let flagged = z != side(inside) || held.tiles_pending || expired;
            // The run's setup clears the zoom bit (`0x7f5f8a`, `0x7f5a54`).
            held.held = Some((at, inside, side(inside)));
            (inside, flagged)
        }
        _ => {
            let inside = found();
            held.held = Some((at, inside, side(inside)));
            (inside, true)
        }
    }
}

/// The minimap's indoor flag, which its draw writes ([`draw_minimap`], `0x7f5ba0`) and the zoom
/// verbs and the draw's radius read (`0x7f3b40`, `0x7f3b90`): one flag for both.
#[derive(Resource, Default, PartialEq)]
pub(crate) struct MinimapInside(pub(crate) bool);

/// The persisted zoom, CVars `minimapZoom` and `minimapInsideZoom` (default `"3"`): each world
/// entry copies them into [`MinimapLiveZoom`] (`0x7f6957`-`0x7f696f`), and `Minimap:SetZoom` writes
/// the mode's CVar with its live index (`0x7f3b2d`).
#[derive(Resource)]
pub(crate) struct MinimapZoom {
    /// `minimapZoom`, the outdoor index.
    pub(crate) outdoor: u8,
    /// `minimapInsideZoom`, the indoor index, persisted apart from the outdoor level.
    pub(crate) inside: u8,
}

/// The minimap's live zoom indices `[outdoor, indoor]`, statics outside any UI (`0xaf4e4c`,
/// `0xaf4e50`, 3 in `.data`): written only by `Minimap:SetZoom` (`0x7f3b09`) and the world entry
/// (`0x7f695f`, `0x7f696f`), so a `ReloadUI` keeps them and the draw reads them (`0x7f3b90`).
#[derive(Resource, Clone, Copy, PartialEq, Debug)]
pub(crate) struct MinimapLiveZoom(pub(crate) [u8; 2]);

impl Default for MinimapLiveZoom {
    fn default() -> Self {
        Self([MINIMAP_DEFAULT_ZOOM; 2])
    }
}

/// `rotateMinimap` (`[0xbd093c]`, default "0"): the Display panel's Rotate Minimap.
#[derive(Resource, Default)]
pub(crate) struct MinimapRotate(pub(crate) bool);

impl MinimapRotate {
    /// The clockwise screen turn for a player facing `facing`: zero while north is up.
    pub(crate) fn turn(&self, facing: f32) -> f32 {
        if self.0 {
            facing
        } else {
            0.0
        }
    }
}

/// The zoom CVars' change mirror (both register with no callback, `0x51dd07`, `0x51dd2c`): each
/// lands on its own field for the next world entry to copy; `rotateMinimap` is a flag.
pub(crate) fn on_cvar(
    ev: On<crate::cvars::CvarChanged>,
    mut zoom: ResMut<MinimapZoom>,
    mut rotate: ResMut<MinimapRotate>,
) {
    match ev.key().as_str() {
        "minimapzoom" => zoom.outdoor = zoom_index(ev.num()),
        "minimapinsidezoom" => zoom.inside = zoom_index(ev.num()),
        "rotateminimap" => rotate.0 = ev.flag(),
        _ => {}
    }
}

/// A y-down screen offset turned clockwise by `turn` radians.
pub(crate) fn turn_offset(v: Vec2, turn: f32) -> Vec2 {
    if turn == 0.0 {
        return v;
    }
    let (s, c) = turn.sin_cos();
    Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c)
}

/// A stored zoom level to an index: its int, clamped as `SetZoom` clamps (`0x7f3afb`, unsigned
/// against 5), where 12340's entry copies it raw (docs/DEVIATIONS.md, "Bugs in 12340").
fn zoom_index(v: f32) -> u8 {
    (v as i32 as u32).min(u32::from(benilla_ui::widget::MINIMAP_ZOOM_LEVELS - 1)) as u8
}

impl Default for MinimapZoom {
    fn default() -> Self {
        Self {
            outdoor: MINIMAP_DEFAULT_ZOOM,
            inside: MINIMAP_DEFAULT_ZOOM,
        }
    }
}

/// One extracted Minimap widget: its rect (y-down logical px), paint key and live state.
#[derive(PartialEq)]
pub(crate) struct MinimapSlot {
    pub(crate) rect: Rect,
    pub(crate) z: u64,
    pub(crate) alpha: f32,
    /// The player texture's size in pixels, from `Minimap:SetPlayerTextureWidth/Height`.
    pub(crate) player_texture: Vec2,
    /// The facing of what the camera follows, as the layer update stored it (`0x57bcc0`): the
    /// map, its blips and the player arrow turn by it (`0x5820e5`, `0x57bcc0`).
    pub(crate) facing: f32,
}

/// The loaded minimap fixtures; absent, the map draws nothing and its XML children still render.
#[derive(Resource)]
struct MinimapAssets {
    translate: MinimapTranslate,
    arrow: Option<Handle<Image>>,
    /// The POI atlas (`Interface\Minimap\POIIcons`): the landmark icons and the corpse skull.
    poi: Option<blips::PoiAtlas>,
    /// The four rim-arrow arts: the reference's one `minimapArrowModel`
    /// (`Rotating-MinimapArrow.mdx`) shows exactly one of these layers per blip source's looping
    /// sequence, so one flat sprite each draws the same ([`blips::RimArrow`]).
    rim_arrows: blips::RimArrowArt,
    /// The object-blip atlas (`Interface\Minimap\ObjectIcons`, 8×2 cells of 32 px), or the one
    /// `SetBlipTexture` named, cut into the same 8×2 cells whatever its size: 12340 keeps one
    /// atlas (`0xbeba38`) and never reads its size. A set atlas that failed to load is the mask's
    /// solid green.
    object_icons: Option<Handle<Image>>,
    /// The stock atlas, which the game init restores (`0x5832f0`, stored at `0x5833c9`).
    stock_object_icons: Option<Handle<Image>>,
    /// The group blips' class atlas (`Interface\Minimap\PartyRaidBlips`, 8×4 cells).
    party_blips: Option<Handle<Image>>,
    /// The seven vehicle icons, in blip-list order ([`blips::VEHICLE_ICONS`]).
    vehicle_icons: [Option<Handle<Image>>; 7],
    /// `SpellShapeshiftForm.dbc`, the tracking dots' creature-type override (a cat-form druid is a
    /// Beast).
    forms: Option<HashMap<u32, benilla_formats::ShapeshiftForm>>,
}

impl MinimapAssets {
    /// Store the object-blip atlas `SetBlipTexture`'s create gave (`0x4b9760`): `loaded`, or the
    /// solid green a failed load creates (`0x4b98de`), the same as the mask's, whose every cell
    /// draws a blip as a green square.
    fn set_object_icons(&mut self, loaded: Option<Handle<Image>>, mask: &MinimapMask) {
        self.object_icons = Some(loaded.unwrap_or_else(|| mask.solid.clone()));
    }
}

/// The disc's mask (`0xbeba30`), which the game init creates, `SetMaskTexture` replaces and the
/// game shutdown closes.
#[derive(Resource)]
struct MinimapMask {
    /// The mask the draw clips to; `None` draws no map (`0x581e89`).
    current: Option<Handle<Image>>,
    /// The solid texture a failed load creates instead (`0x4b98de`), opaque green (`0xac3354`), so
    /// it masks nothing.
    solid: Handle<Image>,
}

impl MinimapMask {
    /// The mask's texture create (`0x4b9760`), `load` reading the art: an empty name creates
    /// nothing and reports nothing; a name that does not load gives the solid texture and reports
    /// the failure (`0x4b98d2`). The result is stored whatever it is; false when the load failed.
    fn create(&mut self, path: &str, load: impl FnOnce(&str) -> Option<Handle<Image>>) -> bool {
        if path.is_empty() {
            self.current = None;
            return true;
        }
        let loaded = load(path);
        let ok = loaded.is_some();
        self.current = Some(loaded.unwrap_or_else(|| self.solid.clone()));
        ok
    }
}

/// Tile handles by ADT index for one [`CurrentMap`], `None` for a tile with no art (open ocean);
/// the interior half by `(group, col, row)` for the building whose tile stem is resident. The
/// world leave closes them all (`0x57fbf0`-`0x57fc2a`), so after the next entry the tiles load
/// afresh and the map shows blank until they land (`0x7f60dd`).
#[derive(Resource, Default)]
struct MinimapTileCache {
    map_id: Option<u32>,
    tiles: HashMap<(u32, u32), Option<Handle<Image>>>,
    interior_stem: Option<String>,
    interior: HashMap<(usize, u32, u32), Option<Handle<Image>>>,
}

/// Load the translate catalog and the minimap art once the patch chain is open.
fn setup_minimap(
    mut commands: Commands,
    world_assets: Option<ResMut<WorldAssets>>,
    mut images: ResMut<Assets<Image>>,
) {
    let Some(mut assets) = world_assets else {
        return;
    };
    let translate = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_minimap_translate(&mut chain)
    };
    match translate {
        Ok(translate) => {
            info!("minimap: md5translate.trs — {} tiles", translate.len());
            let mut mask = MinimapMask {
                current: None,
                solid: images.add(benilla_assets::mask_image(1, 1, SOLID_MASK_RGBA.to_vec())),
            };
            let loaded = mask.create(DEFAULT_MASK, |p| assets.mask_texture(p, &mut images));
            let arrow = assets.sprite_texture(blips::PLAYER_ARROW_TEXTURE, &mut images);
            // `0x5832f0` cuts the cells from the texture's own width, 256 when it cannot say.
            let poi = assets
                .sprite_texture("Interface\\Minimap\\POIIcons", &mut images)
                .map(|tex| blips::PoiAtlas {
                    width: images.get(&tex).map_or(256, |i| i.width()),
                    tex,
                });
            let mut rim_arrows = blips::RimArrowArt::default();
            for kind in blips::RimArrow::ALL {
                rim_arrows.set(kind, assets.sprite_texture(kind.texture(), &mut images));
            }
            let object_icons =
                assets.sprite_texture("Interface\\Minimap\\ObjectIcons", &mut images);
            let party_blips =
                assets.sprite_texture("Interface\\Minimap\\PartyRaidBlips", &mut images);
            let vehicle_icons = blips::VEHICLE_ICONS.map(|p| assets.sprite_texture(p, &mut images));
            if !loaded {
                warn!("minimap: MinimapMask.blp missing — the map will draw square");
            }
            let forms = {
                let mut chain = assets.chain.lock_recover();
                match benilla_formats::load_shapeshift_forms(&mut chain) {
                    Ok(f) => Some(f),
                    Err(e) => {
                        warn!("minimap: SpellShapeshiftForm.dbc failed — no shapeshift creature-type override: {e:#}");
                        None
                    }
                }
            };
            commands.insert_resource(MinimapAssets {
                translate,
                arrow,
                poi,
                rim_arrows,
                stock_object_icons: object_icons.clone(),
                object_icons,
                party_blips,
                vehicle_icons,
                forms,
            });
            commands.insert_resource(mask);
        }
        Err(e) => error!("minimap: md5translate.trs failed, minimap disabled: {e:#}"),
    }
}

/// The standing-group cast's lift over the feet, for float safety, as the zone tracker casts.
const STANDING_PROBE_LIFT: f32 = 0.1;

/// Which WMO tiles a [`minimap_interior`] verdict draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WmoTiles {
    /// The building's whole-WMO set over its root box.
    Whole,
    /// The portal flood from `seed`.
    Flood { seed: usize, inside: bool },
}

/// The minimap's one containment verdict: the placement, model, tile stem and tile set of the WMO
/// the draw's point `at` stands in, or `None` for terrain. There the reference draws the building's own tiles
/// and no terrain, and the same flag picks the zoom index.
///
/// The standing group is the one owning the nearest face under the feet, terrain raced
/// ([`standing_group`]); inside means it lacks MOGP `0x8`, the light node's `[node+0x90]` bit.
/// Its `WMOAreaTable` rows decide the rest ([`wmo_minimap_mode`]). An inside flood seeds from the
/// render down-ray's group ([`down_ray_seeds`]) where it finds one.
fn minimap_interior<'a>(
    player: &Player,
    at: Vec3,
    instances: &Query<&WmoPortalInstance>,
    wmos: &'a Assets<WmoModel>,
    world: &benilla_world::world_point::WorldPoint,
    asset_server: &AssetServer,
) -> Option<(Affine3A, &'a WmoModel, String, WmoTiles)> {
    if !player.active || player.detached {
        return None;
    }
    let feet = at + Vec3::Y * STANDING_PROBE_LIFT;
    let eye = at + Vec3::Y * INTERIOR_PROBE_HEIGHT;
    // The down-ray races the terrain, as the zone tracker does: grass above a mine is not in it.
    let terrain = world.terrain_height_under(eye);
    instances.iter().find_map(|inst| {
        let model = wmos.get(&inst.handle)?;
        if model.wmo_id == 0 {
            return None;
        }
        let local_from_world = inst.world_from_local.inverse();
        let feet_local = bevy_to_wow(local_from_world.transform_point3(feet));
        // No face of a building whose collision box misses the column can own it.
        let (lo, hi) = model.collision_bounds?;
        if feet_local[0] < lo[0]
            || feet_local[0] > hi[0]
            || feet_local[1] < lo[1]
            || feet_local[1] > hi[1]
        {
            return None;
        }
        let terrain_local = terrain.map(|z| terrain_z_local(&local_from_world, feet, z));
        let group = standing_group(model, feet_local, terrain_local)?;
        let flags = model.group_nav.get(group)?.flags;
        let (root_row, group_row) = world.wmo_area_flags(
            model.wmo_id,
            u32::from(inst.name_set),
            model.group_nav[group].area_table_id,
        );
        let inside = flags & interior::GROUP_EXTERIOR == 0;
        let tiles =
            match wmo_minimap_mode(root_row.unwrap_or(0), group_row.unwrap_or(0), flags, inside)? {
                WmoMinimapMode::Whole => WmoTiles::Whole,
                WmoMinimapMode::Flood { inside: true } => {
                    let eye_local = bevy_to_wow(local_from_world.transform_point3(eye));
                    let eye_terrain = terrain.map(|z| terrain_z_local(&local_from_world, eye, z));
                    let seed = down_ray_seeds(model, eye_local, eye_terrain)
                        .in_group
                        .unwrap_or(group);
                    WmoTiles::Flood { seed, inside: true }
                }
                WmoMinimapMode::Flood { inside: false } => WmoTiles::Flood {
                    seed: group,
                    inside: false,
                },
            };
        let stem = asset_server
            .get_path(inst.handle.id())
            .and_then(|p| wmo_minimap_stem(&p.path().to_string_lossy()))?;
        Some((inst.world_from_local, model, stem, tiles))
    })
}

/// Fill the widget hole: the tiles masked to the circle, then the blips and the player arrow, at
/// the widget's z (a stable sort keeps append order, so all sit below the widget's children).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn emit_minimap(
    widget: Res<MinimapWidget>,
    (assets, disc_mask, in_world, live_zoom): (
        Option<Res<MinimapAssets>>,
        Option<Res<MinimapMask>>,
        Option<Res<MinimapInWorld>>,
        Option<Res<MinimapLiveZoom>>,
    ),
    mut cache: ResMut<MinimapTileCache>,
    map: Option<Res<CurrentMap>>,
    catalog: Option<Res<MapCatalogRes>>,
    player: Res<Player>,
    lighting: Option<Res<benilla_world::lighting::WowLighting>>,
    instances: Query<&WmoPortalInstance>,
    wmos: Res<Assets<WmoModel>>,
    world: benilla_world::world_point::WorldPoint,
    asset_server: Res<AssetServer>,
    // The last indoor verdict per object blip, and the stamps it was rayed against.
    (
        corpse_poi,
        mut indoor_memo,
        residency,
        collider_epoch,
        mut class_memo,
        stirred_me,
        rotate,
        release_poi,
        (mut indoor_at, indoor_flag),
        subject,
        real_clock,
    ): (
        Res<crate::death::CorpsePoi>,
        Local<IndoorMemo>,
        Res<benilla_world::interior::WmoResidency>,
        Res<benilla_world::collision::ColliderEpoch>,
        // The object classifications and the stamp of the world they read, with the town filter
        // it was taken under.
        Local<(blips::ClassMemo, u64, Option<&'static str>)>,
        Query<
            (),
            (
                With<crate::net::SelfPlayer>,
                Changed<crate::net::ObjectStore>,
            ),
        >,
        Res<MinimapRotate>,
        Res<crate::death::ReleasePoi>,
        (ResMut<MinimapIndoorAt>, Res<MinimapInside>),
        Option<Res<crate::player::ViewSubject>>,
        // The gossip point's clock (`0x7f5bca`).
        Res<Time<bevy::time::Real>>,
    ),
    blip_inputs: blips::BlipInputs,
    mut composite: ResMut<composite::MinimapComposite>,
    rig: Option<Res<composite::CompositeRig>>,
    mut quads: ResMut<UiQuads>,
) -> Option<MinimapUpdate> {
    let (
        quest,
        guids,
        unit_pos,
        mut blip_lists,
        group,
        tracked,
        self_store,
        (names, go_templates, locks, factions, reputations),
        mut poi_marker,
        (pois, world_states),
        script,
        (vehicle_units, vehicle_tables, self_seat, mut vehicle_scratch),
    ) = blip_inputs;
    // The town tracking type the blips filter by.
    let town = script.as_ref().and_then(|s| s.minimap_town_tracking());
    let (Some(slot), Some(assets), Some(map), Some(catalog)) =
        (widget.0.as_ref(), assets, map, catalog)
    else {
        return None;
    };

    let side = slot.rect.width().min(slot.rect.height());
    if side <= 0.0 {
        return None;
    }
    // The composite is off unless the interior branch below turns it on this frame.
    composite.active = false;
    // No mask, no map, the indoor update included (`0x581e89`).
    let disc_mask = disc_mask.as_ref().and_then(|m| m.current.clone())?;
    // Outside the world, no draw (`0x581ea9`).
    if !in_world.is_some_and(|f| f.0) {
        return None;
    }
    let Some(rt_image) = rig.map(|r| r.image.clone()) else {
        return None; // the composite rig's Startup system has not run yet
    };
    // Past the head's returns, which keep the last draw's lists (`0x581e96`, `0x581f26`,
    // `0x581f51`): the blip pass rebuilds them while the map draws.
    blip_lists.clear();
    // `WOW_MM_ZOOM=0..5` forces both zoom indices, a capture instrument.
    static ZOOM_OVERRIDE: std::sync::OnceLock<Option<u8>> = std::sync::OnceLock::new();
    let zoom_override = *ZOOM_OVERRIDE.get_or_init(|| {
        std::env::var("WOW_MM_ZOOM")
            .ok()
            .and_then(|s| s.parse::<u8>().ok())
    });
    let [zoom, inside_zoom] = live_zoom.map_or([MINIMAP_DEFAULT_ZOOM; 2], |z| z.0);
    let zoom = zoom_override.unwrap_or(zoom);
    let inside_zoom = zoom_override.unwrap_or(inside_zoom);
    let center = (slot.rect.min + slot.rect.max) * 0.5;

    // The draw's point (`0x581ed9`-`0x581ef6`): the held followed object when one resolves, else
    // the active camera's own position (`[cam+0x8]`), never our body while following an unheld
    // guid. The indoor query (`0x581f17`-`0x581f2c`) reads the held followed object, else our body.
    let (followed, indoor_point) = minimap_view_points(player.pos, subject.as_deref(), None);
    let wow = bevy_to_wow(followed);
    let (wx, wy) = (wow[0], wow[1]);
    // The draw turns by the facing the layer update stored, the followed object's (`0x5820e5`).
    let turn = rotate.turn(slot.facing);
    // The drawn family's world-to-px scale, for the point blips drawn after the tiles.
    let mut blip_px_per_yd = 0.0_f32;

    let mask = Some(UiQuadMask {
        texture: disc_mask,
        rect: slot.rect,
    });
    let interior = minimap_interior(
        &player,
        indoor_point,
        &instances,
        &wmos,
        &world,
        &asset_server,
    );
    // A held indoor verdict over a building since unloaded draws the terrain.
    // The gossip point's expiry heads the update (`0x7f5bb7`-`0x7f5bec`).
    let expired = poi_marker.expire(real_clock.elapsed_secs_f64());
    // No update before the world around the body is in, the flag kept: 12340's load blocks
    // (`0x7bfde8` -> `0x7b6b00`) ahead of the entry that starts the draw (`0x5831c5`).
    let (player_indoors, ran) = if player.active && !player.settling {
        indoor_verdict(
            &mut indoor_at,
            (wx, wy, map.0),
            zoom,
            inside_zoom,
            expired,
            || interior.is_some(),
        )
    } else {
        (indoor_flag.0, false)
    };
    // A run indoors sets the tile bit (`0x7f5f95`); the laid tiles below clear it.
    if ran && player_indoors {
        indoor_at.tiles_pending = false;
    }
    let interior = interior.filter(|_| player_indoors);
    let view_radius = view_radius_yd(zoom, inside_zoom, player_indoors);
    if let Some((world_from_local, model, stem, tiles)) = interior {
        // Interior: the WMO's own per-group tiles, drawn white. They are baked in the model frame
        // (north = model +X), so each sits at its model-space centre through the placement and the
        // whole set turns by one placement yaw.
        if cache.interior_stem.as_deref() != Some(stem.as_str()) {
            cache.interior.clear();
            cache.interior_stem = Some(stem.clone());
        }
        let radius = view_radius;
        let px_per_yd = (side * 0.5) / radius;
        blip_px_per_yd = px_per_yd;

        // The tiles go into the reference's 256² target (`composite`), not the screen. Target
        // space: y-up, origin at the player, `RT_HALF_EXTENT_SCALE · radius` yd to an edge.
        #[allow(clippy::cast_precision_loss)] // 256 is exact in f32
        let units_per_yd =
            (composite::RT_SIZE as f32 * 0.5) / (composite::RT_HALF_EXTENT_SCALE * radius);
        // A model point to its north-up target position: placement to world, then up = +X north,
        // left = +Y west.
        let to_target = |m: [f32; 3]| {
            let w = bevy_to_wow(world_from_local.transform_point3(wow_to_bevy(m)));
            Vec2::new((wy - w[1]) * units_per_yd, (w[0] - wx) * units_per_yd)
        };
        // The one placement rotation: where model +X points, clockwise on screen (negated into the
        // target's y-up frame at the Transform).
        let x_axis = to_target([1.0, 0.0, 0.0]) - to_target([0.0, 0.0, 0.0]);
        let rotation = (-x_axis.y).atan2(x_axis.x);
        #[allow(clippy::cast_precision_loss)]
        let rt_half = composite::RT_SIZE as f32 * 0.5;
        composite.active = true;

        // The tile sets in draw order, each `(key, box min, box max)`: a group's set is keyed by
        // its index, the whole-WMO set by the group count (`0x7afe70`).
        let mut sets: Vec<(usize, [f32; 3], [f32; 3])> = Vec::new();
        let mut drawable = Vec::new();
        match tiles {
            WmoTiles::Whole => {
                if let Some((lo, hi)) = model.root_bbox {
                    sets.push((model.group_nav.len(), lo, hi));
                }
            }
            WmoTiles::Flood { seed, inside } => {
                // The portal flood-fill from the player's group. Its query box uses the draw
                // radius, so zooming in also tightens the box's Z extent.
                drawable = interior_group_selection(
                    model,
                    &world_from_local,
                    followed,
                    radius,
                    seed,
                    inside,
                );
                // Draw order: ascending by `Zmidpoint − playerZ`, the player's own group keyed
                // `FLT_MAX`, so it draws last and no storey covers the room.
                let player_z =
                    bevy_to_wow(world_from_local.inverse().transform_point3(followed))[2];
                let sort_key = |gi: usize| -> f32 {
                    if gi == seed {
                        f32::MAX
                    } else {
                        let gn = &model.group_nav[gi];
                        0.5 * (gn.bbox_min[2] + gn.bbox_max[2]) - player_z
                    }
                };
                let mut order: Vec<usize> = (0..model.group_nav.len())
                    .filter(|&gi| drawable[gi])
                    .collect();
                order.sort_by(|&a, &b| sort_key(a).total_cmp(&sort_key(b)));
                sets.extend(order.into_iter().map(|gi| {
                    let gn = &model.group_nav[gi];
                    (gi, gn.bbox_min, gn.bbox_max)
                }));
            }
        }
        for (gi, bbox_min, bbox_max) in sets {
            let (nx, tw_x) = group_axis_grid(bbox_max[0] - bbox_min[0]);
            let (ny, tw_y) = group_axis_grid(bbox_max[1] - bbox_min[1]);
            let mid_z = 0.5 * (bbox_min[2] + bbox_max[2]);
            for col in 0..nx {
                for row in 0..ny {
                    // The grid cell plus the outer-edge bleed: a boundary cell grows 1 yd on its
                    // outer side (each an `fsub` or `fadd`). The bleed matters: `GEQUAL 224/255` on
                    // a linear-filtered edge reaches only 0.122 texel past the last opaque texel
                    // centre, so merely abutting groups would show the black clear along the wall.
                    let x0 = bbox_min[0] + col as f32 * tw_x
                        - if col == 0 { EDGE_BLEED_YD } else { 0.0 };
                    let x1 = bbox_min[0]
                        + (col + 1) as f32 * tw_x
                        + if col + 1 == nx { EDGE_BLEED_YD } else { 0.0 };
                    let y0 = bbox_min[1] + row as f32 * tw_y
                        - if row == 0 { EDGE_BLEED_YD } else { 0.0 };
                    let y1 = bbox_min[1]
                        + (row + 1) as f32 * tw_y
                        + if row + 1 == ny { EDGE_BLEED_YD } else { 0.0 };
                    let tc = to_target([0.5 * (x0 + x1), 0.5 * (y0 + y1), mid_z]);
                    // Cull against the target, which holds 1.5× the visible disc.
                    if tc.length() > rt_half + tw_x.max(tw_y) * units_per_yd {
                        continue;
                    }
                    let handle = cache.interior.entry((gi, col, row)).or_insert_with(|| {
                        let key = format!("{stem}_{gi:03}_{col:02}_{row:02}.blp");
                        assets.translate.get(&key).map(load_tile(&asset_server))
                    });
                    let Some(handle) = handle else {
                        continue; // this group cell has no authored tile
                    };
                    let order = composite.tiles.len();
                    composite.tiles.push(composite::CompositeTile {
                        texture: handle.clone(),
                        center: tc,
                        // The reference's half-texel UV inset, `[0.5/W, 1−0.5/W]`, as the equal
                        // quad scale `W/(W−1)`, so the shared mesh keeps its UVs. `W` comes from
                        // the tile (`tw / 0.5`), never the bled rect.
                        size: Vec2::new(
                            (x1 - x0) * units_per_yd * texel_stretch(tw_x),
                            (y1 - y0) * units_per_yd * texel_stretch(tw_y),
                        ),
                        rotation,
                        order,
                    });
                }
            }
        }
        // The poll over the laid tiles (`0x7f60c0`-`0x7f60e7`): one still loading keeps the tile
        // bit, which runs the next update on a still point; all landed clears it (`0x7f610c`). A
        // failed load lands as its fallback texture.
        if ran {
            indoor_at.tiles_pending = composite
                .tiles
                .iter()
                .any(|t| asset_server.load_state(t.texture.id()).is_loading());
        }

        // `WOW_MM_STATS=1` prints the kept groups and tiles; the reference's Stormwind capture
        // emitted 57 tiles at indoor zoom 3.
        static MM_STATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *MM_STATS.get_or_init(|| std::env::var_os("WOW_MM_STATS").is_some()) {
            eprintln!(
                "MM-STATS: {tiles:?} radius {radius} yd, groups {}/{} selected, {} tiles composited",
                drawable.iter().filter(|d| **d).count(),
                drawable.len(),
                composite.tiles.len(),
            );
        }

        // The blit: the target's middle two-thirds (device blend 2), masked to the circle here and
        // not on the tiles, as the reference does. The opaque target is also the backing.
        let lo = 0.5 - composite::RT_BLIT_FRACTION * 0.5;
        let hi = 0.5 + composite::RT_BLIT_FRACTION * 0.5;
        quads.overlays.push(UiQuad {
            rect: Rect::from_center_size(center, Vec2::splat(side)),
            z_key: slot.z,
            texture: Some(rt_image),
            uv: UvRect::from_tex_coords([lo, hi, lo, hi]),
            color: [1.0, 1.0, 1.0, slot.alpha],
            mask: mask.clone(),
            // A turned map turns the north-up target as one (`0x581740`): the
            // square still covers the disc the mask keeps.
            rotation: turn,
            ..default()
        });
    } else if let Some(dir) = catalog.0.directory(map.0) {
        // Outdoor: the ADT tiles, modulated by the day-night tint; white without lighting.
        let half_extent = view_radius;
        let px_per_yd = (side * 0.5) / half_extent;
        blip_px_per_yd = px_per_yd;
        if cache.map_id != Some(map.0) {
            cache.tiles.clear();
            cache.map_id = Some(map.0);
        }
        let tint = lighting
            .as_ref()
            .map(|l| minimap_day_tint(l.ambient, l.diffuse))
            .unwrap_or([1.0, 1.0, 1.0]);
        // World coords shrink as tile indices grow, so the view square's max-corner gives the low
        // indices. `world_to_tile` clamps to the 64×64 grid.
        let (tx_lo, ty_lo) = world_to_tile(wx + half_extent, wy + half_extent);
        let (tx_hi, ty_hi) = world_to_tile(wx - half_extent, wy - half_extent);
        for ty in ty_lo..=ty_hi {
            for tx in tx_lo..=tx_hi {
                let handle = cache.tiles.entry((tx, ty)).or_insert_with(|| {
                    assets
                        .translate
                        .tile(dir, tx, ty)
                        .map(load_tile(&asset_server))
                });
                let Some(handle) = handle else {
                    continue; // unauthored tile (open ocean): the clear colour shows
                };
                // The tile's max-x/max-y world corner is its north-west corner = screen top-left.
                let (tile_north, tile_west) = tile_to_world(tx, ty);
                let left = center.x + (wy - tile_west) * px_per_yd;
                let top = center.y + (tile_north - wx) * -px_per_yd;
                let size = TILE_YARDS * px_per_yd;
                let rect = Rect::new(left, top, left + size, top + size);
                // Turned, the tile swings about the widget centre and its own: the cull is the
                // disc against the tile's circumcircle.
                let rect = if turn == 0.0 {
                    if rect.intersect(slot.rect).is_empty() {
                        continue;
                    }
                    rect
                } else {
                    let c = center + turn_offset(rect.center() - center, turn);
                    if (c - center).length() > side * 0.5 + size * std::f32::consts::FRAC_1_SQRT_2 {
                        continue;
                    }
                    Rect::from_center_size(c, rect.size())
                };
                quads.overlays.push(UiQuad {
                    rect,
                    z_key: slot.z,
                    texture: Some(handle.clone()),
                    color: [tint[0], tint[1], tint[2], slot.alpha],
                    // A skip-decode tile (`load_tile`): the tint modulates the authored byte, as
                    // the reference's fixed-function stage does; the ordinary arm would re-encode.
                    gamma_texel: true,
                    // No CPU clip: the mask shader zeroes everything outside `mask_rect`, and an
                    // unclipped panning tile is a pure translation that never rewrites its mesh.
                    mask: mask.clone(),
                    rotation: turn,
                    ..default()
                });
            }
        }
    }

    // ── The blip layer, in the reference's order: landmark icons, group dots, vehicles, object
    // blips, rim arrows, and the player arrow above them all.
    // Our own descriptor's tracking state (private fields, only on the self entity).
    let me = self_store.iter().next();
    // Our own guid: our own pet and charm take the blank blip.
    let self_guid = me.map(|(_, g)| g.0);
    let tracking = me
        .map(|(s, _)| blips::SelfTracking {
            creatures: s.0.player_track_creatures(),
            resources: s.0.player_track_resources(),
            stealthed: s.0.player_track_stealthed(),
        })
        .unwrap_or_default();
    let blip_ctx = (blip_px_per_yd > 0.0).then(|| {
        static BLIP_PROBE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *BLIP_PROBE.get_or_init(|| std::env::var_os("WOW_MM_BLIP_PROBE").is_some()) {
            eprintln!(
                "BLIP-PROBE: arrow_art={} pois={} map={} wx={wx:.0} wy={wy:.0} px_per_yd={blip_px_per_yd:.3} track_c={:#x} track_r={:#x} track_s={} town={:?} facing={:.3}",
                blips::RimArrow::ALL
                    .iter()
                    .filter(|k| assets.rim_arrows.get(**k).is_some())
                    .count(),
                pois.as_ref().map(|c| c.0.len()).unwrap_or(0),
                map.0,
                tracking.creatures,
                tracking.resources,
                tracking.stealthed,
                town.map(|t| t.token),
                slot.facing,
            );
        }
        // The pan origin snapped to a half-logical-pixel grid: every blip offset and rim bearing
        // derives from `wx`/`wy`, so the layer steps together instead of rewriting the batch mesh
        // every frame while walking. Blip world positions stay exact.
        let q = 0.5 / blip_px_per_yd;
        blips::BlipCtx {
            center,
            side,
            px_per_yd: blip_px_per_yd,
            radius_yd: (side * 0.5) / blip_px_per_yd,
            z: slot.z,
            alpha: slot.alpha,
            wx: (wx / q).round() * q,
            wy: (wy / q).round() * q,
            turn,
        }
    });
    // The tracked vehicles: their blips, the members they stand for, and our arrow's alpha.
    let vehicles = match &blip_ctx {
        Some(ctx) => {
            blips::tracked_vehicles(&vehicle_units, &vehicle_tables, &mut vehicle_scratch);
            blips::select_vehicles(&vehicle_scratch, wow, self_guid, ctx.radius_yd)
        }
        None => blips::VehicleSelection::default(),
    };
    // The lists the track update walks, built as each layer draws (`0x5824a4`, `0x57d8de`,
    // `0x580b2a`, `0x580ee0`, `0x582f5d`-`0x582fda`).
    let lists = &mut *blip_lists;
    // The guard-directions marker rides this pass as a landmark, as the reference appends its
    // static blip slot after the DBC scan, so it draws even without `AreaPOI.dbc`. The icons need
    // only their atlas; a rim arrow whose art is missing skips itself.
    let landmarks = blip_ctx.as_ref().map(|ctx| {
        blips::select_landmarks(
            pois.as_ref()
                .map(|p| &p.0)
                .into_iter()
                .flat_map(|c| c.rows().map(|(_, p)| p)),
            blips::StaticPois {
                marker: poi_marker.on_map(map.0),
                // Same map only: a dungeon corpse's display coords are the entrance.
                corpse: corpse_poi.on_map(map.0),
                release: release_poi.on_map(map.0),
            },
            map.0,
            ctx.wx,
            ctx.wy,
            ctx.radius_yd,
            |id| world_states.as_ref().map_or(0, |w| w.get(id)),
        )
    });
    if let (Some(ctx), Some(sel)) = (&blip_ctx, &landmarks) {
        blips::emit_landmark_icons(ctx, sel, assets.poi.as_ref(), &mut quads, lists);
    }

    // The group dots, vehicle and object blips, in `0x581e80`'s order.
    if let Some(ctx) = &blip_ctx {
        let class_of = |g: u64| {
            let e = *guids.0.get(&g)?;
            tracked.get(e).ok()?.3?.0.unit_class()
        };
        // The group dots name themselves first in the object half of the hover (`0x57c720`).
        blips::emit_group_dots(
            ctx,
            &group,
            &vehicles.possessors,
            &guids,
            &unit_pos,
            class_of,
            &names,
            assets.party_blips.as_ref(),
            &mut quads,
            &mut lists.group_dots,
        );
        blips::emit_vehicle_blips(ctx, &vehicles, &assets.vehicle_icons, &mut quads);
        if let Some(icons) = &assets.object_icons {
            let object = |g: u64| {
                let e = *guids.0.get(&g)?;
                Some(&tracked.get(e).ok()?.3?.into_inner().0)
            };
            let blip_world = blips::BlipWorld {
                me: me.map(|(s, _)| s),
                self_guid,
                tracking,
                town,
                statuses: quest.statuses(),
                names: &names,
                templates: &go_templates,
                locks: locks.as_deref().map(|l| &l.0),
                forms: assets.forms.as_ref(),
                factions: factions.as_deref(),
                reputations: &reputations,
                group: &group,
                object: &object,
            };
            let stamp = (residency.generation(), collider_epoch.get());
            indoor_memo.begin();
            // Everything a classification reads beyond the object's own store: the player, the
            // quest statuses, names, templates, locks, factions, standing, group and town filter.
            let town_token = town.map(|t| t.token);
            let world_moved = !stirred_me.is_empty()
                || quest.is_changed()
                || names.is_changed()
                || go_templates.is_changed()
                || locks.as_ref().is_some_and(|r| r.is_changed())
                || factions.as_ref().is_some_and(|r| r.is_changed())
                || reputations.is_changed()
                || group.is_changed()
                || class_memo.2 != town_token;
            let (memo, world_stamp, memo_town) = &mut *class_memo;
            if world_moved {
                *world_stamp += 1;
                *memo_town = town_token;
            }
            memo.begin();
            let counts = blips::emit_object_blips(
                ctx,
                &blip_world,
                &tracked,
                icons,
                player_indoors,
                // An object's own containment, the faces-only down-ray the entity lights use,
                // rayed again only when the object moved or the world under it changed.
                |guid, feet| indoor_memo.verdict(guid, feet, stamp, |at| world.indoors_at(at)),
                memo,
                *world_stamp,
                &mut quads,
                &mut lists.objects,
            );
            // `WOW_MM_BLIP_PROBE`: the drawn blips per atlas cell, on each change.
            static LAST: std::sync::Mutex<[u16; 16]> = std::sync::Mutex::new([0; 16]);
            static COUNTS_PROBE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *COUNTS_PROBE.get_or_init(|| std::env::var_os("WOW_MM_BLIP_PROBE").is_some()) {
                let mut last = LAST
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if *last != counts {
                    *last = counts;
                    eprintln!(
                        "BLIP-COUNTS: by cell {counts:?} town={:?}",
                        town.map(|t| t.token)
                    );
                }
            }
        }
    }
    // The rim arrows close the blip pass: the landmarks', then the group's (`0x57d860`, `0x580ae0`,
    // `0x580ec0`).
    if let (Some(ctx), Some(sel)) = (&blip_ctx, &landmarks) {
        blips::emit_landmark_arrows(
            ctx,
            sel,
            &assets.rim_arrows,
            player_indoors,
            &mut quads,
            lists,
        );
    }
    if let Some(ctx) = &blip_ctx {
        blips::emit_group_arrows(
            ctx,
            &group,
            &vehicles.possessors,
            &guids,
            &unit_pos,
            &assets.rim_arrows,
            &mut quads,
            lists,
        );
    }

    // The player texture last, above every blip: it is the frame's ARTWORK texture (`0x57dca0`),
    // and the map and all its blips draw in its BACKGROUND layer (`0x5832c0`).
    // Centred at its set size. The facing turns its texture coordinates (`0x57bcc0` via
    // `0x483120`), whose unit-radius corners draw the art at 1/√2 of the quad.
    // Deviates: we keep the facing-0 corners and turn the quad instead, so the turn rides the
    // batch's transform rather than rewriting its mesh each frame; `MinimapArrow.blp`'s border
    // texels are all clear, so the clamped samples outside the art draw the same.
    if let Some(arrow) = assets
        .arrow
        .as_ref()
        .filter(|_| slot.player_texture.min_element() > 0.0)
    {
        // Still while the map turns (`0x57bcdc`, facing 0); our quad turns clockwise and WoW's
        // facing counterclockwise, so the angle is negated.
        let rotation = if rotate.0 { 0.0 } else { -slot.facing };
        let uv = match benilla_ui::script::rotation_corners(0.0, 0.5, 0.5) {
            benilla_ui::script::TexCoords::Corners(c) => UvRect::from_corners(c),
            benilla_ui::script::TexCoords::Rect(edges) => UvRect::from_tex_coords(edges),
        };
        let rect = Rect::from_center_size(center, slot.player_texture);
        let riding = self_seat.iter().any(|p| p.state != 0) && !vehicles.own_in_range;
        let alpha = if riding {
            blips::RIDING_ARROW_ALPHA
        } else {
            1.0
        };
        quads.overlays.push(UiQuad {
            rect,
            z_key: slot.z,
            texture: Some(arrow.clone()),
            uv,
            color: [1.0, 1.0, 1.0, slot.alpha * alpha],
            rotation,
            ..default()
        });
    }

    // The arrival clear, after the landmark list is built, on a run only (`0x7f643e`; a still,
    // clean point returns at `0x7f5c41` before it).
    let arrived = ran && poi_marker.arrive(wx, wy);
    Some(MinimapUpdate {
        inside: player_indoors,
        expired,
        arrived,
    })
}

/// What one minimap update did, for the draw's edges in [`draw_minimap`].
struct MinimapUpdate {
    /// The indoor flag the update holds.
    inside: bool,
    /// The gossip point expired at the update's head (`0x7f5bdc`).
    expired: bool,
    /// The update's point reached the gossip point (`0x7f64f3`).
    arrived: bool,
}

/// The minimap draw (`0x581e80`): [`emit_minimap`] paints it and finds the indoor flag (`0x5821c5`
/// runs the update, `0x7f5ba0`), and on the flag's edge `MINIMAP_UPDATE_ZOOM` fires inside the
/// draw (`0x7f5d53`), with the `World` lent, so its listeners' `GetZoom` reads the new index.
fn draw_minimap(world: &mut World) {
    let Ok(Some(update)) = world.run_system_cached(emit_minimap) else {
        return;
    };
    // Each gossip clear refreshes the world map: the expiry ahead of the zoom event (`0x7f5bf6`),
    // the arrival after it (`0x7f6508`, `0x7f651e`).
    if update.expired {
        refresh_world_map_marker(world);
    }
    note_indoor_flag(world, update.inside);
    if update.arrived {
        refresh_world_map_marker(world);
    }
}

/// The world map's refresh over its current map (`0x50f490`), which drops the cleared gossip point.
fn refresh_world_map_marker(world: &mut World) {
    crate::ui_script::safe_world::lend(world, |s| s.refresh_world_map());
}

/// The draw's indoor flag (`0x7f5ba0`): on its edge the flag is written, then
/// `MINIMAP_UPDATE_ZOOM` fires with the `World` lent (`0x7f5d53`).
fn note_indoor_flag(world: &mut World, inside: bool) {
    let Some(mut flag) = world.get_resource_mut::<MinimapInside>() else {
        return;
    };
    if flag.0 == inside {
        return;
    }
    flag.0 = inside;
    crate::ui_script::safe_world::raise(world, "MINIMAP_UPDATE_ZOOM", Vec::new());
}

/// The object blips' indoor verdicts by guid: the feet and the world stamps (resident buildings,
/// collider set) each was rayed at. An object that has not moved over an unchanged world keeps
/// its verdict, so only walkers ray; the map keeps only the frame's blips.
#[derive(Default)]
struct IndoorMemo {
    last: std::collections::HashMap<u64, (Vec3, (u32, u64), bool)>,
    next: std::collections::HashMap<u64, (Vec3, (u32, u64), bool)>,
}

impl IndoorMemo {
    /// Start a frame: last frame's verdicts become the ones to reuse.
    fn begin(&mut self) {
        std::mem::swap(&mut self.last, &mut self.next);
        self.next.clear();
    }

    /// The verdict for `guid` at `feet`, rayed by `ray` only when the object or the world moved.
    fn verdict(
        &mut self,
        guid: u64,
        feet: Vec3,
        stamp: (u32, u64),
        ray: impl FnOnce(Vec3) -> bool,
    ) -> bool {
        let inside = match self.last.get(&guid) {
            Some(&(at, s, inside)) if at == feet && s == stamp => inside,
            _ => ray(feet),
        };
        self.next.insert(guid, (feet, stamp, inside));
        inside
    }
}

/// The minimap draw's `(map_center, indoor_query_point)` (`0x581ed9`-`0x581f2c`):
/// - held followed object: both use the followed object's position (`0x581ef2`, `0x581f17`);
/// - unheld followed subject: map center uses the camera's own position `[cam+0x8]` (`0x581ef6`),
///   indoor query falls back to the active player (`0x581f1f`-`0x581f2c`);
/// - default (following our body): both use `player_pos`.
pub(crate) fn minimap_view_points(
    player_pos: Vec3,
    subject: Option<&crate::player::ViewSubject>,
    cam_pos: Option<Vec3>,
) -> (Vec3, Vec3) {
    // An unheld far-sight subject comes first: the camera follows its guid, not a vehicle focus.
    if subject.is_some_and(|s| s.unheld_subject) {
        let pos = cam_pos
            .or_else(|| subject?.camera_pose.map(|p| p.position))
            .unwrap_or(player_pos);
        return (pos, player_pos);
    }
    if let Some(remote) = subject.and_then(|s| s.remote) {
        return (remote.feet, remote.feet);
    }
    (player_pos, player_pos)
}

/// What the minimap and clock verbs read at the call, and the mask `SetMaskTexture` loads in it.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct MinimapLive<'w> {
    player: Option<Res<'w, Player>>,
    subject: Option<Res<'w, crate::player::ViewSubject>>,
    inside: Option<Res<'w, MinimapInside>>,
    zoom: Option<ResMut<'w, MinimapLiveZoom>>,
    clock: Option<Res<'w, ClientGameTime>>,
    ping: Option<ResMut<'w, MinimapPing>>,
    mask: Option<ResMut<'w, MinimapMask>>,
    assets: Option<ResMut<'w, MinimapAssets>>,
    world_assets: Option<ResMut<'w, WorldAssets>>,
    images: Option<ResMut<'w, Assets<Image>>>,
}

impl MinimapLive<'_> {
    /// The game clock's hour and minute as stored (`0x608230` reads `0xd37f9c`, `0xd37f98`),
    /// `None` before the first time set.
    pub(crate) fn game_time(&self) -> Option<(i32, i32)> {
        let t = self.game_clock()?;
        Some((t.hour, t.minute))
    }

    /// The whole game clock, its date with it (`0x5b8160` reads `0xd37fa0`, `0xd37fa8`,
    /// `0xd37fa4`), `None` before the first time set.
    pub(crate) fn game_clock(&self) -> Option<benilla_ui::script::WowTime> {
        self.clock.as_ref()?.0
    }

    /// The facing of what the camera follows (`0x60a490`, `0x57c6a0`):
    /// - a held followed object (far-sight target or vehicle) answers its facing (`0x60a4e6`);
    /// - an unheld followed guid answers the active camera's own facing `[cam+0x11c]` (`0x60a4ea`),
    ///   never our body, and `None` (0.0) with no active camera (`0x60a494`);
    /// - otherwise our body's facing when present, else the camera's own facing, else `None`.
    ///
    /// `cam_yaw` is the active camera's own facing, read by the caller's one camera query.
    pub(crate) fn camera_target_facing(&self, cam_yaw: Option<f32>) -> Option<f32> {
        let subject = self.subject.as_deref();
        let cam_facing =
            || cam_yaw.or_else(|| subject.and_then(|s| s.camera_pose.map(|p| p.facing)));
        if subject.is_some_and(|s| s.unheld_subject) {
            return cam_facing().map(|f| f.rem_euclid(std::f32::consts::TAU));
        }
        if let Some(remote) = subject.and_then(|s| s.remote) {
            return Some(remote.facing.rem_euclid(std::f32::consts::TAU));
        }
        let facing = self
            .player
            .as_ref()
            .map(|p| p.facing())
            .or_else(cam_facing)?;
        Some(facing.rem_euclid(std::f32::consts::TAU))
    }

    /// The facing of the held object the active camera follows (`0x5449f0`), `None` with no
    /// target or an unheld one, which leaves the arrows' facing alone (`0x544ac7`); the camera's
    /// target guid is looked up with mask 1 (`0x544a9d`-`0x544abc`) and `player_held` is whether
    /// the active player object is held, the camera's target when it follows no remote subject.
    pub(crate) fn camera_target_object_facing(&self, player_held: bool) -> Option<f32> {
        if let Some(subject) = self.subject.as_deref() {
            if subject.unheld_subject {
                return None;
            }
            if let Some(remote) = subject.remote {
                return Some(remote.facing);
            }
        }
        player_held.then(|| self.player.as_ref().map(|p| p.facing()))?
    }

    /// The indoor flag the minimap's draw last wrote (`0x7f5ba0`).
    pub(crate) fn inside(&self) -> bool {
        self.inside.as_ref().is_some_and(|i| i.0)
    }

    /// The live zoom indices (`0xaf4e4c`, `0xaf4e50`), `None` where the minimap is not built.
    pub(crate) fn zoom(&self) -> Option<[u8; 2]> {
        self.zoom.as_ref().map(|z| z.0)
    }

    /// Store the indoor or outdoor live index, as `SetZoom` does (`0x7f3b09`).
    pub(crate) fn set_zoom(&mut self, inside: bool, index: u8) {
        if let Some(z) = self.zoom.as_mut() {
            z.0[usize::from(inside)] = index;
        }
    }

    /// Whether the disc has a mask (`0xbeba30`): none before the game init, after the game
    /// shutdown or after an empty `SetMaskTexture`.
    pub(crate) fn has_mask(&self) -> bool {
        self.mask.as_ref().is_some_and(|m| m.current.is_some())
    }

    /// Our world `(x, y)`, `None` without the player.
    pub(crate) fn player_world_xy(&self) -> Option<(f32, f32)> {
        let player = self.player.as_ref().filter(|p| p.active)?;
        let w = bevy_to_wow(player.pos);
        Some((w[0], w[1]))
    }

    /// The ping's stored world point (`0x57eb80`).
    pub(crate) fn ping_point(&self) -> (f32, f32) {
        self.ping.as_ref().map_or((0.0, 0.0), |p| p.point)
    }

    /// Store the ping's world point.
    pub(crate) fn set_ping_point(&mut self, point: (f32, f32)) {
        if let Some(p) = self.ping.as_mut() {
            p.point = point;
        }
    }

    /// Load `path` as the disc's mask (`0x583860`): the old one is closed (`0x5838f3`) and the
    /// create's result stored whatever it is (`0x58393a`); false when the load failed, the solid
    /// fallback then masking nothing, or when the art is not open.
    pub(crate) fn set_mask(&mut self, path: &str) -> bool {
        let (Some(mask), Some(world_assets), Some(images)) = (
            self.mask.as_mut(),
            self.world_assets.as_mut(),
            self.images.as_mut(),
        ) else {
            return false;
        };
        mask.create(path, |p| world_assets.mask_texture(p, images))
    }

    /// Draw the object blips from `path`'s atlas (`SetBlipTexture`), which replaces the one drawn
    /// whether or not it loads (`0x583eee`).
    pub(crate) fn set_blips(&mut self, path: &str) {
        let (Some(assets), Some(mask), Some(world_assets), Some(images)) = (
            self.assets.as_mut(),
            self.mask.as_ref(),
            self.world_assets.as_mut(),
            self.images.as_mut(),
        ) else {
            return;
        };
        let loaded = world_assets.sprite_texture(path, images);
        assets.set_object_icons(loaded, mask);
    }
}

/// The stock disc mask the game init creates (`0x583340`).
const DEFAULT_MASK: &str = "Textures\\MinimapMask";

/// The failed create's solid colour (`0xac3354`, ARGB ff00ff00), as RGBA bytes.
const SOLID_MASK_RGBA: [u8; 4] = [0x00, 0xff, 0x00, 0xff];

/// The minimap's game init (`0x52b7ce` -> `0x5832f0`): the stock mask is created afresh
/// (`0x583364`), whatever an addon set in the last session.
fn init_game_mask(
    mask: Option<ResMut<MinimapMask>>,
    assets: Option<ResMut<MinimapAssets>>,
    world_assets: Option<ResMut<WorldAssets>>,
    mut images: ResMut<Assets<Image>>,
) {
    // The blip atlas too, as the mask: an addon's `SetBlipTexture` lasts one session.
    if let Some(mut assets) = assets {
        assets.object_icons = assets.stock_object_icons.clone();
    }
    let (Some(mut mask), Some(mut world_assets)) = (mask, world_assets) else {
        return;
    };
    mask.create(DEFAULT_MASK, |p| world_assets.mask_texture(p, &mut images));
}

/// The minimap's game shutdown (`0x52916d` -> `0x57bd90`): the mask is closed and cleared.
fn shutdown_game_mask(mask: Option<ResMut<MinimapMask>>) {
    if let Some(mut mask) = mask {
        mask.current = None;
    }
}

/// Whether the minimap draws past its head (`0xbeba40`, read at `0x581ea9`): set by its world
/// entry (`0x5831c5`), cleared by its world leave (`0x57fc9b`).
#[derive(Resource, Default)]
pub(crate) struct MinimapInWorld(bool);

/// The minimap's world leave (`0x57fbd0`), which the game UI's world leave runs ahead of the
/// chat's (`0x528cc4`, `0x528cc9`), on a logout, a `/reload` and a cross-map worldport alike.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct MinimapWorldLeave<'w> {
    indoor_at: Option<ResMut<'w, MinimapIndoorAt>>,
    tiles: Option<ResMut<'w, MinimapTileCache>>,
    composite: Option<ResMut<'w, composite::MinimapComposite>>,
    blip_lists: Option<ResMut<'w, blips::MinimapBlipLists>>,
    in_world: Option<ResMut<'w, MinimapInWorld>>,
}

impl MinimapWorldLeave<'_> {
    /// Run the leave: see [`leave_world_parts`].
    pub(crate) fn run(&mut self) {
        leave_world_parts(
            self.indoor_at.as_deref_mut(),
            self.tiles.as_deref_mut(),
            self.composite.as_deref_mut(),
            self.blip_lists.as_deref_mut(),
            self.in_world.as_deref_mut(),
        );
    }
}

/// [`MinimapWorldLeave::run`] for an exclusive edge.
pub(crate) fn leave_world(world: &mut World) {
    let _ = world.run_system_cached(|mut leave: MinimapWorldLeave| leave.run());
}

/// The leave's writes: the draw's last point and its dirty bits forgotten, so the next draw takes
/// its indoor verdict afresh (`0x57fbd9` -> `0x7f4e50`, `0x7f4eb9`); every tile handle closed
/// (`0x57fbf0`-`0x57fc2a`) and the interior composite target with it (`0x57fc36`); the landmark and object blip lists freed (`0x57fc5b`,
/// `0x57fc6d`-`0x57fc99`); and the draw stopped until the next world entry (`0x57fc9b`).
fn leave_world_parts(
    indoor_at: Option<&mut MinimapIndoorAt>,
    tiles: Option<&mut MinimapTileCache>,
    composite: Option<&mut composite::MinimapComposite>,
    blip_lists: Option<&mut blips::MinimapBlipLists>,
    in_world: Option<&mut MinimapInWorld>,
) {
    if let Some(at) = indoor_at {
        *at = MinimapIndoorAt::default();
    }
    if let Some(tiles) = tiles {
        *tiles = MinimapTileCache::default();
    }
    // Off, the composite drops its pool and the materials holding the tile textures.
    if let Some(composite) = composite {
        composite.active = false;
        composite.tiles.clear();
    }
    if let Some(lists) = blip_lists {
        lists.leave_world();
    }
    if let Some(flag) = in_world {
        flag.0 = false;
    }
}

/// The minimap's world entry after `PLAYER_ENTERING_WORLD` (`0x5281ae`): the draw resumes
/// (`0x5831c5`), then both zoom indices reload from `minimapZoom` and `minimapInsideZoom`
/// (`0x5831d5` -> `0x7f6730`) and `MINIMAP_UPDATE_ZOOM` fires (`0x7f6974`) with the `World` lent.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut flag) = world.get_resource_mut::<MinimapInWorld>() {
        flag.0 = true;
    }
    let Some(zoom) = world.get_resource::<MinimapZoom>() else {
        return;
    };
    let indices = [zoom.outdoor, zoom.inside];
    world.insert_resource(MinimapLiveZoom(indices));
    crate::ui_script::safe_world::raise(world, "MINIMAP_UPDATE_ZOOM", Vec::new());
}

/// A time set's minute tick in its handler, after the clock's own handler wrote it: the login set
/// (`0x7e28e0`) and `SMSG_GAMETIME_SET` (`0x7e2b40`) set the clock and tick the set minute
/// (`0x76d810` -> `0x76d740`); `SMSG_GAMETIME_UPDATE` (`0x7e29c0` -> `0x76d9a0`) ticks each minute
/// it skips, or re-ticks the minutes a clock ahead leads by.
fn on_clock_set(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    use benilla_protocol::SessionEvent;
    match ev {
        SessionEvent::TimeSpeed { .. } | SessionEvent::GameTimeSet(_) => set_game_clock(world),
        SessionEvent::GameTimeSync(_) => sync_game_clock(world),
        _ => {}
    }
}

/// The client game clock (`0xd37f98`: minute, hour, weekday, day, month, year), which only its
/// minute tick writes (`0x76d740`); `None` before the first time set.
#[derive(Resource, Default)]
pub(crate) struct ClientGameTime(Option<benilla_ui::script::WowTime>);

impl ClientGameTime {
    /// A clock already set, for a test that seats the time.
    #[cfg(test)]
    pub(crate) fn at(now: benilla_ui::script::WowTime) -> Self {
        Self(Some(now))
    }
}

/// The packet clock's time now, the one the client clock runs to.
fn server_now(world: &World) -> Option<benilla_ui::script::WowTime> {
    world
        .get_resource::<crate::net::ServerTime>()
        .and_then(|t| t.0)
        .map(|gt| gt.calendar_now())
}

/// One minute tick (`0x76d740`): the clock is written, then that minute's callbacks run, the
/// calendar's event alarms among them (`0x5b7910`), with the `World` lent.
fn tick_minute(world: &mut World, at: benilla_ui::script::WowTime) {
    if let Some(mut clock) = world.get_resource_mut::<ClientGameTime>() {
        clock.0 = Some(at);
    }
    crate::ui_script::safe_world::lend(world, |s| s.calendar_minute_tick(at));
}

/// The time set (`0x76d810`): the clock takes the packet's time and its minute is ticked.
fn set_game_clock(world: &mut World) {
    if let Some(now) = server_now(world) {
        tick_minute(world, now);
    }
}

/// The sync (`0x76d9a0`): a clock ahead is set back by its lead and ticked forward through it
/// (`0x76dae7`-`0x76dafa`); one behind runs to the packet's time a minute at a time.
fn sync_game_clock(world: &mut World) {
    let lead = world
        .get_resource::<crate::net::ServerTime>()
        .and_then(|t| t.0)
        .map_or(0, |gt| gt.lead_minutes());
    if lead > 0 {
        let Some(mut at) = server_now(world) else {
            return;
        };
        at.add_minutes(-lead);
        for _ in 0..lead {
            at.add_minutes(1);
            tick_minute(world, at);
        }
        return;
    }
    tick_game_clock(world);
}

/// The game clock's frame tick (`0x7e27f0` -> `0x76d900`), and a sync's forward run: each minute
/// the clock runs on to the packet clock's time is ticked on its own (`0x76d974`-`0x76d98b`,
/// `0x76dac0`-`0x76daca`), the minutes counted within a day (`0x76da48`-`0x76da61`), then the
/// packet's time is copied over the clock (`0x76dad9`). The first minute is a set's.
pub(crate) fn tick_game_clock(world: &mut World) {
    let Some(now) = server_now(world) else {
        return;
    };
    let Some(current) = world.get_resource::<ClientGameTime>().map(|c| c.0) else {
        return;
    };
    let Some(mut at) = current else {
        tick_minute(world, now);
        return;
    };
    if at == now {
        return;
    }
    if now.gt(&at) {
        let minutes = (now.hour_and_minutes() - at.hour_and_minutes()).rem_euclid(1440);
        for _ in 0..minutes {
            at.add_minutes(1);
            tick_minute(world, at);
        }
    }
    if let Some(mut clock) = world.get_resource_mut::<ClientGameTime>() {
        clock.0 = Some(now);
    }
}

/// The app half of the `<Minimap>` widget. The zone label feed is `crate::area`'s: the stock label
/// repaints on the `ZONE_CHANGED` family that pass fires.
pub(crate) struct MinimapPlugin;

impl Plugin for MinimapPlugin {
    fn build(&self, app: &mut App) {
        ping::register(app);
        {
            use crate::net::NetHandlerApp;
            use benilla_protocol::SessionEventKind as K;
            // After the net plugin's clock handler, which writes the clock they tick.
            app.net_handler(K::TimeSpeed, on_clock_set)
                .net_handler(K::GameTimeSet, on_clock_set)
                .net_handler(K::GameTimeSync, on_clock_set);
        }
        app.add_observer(on_cvar);
        app.add_systems(
            OnEnter(crate::char_select::ClientState::InWorld),
            init_game_mask,
        )
        // After the UI shutdown, as `0x52916d` follows `0x529163`.
        .add_systems(
            OnExit(crate::char_select::ClientState::InWorld),
            shutdown_game_mask.after(crate::ui_script::end_ui_session),
        );
        app.init_resource::<MinimapWidget>()
            .init_resource::<MinimapZoom>()
            .init_resource::<MinimapLiveZoom>()
            .init_resource::<MinimapRotate>()
            .init_resource::<MinimapTileCache>()
            .init_resource::<blips::MinimapBlipLists>()
            .init_resource::<blips::MinimapHoverSet>()
            .init_resource::<MinimapInside>()
            .init_resource::<MinimapIndoorAt>()
            .init_resource::<MinimapInWorld>()
            .init_resource::<MinimapPing>()
            .init_resource::<ClientGameTime>()
            .init_resource::<composite::MinimapComposite>()
            .add_systems(Startup, setup_minimap.after(AssetSet::Open))
            .add_systems(Startup, composite::setup_composite)
            .add_systems(
                PostUpdate,
                (
                    // Not in `LightingConsumeSet` though it reads `WowLighting`: at most one frame
                    // of late tint on a 140 px map, not worth a world API item.
                    // The draw, in the paint phase after the tick: it lends the `World` to its
                    // zoom event.
                    // The minimap's batch, the last of the build: it fills the append lane the
                    // build opened.
                    draw_minimap
                        .in_set(crate::ui_script::UiPaint)
                        .in_set(crate::game_loop::RenderStep::UiBatches)
                        .after(crate::ui_pass::OverlayClear),
                    // After the emit that fills it, so the blit never samples a frame-old target: the
                    // minimap's draw in the UI render (`0x495410`).
                    // Its strata (LOW) renders after the world frame's and before the panels'
                    // (`0x494f30` at `0x495456`, looped at `0x495461`).
                    composite::drive_composite
                        .in_set(crate::game_loop::RenderStep::UiRender)
                        .after(crate::ui_pass::UiQuadAppend)
                        .after(crate::raid_marks::drive_raid_marks)
                        .before(crate::portrait::ModelFrames),
                ),
            )
            // The client idle ticks the game time (`0x40334a` -> `0x7e27f0`).
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Client),
                tick_game_clock,
            );
    }
}

#[cfg(test)]
mod tests {
    use super::minimap_day_tint;

    /// A `SetZoom` on the held side runs the next update on a still point (`0x7f3b0d`,
    /// `0x7f5bb1`) but holds the verdict, whose writes that run skips (`0x7f5c47` -> `0x7f5d5b`);
    /// the other side's zoom runs nothing, and only a move re-takes it.
    #[test]
    fn a_zoom_change_on_the_held_side_runs_the_update_and_holds_the_verdict() {
        let mut held = super::MinimapIndoorAt::default();
        let at = (1.0, 2.0, 0);
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, false, || true),
            (true, true)
        );
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, false, || false),
            (true, false),
            "held, nothing runs"
        );
        assert_eq!(
            super::indoor_verdict(&mut held, at, 1, 3, false, || false),
            (true, false),
            "the outdoor zoom: nothing runs"
        );
        assert_eq!(
            super::indoor_verdict(&mut held, at, 1, 4, false, || false),
            (true, true),
            "the indoor zoom: the update runs, the verdict holds"
        );
        assert_eq!(
            super::indoor_verdict(&mut held, at, 1, 4, false, || false),
            (true, false),
            "the run cleared the zoom bit"
        );
        assert_eq!(
            super::indoor_verdict(&mut held, (1.5, 2.0, 0), 1, 4, false, || false),
            (false, true),
            "a move re-takes it"
        );
    }

    /// An interior tile still loading keeps the tile bit, so the update runs on a still point
    /// every draw, holding the verdict (`0x7f60dd`-`0x7f60e7`); once all land it stops (`0x7f610c`).
    #[test]
    fn a_loading_interior_tile_runs_the_update_on_a_still_point() {
        let mut held = super::MinimapIndoorAt::default();
        let at = (1.0, 2.0, 0);
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, false, || true),
            (true, true)
        );
        held.tiles_pending = true;
        for _ in 0..2 {
            assert_eq!(
                super::indoor_verdict(&mut held, at, 3, 3, false, || false),
                (true, true),
                "runs while a tile loads, the verdict held"
            );
        }
        held.tiles_pending = false;
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, false, || false),
            (true, false),
            "all landed: nothing runs"
        );
    }

    /// The gossip point's expiry runs the update on a still point (`0x7f5bec`), so its arrival
    /// clear can run, holding the verdict.
    #[test]
    fn the_gossip_expiry_runs_the_update_on_a_still_point() {
        let mut held = super::MinimapIndoorAt::default();
        let at = (1.0, 2.0, 0);
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, false, || false),
            (false, true)
        );
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, true, || true),
            (false, true),
            "runs, the verdict held"
        );
        assert_eq!(
            super::indoor_verdict(&mut held, at, 3, 3, false, || true),
            (false, false)
        );
    }

    fn approx(a: [f32; 3], b: [f32; 3]) {
        for c in 0..3 {
            assert!((a[c] - b[c]).abs() < 0.01, "{a:?} vs {b:?} @ {c}");
        }
    }

    #[test]
    fn full_white_light_leaves_tiles_at_full_brightness() {
        // Both bands white ⇒ tint white ⇒ the tile draws verbatim (the noon-ish bright case).
        approx(minimap_day_tint([1.0; 3], [1.0; 3]), [1.0; 3]);
    }

    #[test]
    fn default_light_dims_tiles_below_white() {
        // The reference's no-light default, ambient grey 0x40 (≈0.251) and diffuse white:
        // 0.25·1 + 0.75·lerp(0.251, 1, (64+96)/256=0.625) = 0.25 + 0.75·0.719 ≈ 0.789.
        let t = minimap_day_tint([0.251; 3], [1.0; 3]);
        approx(t, [0.789; 3]);
        assert!(t[0] < 0.95, "flat white would be too bright");
    }

    #[test]
    fn pitch_black_light_still_tints_partway_to_white() {
        // The +96 luma floor keeps the map dimly visible with no light: 0.75·(0+1·0.375) ≈ 0.28.
        approx(minimap_day_tint([0.0; 3], [0.0; 3]), [0.281; 3]);
    }
}

#[cfg(test)]
mod indoor_memo_tests {
    use super::IndoorMemo;
    use bevy::math::Vec3;

    /// The minimap draw's indoor edge (`0x7f5ba0`) writes the flag, then fires
    /// `MINIMAP_UPDATE_ZOOM` in the draw (`0x7f5d53`), so its listener's `GetZoom` reads the index
    /// for the new flag (`0x7f3b40`); a still flag fires nothing.
    #[test]
    fn the_indoor_edge_fires_the_zoom_event_with_the_new_index_read() {
        use benilla_ui::script::UiScript;
        use bevy::prelude::World;
        let mut world = World::new();
        world.init_resource::<super::MinimapInside>();
        world.insert_resource(super::MinimapLiveZoom([1, 4]));
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"
                Minimap = CreateFrame("Minimap", "Minimap")
                Seen = {}
                local f = CreateFrame("Frame")
                f:RegisterEvent("MINIMAP_UPDATE_ZOOM")
                f:SetScript("OnEvent", function() Seen[#Seen + 1] = Minimap:GetZoom() end)
            "#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        let seen = |w: &World| {
            w.non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(Seen, ',')")
                .unwrap()
        };
        super::note_indoor_flag(&mut world, false);
        assert_eq!(seen(&world), "", "no edge, no event");
        super::note_indoor_flag(&mut world, true);
        assert_eq!(
            seen(&world),
            "4",
            "indoors: the listener reads the indoor index"
        );
        super::note_indoor_flag(&mut world, true);
        super::note_indoor_flag(&mut world, false);
        assert_eq!(seen(&world), "4,1");
    }

    /// A sync that skips minutes ticks each one (`0x76dac0`-`0x76daca` -> `0x76d740`), so an event
    /// alarm on a skipped minute fires (`0x5b7910`); a frame with no new minute ticks nothing.
    #[test]
    fn a_forward_sync_ticks_each_minute_it_skips() {
        use benilla_ui::script::{
            CalendarEventRowView, CalendarInviteRefView, CalendarPlayerView, CalendarSnapshotView,
            CalendarWire, UiScript, WowTime,
        };
        use bevy::prelude::World;
        let at = |hour: i32, minute: i32| WowTime {
            minute,
            hour,
            weekday: 0,
            month_day: 24,
            month: 9,
            year: 26,
            flags: 0,
            tz_hours: 0,
        };
        let mut script = UiScript::new().unwrap();
        script.set_calendar_player(Some(CalendarPlayerView {
            guid: 0x10,
            level: 80,
            guild_id: 0,
            arena_teams: [0; 3],
            pvp_faction: 1,
            faction_group: 1,
        }));
        script.calendar_minute_tick(at(14, 40));
        // An accepted invite to 15:00, whose alarm is 14:45.
        script.calendar_packet(CalendarWire::SendCalendar(Box::new(CalendarSnapshotView {
            invites: vec![CalendarInviteRefView {
                event_id: 7,
                invite_id: 70,
                status: 1,
                rank: 0,
                invite_type: 0,
                inviter: 0x20,
            }],
            events: vec![CalendarEventRowView {
                event_id: 7,
                title: "Naxx".into(),
                event_type: 0,
                start: at(15, 0).encode(),
                flags: 0x1,
                texture: -1,
                creator: 0x20,
            }],
            server_now: 1_000_000,
            server_date: at(14, 40).encode(),
            ..Default::default()
        })));
        script
            .run(
                r#"
                Alarms = {}
                local f = CreateFrame("Frame")
                f:RegisterEvent("CALENDAR_EVENT_ALARM")
                f:SetScript("OnEvent", function(_, _, title, h, m)
                    Alarms[#Alarms + 1] = title .. "@" .. h .. ":" .. m
                end)
            "#,
            )
            .unwrap();
        let mut world = World::new();
        world.insert_non_send_resource(script);
        world.insert_resource(super::ClientGameTime(Some(at(14, 40))));
        let clock = crate::net::GameTime::new(14, 50, 0, crate::net::GameTime::MIN_SPEED)
            .dated(at(14, 50).encode(), 0);
        world.insert_resource(crate::net::ServerTime(Some(clock), clock.timescale()));
        super::sync_game_clock(&mut world);
        assert_eq!(
            world
                .resource::<super::ClientGameTime>()
                .0
                .map(|t| (t.hour, t.minute)),
            Some((14, 50))
        );
        let alarms = |w: &World| {
            w.non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(Alarms, ',')")
                .unwrap()
        };
        assert_eq!(alarms(&world), "Naxx@15:0", "the skipped 14:45 rang");
        super::tick_game_clock(&mut world);
        assert_eq!(alarms(&world), "Naxx@15:0", "no new minute, no tick");
    }

    /// A still object rays once; a move, a world stamp change, or dropping out of a frame rays again.
    #[test]
    fn a_still_blip_keeps_its_verdict_until_it_or_the_world_moves() {
        let mut memo = IndoorMemo::default();
        let rays = std::cell::Cell::new(0);
        let frame = |memo: &mut IndoorMemo, feet: Vec3, stamp: (u32, u64)| {
            memo.begin();
            memo.verdict(7, feet, stamp, |_| {
                rays.set(rays.get() + 1);
                true
            })
        };
        let here = Vec3::new(1.0, 2.0, 3.0);
        assert!(frame(&mut memo, here, (1, 1)));
        assert!(frame(&mut memo, here, (1, 1)));
        assert_eq!(rays.get(), 1, "still: one ray");
        frame(&mut memo, here + Vec3::X, (1, 1));
        assert_eq!(rays.get(), 2, "moved: rayed");
        frame(&mut memo, here + Vec3::X, (2, 1));
        assert_eq!(rays.get(), 3, "a building streamed: rayed");
        memo.begin(); // a frame the object is not a blip in
        frame(&mut memo, here + Vec3::X, (2, 1));
        assert_eq!(rays.get(), 4, "a frame away forgets it");
    }
}

#[cfg(test)]
mod mask_tests {
    use super::{MinimapMask, DEFAULT_MASK};
    use bevy::prelude::*;

    fn mask(world: &mut World) -> MinimapMask {
        let mut images = world.resource_mut::<Assets<Image>>();
        let current = Some(images.add(Image::default()));
        let solid = images.add(Image::default());
        MinimapMask { current, solid }
    }

    /// `SetMaskTexture` closes the old mask before the create and stores whatever it gives
    /// (`0x5838f3`, `0x58393a`): a file that does not load leaves the solid texture, not the old
    /// mask; an empty name creates nothing (`0x4b9760`), so no map draws (`0x581e89`).
    #[test]
    fn a_failed_load_replaces_the_mask_with_the_solid_texture() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let mut m = mask(&mut world);
        let addon = world.resource_mut::<Assets<Image>>().add(Image::default());
        assert!(m.create(r"Interface\Square", |_| Some(addon.clone())));
        assert_eq!(m.current.as_ref(), Some(&addon));
        assert!(!m.create(r"Interface\NoSuchMask", |_| None));
        assert_eq!(m.current.as_ref(), Some(&m.solid), "the old mask is gone");
        let mut asked = false;
        assert!(m.create("", |_| {
            asked = true;
            None
        }));
        assert!(!asked, "an empty name loads nothing");
        assert_eq!(m.current, None);
    }

    /// The game shutdown closes the mask (`0x52916d` -> `0x57bd90`) and the next game init creates
    /// the stock one (`0x52b7ce` -> `0x5832f0`, `0x583364`): an addon's mask does not outlive its
    /// session.
    #[test]
    fn the_game_edges_drop_an_addon_mask_for_the_stock_one() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let mut m = mask(&mut world);
        let addon = world.resource_mut::<Assets<Image>>().add(Image::default());
        m.create(r"Interface\Square", |_| Some(addon.clone()));
        world.insert_resource(m);
        world.run_system_cached(super::shutdown_game_mask).unwrap();
        assert_eq!(world.resource::<MinimapMask>().current, None);
        let stock = world.resource_mut::<Assets<Image>>().add(Image::default());
        let mut asked = None;
        world
            .resource_mut::<MinimapMask>()
            .create(DEFAULT_MASK, |p| {
                asked = Some(p.to_string());
                Some(stock.clone())
            });
        assert_eq!(asked.as_deref(), Some(r"Textures\MinimapMask"));
        assert_eq!(world.resource::<MinimapMask>().current, Some(stock));
    }

    /// An addon's `SetBlipTexture` atlas lasts its session: the game init draws the stock one again.
    #[test]
    fn the_game_init_restores_the_stock_blip_atlas() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let mut images = world.resource_mut::<Assets<Image>>();
        let stock = images.add(Image::default());
        let addon = images.add(Image::default());
        world.insert_resource(super::MinimapAssets {
            translate: Default::default(),
            arrow: None,
            poi: None,
            rim_arrows: Default::default(),
            object_icons: Some(addon),
            stock_object_icons: Some(stock.clone()),
            party_blips: None,
            vehicle_icons: Default::default(),
            forms: None,
        });
        world.run_system_cached(super::init_game_mask).unwrap();
        assert_eq!(
            world.resource::<super::MinimapAssets>().object_icons,
            Some(stock)
        );
    }

    /// `SetBlipTexture` stores whatever the create gives (`0x583eee`): an atlas that loads, or for
    /// a file that does not, the solid green (`0x4b98de`), so each object blip draws a green cell.
    #[test]
    fn a_blip_atlas_that_fails_to_load_draws_the_solid_green() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let m = mask(&mut world);
        let mut images = world.resource_mut::<Assets<Image>>();
        let stock = images.add(Image::default());
        let addon = images.add(Image::default());
        let mut assets = super::MinimapAssets {
            translate: Default::default(),
            arrow: None,
            poi: None,
            rim_arrows: Default::default(),
            object_icons: Some(stock.clone()),
            stock_object_icons: Some(stock),
            party_blips: None,
            vehicle_icons: Default::default(),
            forms: None,
        };
        assets.set_object_icons(Some(addon.clone()), &m);
        assert_eq!(assets.object_icons, Some(addon));
        assets.set_object_icons(None, &m);
        assert_eq!(
            assets.object_icons,
            Some(m.solid.clone()),
            "the green, not no blips"
        );
    }

    /// The minimap's world leave runs in the game UI's world leave (`0x528cc4` -> `0x57fbd0`), the sweep a `/reload` and a cross-map worldport also run, not at the game shutdown: the held indoor point is forgotten (`0x7f4e50`), the tile handles close (`0x57fbf0`-`0x57fc2a`) with the composite target (`0x57fc36`) and the draw stops (`0x57fc9b`), with the mask kept (closed only at `0x52916d`); the world entry resumes the draw (`0x5831c5`). The worldport's load, the reload and the logout run it as one exclusive leave.
    #[test]
    fn the_world_leave_sweep_resets_the_minimap_until_the_next_entry() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<Messages<crate::ui_script::WorldLeaveSweepMessage>>();
        let mut m = mask(&mut world);
        let stock = world.resource_mut::<Assets<Image>>().add(Image::default());
        m.create(DEFAULT_MASK, |_| Some(stock.clone()));
        world.insert_resource(m);
        world.insert_resource(crate::minimap::MinimapIndoorAt {
            held: Some(((1.0, 2.0, 0), true, 3)),
            tiles_pending: true,
        });
        world.insert_resource(crate::minimap::MinimapInWorld(true));
        let tile = world.resource_mut::<Assets<Image>>().add(Image::default());
        let mut cache = super::MinimapTileCache {
            map_id: Some(0),
            interior_stem: Some("stem".into()),
            ..Default::default()
        };
        cache.tiles.insert((32, 48), Some(tile.clone()));
        cache.interior.insert((0, 0, 0), Some(tile));
        world.insert_resource(cache);
        world.insert_resource(super::composite::MinimapComposite {
            active: true,
            tiles: Vec::new(),
        });
        let mut armed = crate::ui_script::LeavingWorldArmed::default();
        armed.arm();
        world.insert_resource(armed);
        assert!(crate::ui_script::run_leave_world_sweep(&mut world));
        let at = world.resource::<crate::minimap::MinimapIndoorAt>();
        assert_eq!(at.held, None);
        assert!(!at.tiles_pending, "the dirty bits clear");
        let cache = world.resource::<super::MinimapTileCache>();
        assert!(
            cache.tiles.is_empty() && cache.interior.is_empty(),
            "every tile handle closes, so the next entry loads them afresh"
        );
        assert_eq!((cache.map_id, cache.interior_stem.as_deref()), (None, None));
        assert!(
            !world
                .resource::<super::composite::MinimapComposite>()
                .active,
            "the composite target closes with them"
        );
        assert!(
            !world.resource::<crate::minimap::MinimapInWorld>().0,
            "the draw stops"
        );
        assert_eq!(
            world.resource::<MinimapMask>().current,
            Some(stock.clone()),
            "the mask stays to the game shutdown"
        );
        super::enter_world(&mut world);
        assert!(
            world.resource::<crate::minimap::MinimapInWorld>().0,
            "the entry resumes it"
        );
    }

    /// The compass's mask test reads the slot at the call (`0x581e89`): an empty `SetMaskTexture`
    /// leaves none, a failed load leaves the solid texture, which counts as a mask.
    #[test]
    fn the_mask_test_reads_the_slot_at_the_call() {
        use bevy::ecs::system::SystemState;
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let m = mask(&mut world);
        world.insert_resource(m);
        let mut live = SystemState::<super::MinimapLive>::new(&mut world);
        assert!(live.get_mut(&mut world).has_mask());
        world.resource_mut::<MinimapMask>().create("", |_| None);
        assert!(!live.get_mut(&mut world).has_mask());
        world
            .resource_mut::<MinimapMask>()
            .create(r"Interface\NoSuchMask", |_| None);
        assert!(live.get_mut(&mut world).has_mask());
        world.remove_resource::<MinimapMask>();
        assert!(!live.get_mut(&mut world).has_mask(), "no slot, no mask");
    }

    /// 12340's entry copies the CVar's int raw (`0x7f695f`), which `0x7f3b90` then reads its tables
    /// past (docs/DEVIATIONS.md, "Bugs in 12340"): ours clamps it as `SetZoom` does, unsigned
    /// against 5 (`0x7f3afb`), so -1 lands on 5 as `SetZoom(-1)` does.
    #[test]
    fn a_zoom_cvar_past_the_tables_clamps_as_setzoom_does() {
        assert_eq!(super::zoom_index(9.0), 5);
        assert_eq!(super::zoom_index(-1.0), 5);
        assert_eq!(super::zoom_index(2.9), 2);
        assert_eq!(super::zoom_index(0.0), 0);
    }

    /// The world entry (`0x7f6730`) copies both zoom CVars into the live indices, then fires
    /// `MINIMAP_UPDATE_ZOOM` (`0x7f6974`), whose listener's `GetZoom` reads the copied index.
    #[test]
    fn the_world_entry_reloads_the_zoom_then_fires_its_event() {
        use benilla_ui::script::UiScript;
        let mut world = World::new();
        world.insert_resource(super::MinimapZoom {
            outdoor: 5,
            inside: 1,
        });
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"
                Minimap = CreateFrame("Minimap", "Minimap")
                Seen = {}
                local f = CreateFrame("Frame")
                f:RegisterEvent("MINIMAP_UPDATE_ZOOM")
                f:SetScript("OnEvent", function() Seen[#Seen + 1] = Minimap:GetZoom() end)
            "#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        super::enter_world(&mut world);
        assert_eq!(
            world
                .non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(Seen, ',')")
                .unwrap(),
            "5"
        );
    }

    /// `GetPlayerFacing` (`0x60a490`) and the minimap (`0x57c6a0`, `0x581e80`) fall back to the
    /// active camera's own facing and position when the followed guid does not resolve to a held
    /// object, never our body, and `GetPlayerFacing` answers `None` (0) with no camera (`0x60a494`).
    #[test]
    fn unheld_followed_subject_falls_back_to_camera_pose_not_body() {
        use bevy::ecs::system::SystemState;

        let mut world = World::new();
        // No player, no camera → None (0).
        let mut live = SystemState::<super::MinimapLive>::new(&mut world);
        assert_eq!(live.get_mut(&mut world).camera_target_facing(None), None);

        // Player at facing 1.0, camera at facing 2.5 and pos (10, 20, 30), following unheld subject.
        let mut player = crate::player::Player::default();
        player.turn_aim(1.0);
        player.pos = Vec3::new(1.0, 2.0, 3.0);
        world.insert_resource(player);
        world.insert_resource(crate::player::ViewSubject {
            remote: None,
            unheld_subject: true,
            camera_pose: Some(crate::player::CameraPose {
                position: Vec3::new(10.0, 20.0, 30.0),
                facing: 2.5,
            }),
        });
        assert_eq!(
            live.get_mut(&mut world).camera_target_facing(None),
            Some(2.5)
        );
        let (draw_pt, indoor_pt) = super::minimap_view_points(
            Vec3::new(1.0, 2.0, 3.0),
            Some(world.resource::<crate::player::ViewSubject>()),
            None,
        );
        assert_eq!(draw_pt, Vec3::new(10.0, 20.0, 30.0));
        assert_eq!(indoor_pt, Vec3::new(1.0, 2.0, 3.0));

        // Unheld subject with no camera at all → None (0), not body.
        world
            .resource_mut::<crate::player::ViewSubject>()
            .camera_pose = None;
        assert_eq!(live.get_mut(&mut world).camera_target_facing(None), None);

        // Held remote subject → remote facing and position for both draw and indoor query.
        let dummy = world.spawn_empty().id();
        world.insert_resource(crate::player::ViewSubject {
            remote: Some(crate::player::RemoteView {
                entity: dummy,
                feet: Vec3::new(50.0, 60.0, 70.0),
                pivot_height: 1.5,
                facing: 4.0,
            }),
            unheld_subject: false,
            camera_pose: Some(crate::player::CameraPose {
                position: Vec3::new(10.0, 20.0, 30.0),
                facing: 2.5,
            }),
        });
        assert_eq!(
            live.get_mut(&mut world).camera_target_facing(None),
            Some(4.0)
        );
        let (draw_pt, indoor_pt) = super::minimap_view_points(
            Vec3::new(1.0, 2.0, 3.0),
            Some(world.resource::<crate::player::ViewSubject>()),
            None,
        );
        assert_eq!(draw_pt, Vec3::new(50.0, 60.0, 70.0));
        assert_eq!(indoor_pt, Vec3::new(50.0, 60.0, 70.0));
    }

    /// The world map arrows' facing (`0x5449f0`): the active camera's target guid is held
    /// (`0x544a9d`-`0x544abc`, mask 1) and its facing is copied; an unheld target leaves the
    /// facing alone (`0x544ac7`). A held remote subject answers its own facing, an unheld one
    /// nothing, and the player's only while the player object is held.
    #[test]
    fn camera_target_object_facing_reads_the_held_camera_target() {
        use bevy::ecs::system::SystemState;

        let mut world = World::new();
        let mut live = SystemState::<super::MinimapLive>::new(&mut world);
        let mut player = crate::player::Player::default();
        player.turn_aim(1.0);
        world.insert_resource(player);
        let subject = |remote, unheld_subject| crate::player::ViewSubject {
            remote,
            unheld_subject,
            camera_pose: Some(crate::player::CameraPose {
                position: Vec3::new(10.0, 20.0, 30.0),
                facing: 2.5,
            }),
        };

        // The player is the camera's target: its facing only while the player object is held.
        world.insert_resource(subject(None, false));
        assert_eq!(
            live.get_mut(&mut world).camera_target_object_facing(true),
            Some(1.0)
        );
        assert_eq!(
            live.get_mut(&mut world).camera_target_object_facing(false),
            None,
            "an unheld target leaves the facing alone"
        );

        // A held remote subject answers its own facing, whatever the player object.
        let remote_entity = world.spawn_empty().id();
        world.insert_resource(subject(
            Some(crate::player::RemoteView {
                entity: remote_entity,
                feet: Vec3::ZERO,
                pivot_height: 1.5,
                facing: 4.0,
            }),
            false,
        ));
        assert_eq!(
            live.get_mut(&mut world).camera_target_object_facing(false),
            Some(4.0)
        );

        // An unheld subject answers nothing, even with the player object held.
        world.insert_resource(subject(None, true));
        assert_eq!(
            live.get_mut(&mut world).camera_target_object_facing(true),
            None
        );

        // No player object: the held target still does not resolve.
        world.remove_resource::<crate::player::Player>();
        world.insert_resource(subject(None, false));
        assert_eq!(
            live.get_mut(&mut world).camera_target_object_facing(true),
            None
        );
    }
}
