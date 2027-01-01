//! A character body's appearance inputs: its look ([`CharLook`]), its worn display ids
//! ([`WornEquip`]) and its per-appearance materials ([`build_char_skin_materials`]).

use benilla_formats::{CharSkinSlot, ComponentContext, ComponentLook, ModelBlend};
use benilla_protocol::EntityKind;
use bevy::prelude::*;

use super::super::frame_scene::CreatureDress;
use benilla_assets::materials::WowModelMaterial;
use benilla_session::net::{NetEntity, ObjectStore};

use super::super::skin_composite::BodyAtlas;
use super::super::{DisplayModel, EntityPart, SkinComposites, SkinKey, SkinSections};

/// A character-model body's appearance, from the wire or from its display's
/// CreatureDisplayInfoExtra row; it drives both the geoset selection and the skin materials.
pub(super) struct CharLook {
    pub(super) race: u8,
    pub(super) sex: u8,
    /// The class, 0 where the reference's component gets none (a corpse, a baked NPC).
    pub(super) class: u8,
    /// skinColor: keys the composite and the extra-skin BLP (tauren fur, M2 type 8), which a baked
    /// NPC atlas does not cover.
    pub(super) skin: u8,
    pub(super) face: u8,
    pub(super) hair_style: u8,
    pub(super) hair_color: u8,
    pub(super) facial_hair: u8,
    pub(super) body: BodySkin,
}

/// The body-skin atlas source for a [`CharLook`].
pub(super) enum BodySkin {
    /// Composited live from CharSections, cached per appearance: a player, or an NPC row with no
    /// bake name.
    Composite,
    /// A character-model NPC's shipped atlas under `Textures\BakedNpcTextures\`
    /// (CreatureDisplayInfoExtra field 18), loaded as is, never re-baked.
    Baked(String),
}

/// A net entity's character look; `None` unless its display is a character-model body. A
/// player's comes from its [`super::super::Equipment`] look where it carries one, so the barber
/// shop's preview and a `PLAYER_BYTES` change dress the body as its gear does.
#[allow(clippy::too_many_arguments)] // every look source a unit can have
pub(super) fn resolve_char_look(
    net: &NetEntity,
    dm: Option<&DisplayModel>,
    entity: Entity,
    stores: &Query<&ObjectStore>,
    mirror: Option<&super::super::mirror_image::MirrorLookOf>,
    equipment: Option<&super::super::Equipment>,
    tables: LookTables,
    given: FrameDress,
) -> Option<CharLook> {
    // The look follows the display, not the entity kind: the display's own appearance row first,
    // the wire's only for a character body without one, as the reference's race and sex getters
    // answer. A druid form is a plain creature model and has no look.
    let d = dm?;
    // A model frame's look, its frame's: the dressing room's component takes the look as given
    // (`0x4dfda0` at `0x598ad0`-`0x598afe`, then `0x4e9d50(desc, 2)` at `0x598b04`), context 2,
    // which admits every row. Not built: a choice naming no row at all is wrapped onto one there
    // (`0x4e9daf`, `0x4e9e17`); a live unit's look always names one, so it is taken as given.
    if let Some(l) = given.look {
        return Some(CharLook {
            race: l.race,
            sex: l.sex,
            class: l.class,
            skin: l.skin,
            face: l.face,
            hair_style: l.hair_style,
            hair_color: l.hair_color,
            facial_hair: l.facial_hair,
            body: BodySkin::Composite,
        });
    }
    // A frame's creature: `PlayerModel`'s builds no component (`0x9600e0`), the dressing room's
    // only for an extra row with a bake name (`0x598c77`).
    match given.creature {
        Some(CreatureDress::Skins) => return None,
        Some(CreatureDress::Extra)
            if d.npc_appearance
                .as_ref()
                .is_none_or(|n| n.bake_name.is_none()) =>
        {
            return None
        }
        _ => {}
    }
    // A clone's caster look comes first, ahead of the display's own row (`0x73014a`).
    if let Some(m) = mirror.and_then(|m| m.for_display(net.display_id)) {
        return Some(tables.validated(CharLook {
            race: m.race,
            sex: m.sex,
            class: m.class,
            skin: m.skin,
            face: m.face,
            hair_style: m.hair_style,
            hair_color: m.hair_color,
            facial_hair: m.facial_hair,
            body: BodySkin::Composite,
        }));
    }
    if let Some(npc) = d.npc_appearance.as_ref() {
        // The unit's `UNIT_FIELD_BYTES_0` class (`0x71d06c`); a baked atlas gets none (`0x730363`).
        let class = match npc.bake_name {
            Some(_) => 0,
            None => stores
                .get(entity)
                .ok()
                .and_then(|s| s.0.unit_class())
                .unwrap_or(0),
        };
        return Some(CharLook {
            race: npc.race,
            sex: npc.sex,
            class,
            skin: npc.skin,
            face: npc.face,
            hair_style: npc.hair_style,
            hair_color: npc.hair_color,
            facial_hair: npc.facial_hair,
            body: match &npc.bake_name {
                Some(name) => BodySkin::Baked(name.clone()),
                None => BodySkin::Composite,
            },
        });
    }
    // A corpse's look is its own `CORPSE_FIELD_BYTES_1/_2` snapshot from death, never the owner's
    // `PLAYER_BYTES`; a bone pile has none, and the reference skips it early.
    if net.kind == EntityKind::Corpse && d.is_character_body {
        let look = super::super::corpse::corpse_char_look(stores.get(entity).ok())?;
        // The corpse's fields carry no class, and its component keeps 0 (`0x4dfda0`).
        return Some(CharLook {
            race: look.race,
            sex: look.sex,
            class: 0,
            skin: look.skin,
            face: look.face,
            hair_style: look.hair_style,
            hair_color: look.hair_color,
            facial_hair: look.facial_hair,
            body: BodySkin::Composite,
        });
    }
    if net.kind == EntityKind::Player && d.is_character_body {
        // Race and sex from `UNIT_FIELD_BYTES_0`. vmangos leaves an all-zero field out of the
        // create mask (`Object.cpp:1149`), and an absent field is 0, so each customization byte
        // defaults to 0.
        let s = &stores.get(entity).ok()?.0;
        let [skin, face, hair_style, hair_color, facial_hair] =
            equipment.and_then(|e| e.look).unwrap_or([
                s.player_skin().unwrap_or(0),
                s.player_face().unwrap_or(0),
                s.player_hair_style().unwrap_or(0),
                s.player_hair_color().unwrap_or(0),
                s.player_facial_hair().unwrap_or(0),
            ]);
        return Some(tables.validated(CharLook {
            race: s.unit_race()?,
            sex: s.unit_gender()?,
            class: s.unit_class().unwrap_or(0),
            skin,
            face,
            hair_style,
            hair_color,
            facial_hair,
            body: BodySkin::Composite,
        }));
    }
    None
}

/// What a model frame gave its unit to be dressed in, beside its display: a look of its own, or
/// how a creature display is dressed. Both empty for a world unit and a frame's copy of one.
#[derive(Clone, Copy, Default)]
pub(super) struct FrameDress<'a> {
    pub(super) look: Option<&'a super::super::frame_scene::FrameLook>,
    pub(super) creature: Option<&'a CreatureDress>,
}

/// The tables the component check reads; either absent, a look stands as sent.
#[derive(Clone, Copy, Default)]
pub(super) struct LookTables<'a> {
    pub(super) sections: Option<&'a SkinSections>,
    pub(super) characters: Option<&'a super::super::Characters>,
}

impl LookTables<'_> {
    /// A player's look through the component check, context 1 (`0x71d19c`, a mirror image's at
    /// `0x73052b`): a skin, face, hair or facial-hair choice its row's flags refuse becomes the
    /// n-th valid one. An NPC's context 2 admits every row; a corpse's component skips the check.
    fn validated(self, look: CharLook) -> CharLook {
        let (Some(sections), Some(characters)) = (self.sections, self.characters) else {
            return look;
        };
        let checked = sections.tables.validate_look(
            ComponentLook {
                race: look.race,
                sex: look.sex,
                class: look.class,
                skin: look.skin,
                face: look.face,
                hair_style: look.hair_style,
                hair_color: look.hair_color,
                facial_hair: look.facial_hair,
            },
            ComponentContext::World,
            characters.0.facial_hair_styles(look.race, look.sex),
        );
        CharLook {
            skin: checked.skin,
            face: checked.face,
            hair_style: checked.hair_style,
            hair_color: checked.hair_color,
            facial_hair: checked.facial_hair,
            ..look
        }
    }
}

impl CharLook {
    /// Whether the eyes glow, geoset 1703 ([`benilla_formats::CharSections::eye_glow`]); a Death
    /// Knight's do without the tables.
    pub(super) fn eye_glow(&self, sections: Option<&SkinSections>) -> bool {
        match sections {
            Some(s) => s
                .tables
                .eye_glow(self.race, self.sex, self.class, self.face, self.skin),
            None => self.class == 6,
        }
    }
}

/// The `mpq://` URL of a baked NPC atlas under `Textures\BakedNpcTextures\`.
fn baked_npc_url(bake_name: &str) -> String {
    format!(
        "mpq://textures/bakednpctextures/{}",
        bake_name.replace('\\', "/").to_ascii_lowercase()
    )
}

/// The worn display ids behind a character body's geoset selection and, for a player, its region
/// composite; all zero, the naked body, for anything without a look.
#[derive(Default)]
pub(super) struct WornEquip {
    /// Shirt, chest, belt, pants, boots, wrist, gloves, tabard (bodyslots 2 to 9).
    pub(super) bodyslots: [u32; 8],
    pub(super) cloak: u32,
    pub(super) helm: u32,
    /// The wearer's guild emblem, a player's only: CreatureDisplayInfoExtra has no guild column,
    /// so an NPC's tabard keeps its own art.
    pub(super) emblem: Option<benilla_formats::GuildEmblem>,
    pub(super) tabard_preview: bool,
}

pub(super) fn resolve_worn_equip(
    net: &NetEntity,
    equipment: Option<&super::super::Equipment>,
    dm: Option<&DisplayModel>,
) -> WornEquip {
    match net.kind {
        // A corpse's `Equipment` comes from its 19 `CORPSE_FIELD_ITEM` slots, already
        // ItemDisplayInfo ids.
        EntityKind::Player | EntityKind::Corpse => equipment
            .map(|e| WornEquip {
                bodyslots: e.bodyslots,
                cloak: e.cloak,
                helm: e.helm,
                emblem: e.emblem,
                tabard_preview: e.tabard_preview,
            })
            .unwrap_or_default(),
        // A clone wears its caster's displays and an item-swapped NPC its own row's with the swap,
        // the only units given an `Equipment`.
        EntityKind::Unit if equipment.is_some() => equipment
            .map(|e| WornEquip {
                bodyslots: e.bodyslots,
                cloak: e.cloak,
                helm: e.helm,
                emblem: e.emblem,
                tabard_preview: false,
            })
            .unwrap_or_default(),
        // An NPC wears its CreatureDisplayInfoExtra columns, ItemDisplayInfo ids by item slot: 2 to
        // 9 the armor, 0 the helm and 10 the cape, each added as a player's item (`0x730210`).
        EntityKind::Unit => dm
            .and_then(|d| d.npc_appearance.as_ref())
            .map(|npc| WornEquip {
                bodyslots: std::array::from_fn(|i| npc.equipment[i + 2]),
                cloak: npc.cape,
                helm: npc.equipment[0],
                emblem: None,
                tabard_preview: false,
            })
            .unwrap_or_default(),
        _ => WornEquip::default(),
    }
}

/// The worn geoset selectors for a set of display ids, the inputs of the reference's geoset
/// branches B1 to B8: each row's geoset columns, the cloak group and the helm's hide-mask rows.
/// `tabard_preview` (B6) is set only while the tabard designer is open, as in the reference.
pub(in crate::units::entities) fn equip_geosets(
    displays: Option<&super::super::ItemDisplays>,
    bodyslots: &[u32; 8],
    cloak: u32,
    helm: u32,
    tabard_preview: bool,
) -> benilla_formats::EquipGeosets {
    let mut eg = benilla_formats::EquipGeosets {
        tabard_preview,
        ..Default::default()
    };
    if let Some(d) = displays {
        let mut worn: [Option<&benilla_formats::ItemDisplay>; 8] = [None; 8];
        for (i, id) in bodyslots.iter().enumerate() {
            if *id != 0 {
                worn[i] = d.catalog.get(*id);
                eg.bodyslots[i] = worn[i].map(|row| row.geoset_groups);
            }
        }
        // B3's gate is the ArmLower tile's occupancy in the composite plan, not a worn chest.
        eg.forearm_dressed = benilla_formats::forearm_dressed(&worn);
        if cloak != 0 {
            eg.cloak = d.catalog.get(cloak).map(|row| row.geoset_groups[0]);
        }
        if helm != 0 {
            // Only a display naming a head model hides hair, facial hair and ears: NPC head columns
            // can name model-less rows that still carry a full hide mask.
            eg.helm_vis = d
                .catalog
                .get(helm)
                .and_then(benilla_formats::ItemDisplay::worn_helm_vis);
        }
    }
    eg
}

/// One character slot's material set: (steady, interior-matte, fade blend, interior-bake,
/// interior-bake blend, depth-prime twin), shared by every body of one look.
pub(super) type MatQuint = (
    Handle<WowModelMaterial>,
    Handle<WowModelMaterial>,
    Handle<WowModelMaterial>,
    Handle<WowModelMaterial>,
    Handle<WowModelMaterial>,
    Option<Handle<WowModelMaterial>>,
);

/// `(body, hair, object, skin_extra)`, body and extra skin as (single-sided, two-sided) pairs; a
/// slot is `None` for an absent row (a bald style, a non-fur race) or missing tables.
pub(super) type CharSkinMaterials = (
    Option<(MatQuint, MatQuint)>,
    Option<MatQuint>,
    Option<MatQuint>,
    (Option<MatQuint>, Option<MatQuint>),
);

/// The `WOW_PROBE_SHARED_SKIN` pricing lever.
fn shared_skin_probe() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_PROBE_SHARED_SKIN").is_some())
}

/// The composite a look wears: `None` for a baked NPC atlas, which is never composited.
pub(super) fn skin_key(
    look: &CharLook,
    // The armor ids paint only a live composite; a baked NPC atlas already carries its gear.
    equip: [u32; 8],
    // Painted over a tabard whose display asks for it; `None` leaves the tabard's own art.
    emblem: Option<benilla_formats::GuildEmblem>,
    tabard_preview: bool,
) -> Option<SkinKey> {
    let BodySkin::Composite = look.body else {
        return None;
    };
    let face = look.face;
    // `WOW_PROBE_SHARED_SKIN` prices a shared body material and is never a look: one key for every
    // body lets Bevy's batcher instance them.
    if shared_skin_probe() {
        return Some(SkinKey {
            race: 1,
            sex: 0,
            skin: 0,
            face: 0,
            facial_hair: 0,
            hair_style: 0,
            hair_color: 0,
            equip: [0; 8],
            emblem: None,
            tabard_preview: false,
        });
    }
    Some(SkinKey {
        race: look.race,
        sex: look.sex,
        skin: look.skin,
        face,
        facial_hair: look.facial_hair,
        hair_style: look.hair_style,
        hair_color: look.hair_color,
        equip,
        emblem,
        tabard_preview,
    })
}

/// What `key`'s composite reads, from the tables and the worn displays' rows.
pub(in crate::units::entities) fn composite_plan(
    key: &SkinKey,
    sections: &SkinSections,
    displays: Option<&super::super::ItemDisplays>,
) -> Option<benilla_formats::CompositePlan> {
    let mut worn: [Option<&benilla_formats::ItemDisplay>; 8] = [None; 8];
    if let Some(catalog) = displays.map(|d| &d.catalog) {
        for (i, id) in key.equip.iter().enumerate() {
            if *id != 0 {
                worn[i] = catalog.get(*id);
            }
        }
    }
    sections.tables.composite_plan(
        key.race,
        key.sex,
        key.skin,
        key.face,
        key.facial_hair,
        key.hair_style,
        key.hair_color,
        worn,
        key.emblem,
        key.tabard_preview,
    )
}

/// A world body's atlas. A baked NPC skin loads as is and is never waited on; a composited one is
/// cached, or running off the main thread, started here on a miss. Without the tables the body
/// stays untextured.
pub(super) fn body_atlas(
    look: &CharLook,
    key: Option<SkinKey>,
    displays: Option<&super::super::ItemDisplays>,
    sections: Option<&SkinSections>,
    composites: &mut SkinComposites,
    asset_server: &AssetServer,
) -> BodyAtlas {
    if let BodySkin::Baked(name) = &look.body {
        return BodyAtlas::Ready(Some(asset_server.load::<Image>(baked_npc_url(name))));
    }
    match (key, sections) {
        (Some(key), Some(sections)) => {
            composites.request(key, sections, || composite_plan(&key, sections, displays))
        }
        _ => BodyAtlas::Ready(None),
    }
}

/// [`body_atlas`] composited on this thread on a miss ([`SkinComposites::force`]): the previews, whose
/// composite the reference forces, a re-dress of a standing body and a rig-heal rebuild.
pub(super) fn forced_body_atlas(
    look: &CharLook,
    key: Option<SkinKey>,
    displays: Option<&super::super::ItemDisplays>,
    sections: Option<&SkinSections>,
    composites: &mut SkinComposites,
    asset_server: &AssetServer,
    images: &mut Assets<Image>,
) -> Option<Handle<Image>> {
    if let BodySkin::Baked(name) = &look.body {
        return Some(asset_server.load::<Image>(baked_npc_url(name)));
    }
    let (key, sections) = (key?, sections?);
    composites.force(
        key,
        sections,
        || composite_plan(&key, sections, displays),
        images,
    )
}

/// Build a character body's per-appearance materials: the body atlas ([`body_atlas`]), the hair,
/// the cape and the extra skin, each at its batches' own blend and sidedness from `parts`. Without
/// the tables or the light buffer, parts keep their built material.
pub(super) fn build_char_skin_materials(
    look: &CharLook,
    body_tex: Option<Handle<Image>>,
    cloak: u32,
    displays: Option<&super::super::ItemDisplays>,
    sections: Option<&SkinSections>,
    parts: &[EntityPart],
    asset_server: &AssetServer,
    mats: &mut benilla_world::model_render::M2BatchMaterials,
) -> CharSkinMaterials {
    let (Some(sections), true) = (sections, mats.ready()) else {
        return (None, None, None, (None, None));
    };
    // The engine's variant set in `MatQuint` order.
    let quint = |v: benilla_world::model_render::BatchVariants| {
        (
            v.steady,
            v.interior,
            v.fade_blend,
            v.interior_bake,
            v.interior_bake_blend,
            v.zfill,
        )
    };

    // A single-sided and a two-sided set, chosen per batch by its own M2 `0x04`: the robe skirt
    // (geoset 1302) is authored two-sided, the closed body is not.
    let body = body_tex.map(|tex| {
        (
            quint(
                mats.char_variants(tex.clone(), ModelBlend::Opaque, false)
                    .expect("light buffer checked at entry"),
            ),
            quint(
                mats.char_variants(tex, ModelBlend::Opaque, true)
                    .expect("light buffer checked at entry"),
            ),
        )
    });

    // The hair texture (M2 type 6) also dresses the facial hair of races whose beards are
    // geometry, so it resolves through `hair_mesh_texture`'s bald fallback: a bald orc has a beard.
    let hair = sections
        .tables
        .hair_mesh_texture(look.race, look.sex, look.hair_style, look.hair_color)
        .and_then(|path| {
            let hair_part = parts
                .iter()
                .find(|p| p.char_slot == Some(CharSkinSlot::Hair))?;
            let tex = asset_server.load::<Image>(format!(
                "mpq://{}",
                path.replace('\\', "/").to_ascii_lowercase()
            ));
            mats.char_variants(tex, hair_part.blend, hair_part.two_sided)
                .map(&quint)
        });

    // The cape: the cloak's ItemDisplayInfo `model_texture[0]`, a BLP under
    // `Item\ObjectComponents\Cape\`, on the body's type-2 batches.
    let object = (cloak != 0)
        .then_some(())
        .and_then(|()| displays?.catalog.get(cloak)?.model_texture[0].as_deref())
        .and_then(|tex_name| {
            let part = parts
                .iter()
                .find(|p| p.char_slot == Some(CharSkinSlot::Object))?;
            let tex = asset_server.load::<Image>(format!(
                "mpq://item/objectcomponents/cape/{}.blp",
                tex_name.to_ascii_lowercase()
            ));
            mats.char_variants(tex, part.blend, part.two_sided)
                .map(&quint)
        });

    // The extra skin (tauren fur, M2 type 8): CharSections section 0 `TextureName[1]` by
    // skinColor, loaded plain as the reference does, never composited. Its batches are an opaque
    // single-sided core and alpha-cut two-sided fringe cards, so one set per sidedness.
    let skin_extra = sections
        .tables
        .skin_extra_texture(look.race, look.sex, look.skin)
        .map_or((None, None), |path| {
            let tex = asset_server.load::<Image>(format!(
                "mpq://{}",
                path.replace('\\', "/").to_ascii_lowercase()
            ));
            let mut quint_for = |two_sided: bool| {
                let part = parts.iter().find(|p| {
                    p.char_slot == Some(CharSkinSlot::SkinExtra) && p.two_sided == two_sided
                })?;
                mats.char_variants(tex.clone(), part.blend, part.two_sided)
                    .map(&quint)
            };
            (quint_for(false), quint_for(true))
        });

    (body, hair, object, skin_extra)
}
