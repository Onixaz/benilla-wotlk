//! The capture scenarios: named deterministic viewpoints (camera eye and look in raw WoW coords,
//! pinned game minute, optional lighting-matrix subject) and the golden table. Data only.

/// A named deterministic capture viewpoint: where the camera stands and looks, and the game minute.
#[derive(Clone, Copy)]
pub(super) struct Scenario {
    pub(super) name: &'static str,
    /// The `Map.dbc` id the coords belong to, since raw WoW coords repeat on every continent;
    /// `None` leaves the `$WOW_MAP` knob to decide, for the instruments that go anywhere.
    pub(super) map: Option<u32>,
    /// Camera eye, raw WoW coords `(x, y, z)`.
    pub(super) eye: [f32; 3],
    /// Camera look-at target, raw WoW coords.
    pub(super) look: [f32; 3],
    /// Game minute of day (`0..1440`), pinning the time-of-day lighting.
    pub(super) minute: u32,
    /// The lighting-matrix subject spawned before the shot ([`super::subject`]).
    pub(super) subject: Option<Subject>,
}

/// One cell of the lighting matrix: a creature or GameObject spawned through the live path at
/// `at` ([`SubjectKind`], the note above [`SUBJECT_SUN`]).
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Subject {
    pub(super) kind: SubjectKind,
    /// Where the subject stands, raw WoW coords: its feet, not its body centre.
    pub(super) at: [f32; 3],
}

/// What the lighting matrix puts in frame: both spawn with a streamed entity's component set,
/// differing only in `EntityKind`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum SubjectKind {
    /// The Timber Wolf (entry 69, display 604).
    Creature,
    /// `World\SkillActivated\Containers\TreasureChest01.mdx` (`GameObjectDisplayInfo` 259) at its
    /// closed rest pose.
    Chest,
}

/// The on-demand Northshire framings at the Human start (`SPAWN_XY` (-8949.95, -132.49), ground
/// ≈ 83.5): a ground overlook down at terrain and the Abbey, and a sky view up at the dome.
pub(super) const GROUND_EYE: [f32; 3] = [-8980.0, -160.0, 110.0];
pub(super) const GROUND_LOOK: [f32; 3] = [-8949.95, -132.49, 84.0];
pub(super) const SKY_EYE: [f32; 3] = [-8980.0, -160.0, 112.0];
pub(super) const SKY_LOOK: [f32; 3] = [-8740.0, 80.0, 168.0]; // horizon in the lower third

// Farmhouse compass looks: an ordinary building shows defects the Abbey is immune to.
pub(super) const HOUSE_EYE: [f32; 3] = [-9439.1, 71.2, 68.0];

/// `Map.dbc` ids the golden spots stand on.
pub(super) const MAP_AZEROTH: u32 = 0;
pub(super) const MAP_KALIMDOR: u32 = 1;
pub(super) const MAP_DEEPRUN_TRAM: u32 = 369;
pub(super) const MAP_NORTHREND: u32 = 571;

/// Wyrmrest Temple (`wyrmrest-noon`), placed at (3546.6, 273.1, 9.2): its west face from 90 yd,
/// close enough that the fog leaves the walls and terraces readable.
pub(super) const WYRMREST_EYE: [f32; 3] = [3456.0, 273.0, 215.0];
pub(super) const WYRMREST_LOOK: [f32; 3] = [3546.6, 273.1, 190.0];

/// A glue-screen capture: a login-side screen with no world, camera or map, sharing only the
/// shutter with [`Scenario`]. Not in the golden sweep; capturable by name.
#[derive(Clone, Copy)]
pub(super) struct GlueScenario {
    pub(super) name: &'static str,
    pub(super) screen: GlueScreen,
    /// The preview's race, sex and class ids, unless `WOW_CHARCREATE_PICK` names others
    /// (`WOW_CHARCREATE_PICK=6,0,11 WOW_CAPTURE=glue-charcreate` is the tauren stage).
    pub(super) pick: Option<(u8, u8, u8)>,
}

/// Which glue screen a [`GlueScenario`] photographs. The select screen needs a roster and is not
/// here.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GlueScreen {
    /// Character creation: the `UI_*` backdrop scene's rig lighting and per-race fog, the preview
    /// body in its starting outfit, the stock panel.
    CharCreate,
    /// The login screen, `UI_MainMenu` behind the account form. Its backdrop is the narrowest of
    /// the seven scenes, so a wide window (`WOW_WIN=2560x1440`) reaches its edges first.
    Login,
    /// The realm list over the login screen, fed a list in two categories
    /// (`super::realm_list`).
    RealmList,
}

/// The glue scenarios: character creation as a human male warrior, the race the reference's own
/// screenshots use, the login screen, and the realm list's category tabs over it.
pub(super) const GLUE_SCENARIOS: &[GlueScenario] = &[
    GlueScenario {
        name: super::glue_create::NAME,
        screen: GlueScreen::CharCreate,
        pick: Some((1, 0, 1)),
    },
    GlueScenario {
        name: "glue-login",
        screen: GlueScreen::Login,
        pick: None,
    },
    GlueScenario {
        name: super::realm_list::NAME,
        screen: GlueScreen::RealmList,
        pick: None,
    },
];

/// The golden baseline: two spots at noon and at night, Elwynn water and a Felwood hollow on
/// Kalimdor, their coordinates recorded with `/shot` (`benilla-config/shots.txt`). Held small on
/// purpose: a viewpoint being worked on belongs in [`ON_DEMAND`], capturable by name.
pub(super) const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "water-noon",
        map: Some(MAP_AZEROTH),
        eye: WATER_EYE,
        look: WATER_LOOK,
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "water-night",
        map: Some(MAP_AZEROTH),
        eye: WATER_EYE,
        look: WATER_LOOK,
        minute: 0,
        subject: None,
    },
    Scenario {
        name: "felwood-noon",
        map: Some(MAP_KALIMDOR),
        eye: FELWOOD_EYE,
        look: FELWOOD_LOOK,
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "felwood-night",
        map: Some(MAP_KALIMDOR),
        eye: FELWOOD_EYE,
        look: FELWOOD_LOOK,
        minute: 0,
        subject: None,
    },
];

/// The Northshire overlook, north-east of the Abbey looking at it: terrain, trees, the Abbey WMO,
/// stained glass, props.
pub(super) const OVERLOOK_EYE: [f32; 3] = [-8955.0, -98.5, 91.1];
pub(super) const OVERLOOK_LOOK: [f32; 3] = [-8912.9, -125.4, 87.7];

/// The Elwynn river south-east of Northshire: open water, the shoreline blend, a murloc camp, fog.
pub(super) const WATER_EYE: [f32; 3] = [-9527.0, -310.6, 70.8];
pub(super) const WATER_LOOK: [f32; 3] = [-9499.4, -351.3, 61.4];

/// The Lion's Pride Inn common room at Goldshire: the hearth's MOCV-alpha self-illumination, a
/// daylight window, the chandelier, props; it exercises portal culling, the interior bake, MOLT
/// point lights and WMO props.
///
/// The camera must stand over a floor face: over a floorless pocket the portal cull's down-ray
/// reads outside and culls the containing group.
pub(super) const INN_EYE: [f32; 3] = [-9471.4, 39.4, 59.9];
pub(super) const INN_LOOK: [f32; 3] = [-9458.8, -7.5, 48.2];

/// An Elwynn rail fence across the sun's shadow boundary at 10:24: one span in sun, one in shade,
/// so both states of the MCSH sun term share one frame and only their difference carries the shot.
/// The fence is a doodad, whose shade is baked per vertex rather than ramped by `entity_shade`.
pub(super) const FENCE_EYE: [f32; 3] = [-9511.9, -4.0, 61.9];
pub(super) const FENCE_LOOK: [f32; 3] = [-9552.0, 18.6, 42.4];

/// A Felwood hollow on Kalimdor: the root mat, emissive `felwoodmushroom` doodads, a sludge pool
/// (a liquid type no other golden shot has), the zone's green fog and light. Its ADT tile
/// (`33_24`) exists in Azeroth too, empty.
pub(super) const FELWOOD_EYE: [f32; 3] = [4060.9, -944.3, 256.8];
pub(super) const FELWOOD_LOOK: [f32; 3] = [4014.0, -954.4, 242.9];

// ---------------------------------------------------------------------------------------------
// The lighting matrix: one subject, three lanes, two sides.
//
// The golden spots hold no creature or GameObject, so these cells cover the object light path.
// The three positions are the three lanes an object's light can take, found with
// `WOW_LIGHT_AT`/`WOW_LIGHT_GRID` (`wmo_portal::audit::light_probe`):
//
//   SUN    (-9500, 56)      terrain z 56.48  MCSH false  exterior-on-terrain, sun term at full
//   SHADE  (-9500, 44)      terrain z 55.95  MCSH true   exterior-on-terrain, sun term dimmed
//   INDOOR (-9469.4, 31.9)  no terrain       zone-text indoor 5, interior bake group 05, no sun
//
// SUN and SHADE differ only in the baked shadow bit `entity_shade` ramps on (2.5 lit, 0.5
// shadowed). The lighting sun sits near azimuth 45° (`sun::follow`): `front` puts the camera on
// that bearing, facing the lit side, `rear` opposite. Every cell frames its subject identically,
// so a diff is about light.

/// Lighting-matrix subject positions, the feet, raw WoW coords.
pub(super) const SUBJECT_SUN: [f32; 3] = [-9500.0, 56.0, 56.48];
pub(super) const SUBJECT_SHADE: [f32; 3] = [-9500.0, 44.0, 55.95];
pub(super) const SUBJECT_INDOOR: [f32; 3] = [-9469.4, 31.9, 57.9];

/// Every other named viewpoint, capturable by name (`WOW_CAPTURE=<name>`) but not in the sweep.
pub(super) const ON_DEMAND: &[Scenario] = &[
    // ---- The Deeprun Tram's undersea tube (map 369) ----
    // The one shipped map with no `Light.dbc` row, not even the falloff-0 global maps 0 and 1
    // carry, so its atmosphere is the WMO's own MFOG (record 2: RGB(30,53,100), end 236.1 yd,
    // start scalar 0.05); and a global (WDT `MODF`) WMO.
    //
    // Do not baseline it: server-less, no group of the WMO reaches the frame, so the shot is the
    // bare sky dome from any eye, though the live client draws the map. Kept as the reproducer.
    Scenario {
        name: "tram-undersea",
        map: Some(MAP_DEEPRUN_TRAM),
        eye: TRAM_EYE,
        look: TRAM_LOOK,
        minute: 720,
        subject: None,
    },
    // ---- The Tainted Scar, Blasted Lands ----
    // Looking up across the crater, mostly sky. The zone's `LightParams` 36 has cloud density
    // 0.85 (Elwynn 0.50), so the cloud layer's colour is the sky: the cloud-palette reproducer.
    Scenario {
        name: "tainted-scar-noon",
        map: Some(MAP_AZEROTH),
        eye: SCAR_EYE,
        look: SCAR_LOOK,
        minute: 720,
        subject: None,
    },
    // ---- Wyrmrest Temple, Dragonblight ----
    // A root under MOHD 0x2 and 0x8 (`Wyrmrest.wmo`, flags 0xf): its MOCV is authored near-black
    // and is light added under the unified law, so read as the 1.12 multiplier the temple is black.
    Scenario {
        name: "wyrmrest-noon",
        map: Some(MAP_NORTHREND),
        eye: WYRMREST_EYE,
        look: WYRMREST_LOOK,
        minute: 720,
        subject: None,
    },
    // ---- Out of the baseline sweep ----
    // `chest-shade-{front,rear}` are not reproducible (two runs of one build: MAE 2.721 / 2.649,
    // ~7.8 % of pixels).
    Scenario {
        name: "overlook-noon",
        map: Some(MAP_AZEROTH),
        eye: OVERLOOK_EYE,
        look: OVERLOOK_LOOK,
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "overlook-night",
        map: Some(MAP_AZEROTH),
        eye: OVERLOOK_EYE,
        look: OVERLOOK_LOOK,
        minute: 0,
        subject: None,
    },
    // No `inn-night`: hearth and candles light the room, so the clock barely reaches it (MAE
    // 0.198 against `inn-noon`).
    Scenario {
        name: "inn-noon",
        map: Some(MAP_AZEROTH),
        eye: INN_EYE,
        look: INN_LOOK,
        minute: 720,
        subject: None,
    },
    // At 10:24, not noon: the shadow boundary is the subject, and at noon it slides off the rails.
    Scenario {
        name: "fence-shadowline-day",
        map: Some(MAP_AZEROTH),
        eye: FENCE_EYE,
        look: FENCE_LOOK,
        minute: 624,
        subject: None,
    },
    // The shadow bit is baked and present at every hour; the night frame pins how much of the shade
    // term survives once the ambient and moon palette carry the frame.
    Scenario {
        name: "fence-shadowline-night",
        map: Some(MAP_AZEROTH),
        eye: FENCE_EYE,
        look: FENCE_LOOK,
        minute: 0,
        subject: None,
    },
    Scenario {
        name: "creature-sun-front",
        map: Some(MAP_AZEROTH),
        eye: [-9496.46, 59.54, 58.28],
        look: [-9500.00, 56.00, 57.28],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Creature,
            at: SUBJECT_SUN,
        }),
    },
    Scenario {
        name: "creature-sun-rear",
        map: Some(MAP_AZEROTH),
        eye: [-9503.54, 52.46, 58.28],
        look: [-9500.00, 56.00, 57.28],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Creature,
            at: SUBJECT_SUN,
        }),
    },
    Scenario {
        name: "creature-shade-front",
        map: Some(MAP_AZEROTH),
        eye: [-9496.46, 47.54, 57.75],
        look: [-9500.00, 44.00, 56.75],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Creature,
            at: SUBJECT_SHADE,
        }),
    },
    Scenario {
        name: "creature-shade-rear",
        map: Some(MAP_AZEROTH),
        eye: [-9503.54, 40.46, 57.75],
        look: [-9500.00, 44.00, 56.75],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Creature,
            at: SUBJECT_SHADE,
        }),
    },
    Scenario {
        name: "creature-indoor-front",
        map: Some(MAP_AZEROTH),
        eye: [-9466.57, 34.73, 59.70],
        look: [-9469.40, 31.90, 58.70],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Creature,
            at: SUBJECT_INDOOR,
        }),
    },
    Scenario {
        name: "creature-indoor-rear",
        map: Some(MAP_AZEROTH),
        eye: [-9472.23, 29.07, 59.70],
        look: [-9469.40, 31.90, 58.70],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Creature,
            at: SUBJECT_INDOOR,
        }),
    },
    Scenario {
        name: "chest-sun-front",
        map: Some(MAP_AZEROTH),
        eye: [-9496.82, 59.18, 57.98],
        look: [-9500.00, 56.00, 56.93],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Chest,
            at: SUBJECT_SUN,
        }),
    },
    Scenario {
        name: "chest-sun-rear",
        map: Some(MAP_AZEROTH),
        eye: [-9503.18, 52.82, 57.98],
        look: [-9500.00, 56.00, 56.93],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Chest,
            at: SUBJECT_SUN,
        }),
    },
    Scenario {
        name: "chest-shade-front",
        map: Some(MAP_AZEROTH),
        eye: [-9496.82, 47.18, 57.45],
        look: [-9500.00, 44.00, 56.40],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Chest,
            at: SUBJECT_SHADE,
        }),
    },
    Scenario {
        name: "chest-shade-rear",
        map: Some(MAP_AZEROTH),
        eye: [-9503.18, 40.82, 57.45],
        look: [-9500.00, 44.00, 56.40],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Chest,
            at: SUBJECT_SHADE,
        }),
    },
    // Not reproducible (two runs of one build: front MAE 1.551 / 9.2 % of pixels, rear 0.529 /
    // 7.6 %): the whole body shifts brightness in registration, so the GameObject's interior light
    // lane does not converge by the shutter, while the creature at the same spot is bit-identical.
    Scenario {
        name: "chest-indoor-front",
        map: Some(MAP_AZEROTH),
        eye: [-9466.85, 34.45, 59.40],
        look: [-9469.40, 31.90, 58.35],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Chest,
            at: SUBJECT_INDOOR,
        }),
    },
    Scenario {
        name: "chest-indoor-rear",
        map: Some(MAP_AZEROTH),
        eye: [-9471.95, 29.35, 59.40],
        look: [-9469.40, 31.90, 58.35],
        minute: 720,
        subject: Some(Subject {
            kind: SubjectKind::Chest,
            at: SUBJECT_INDOOR,
        }),
    },
    Scenario {
        name: "house-north",
        map: Some(MAP_AZEROTH),
        eye: HOUSE_EYE,
        look: [-9389.1, 71.2, 58.0],
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "house-south",
        map: Some(MAP_AZEROTH),
        eye: HOUSE_EYE,
        look: [-9489.1, 71.2, 58.0],
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "house-west",
        map: Some(MAP_AZEROTH),
        eye: HOUSE_EYE,
        look: [-9439.1, 121.2, 58.0],
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "house-east",
        map: Some(MAP_AZEROTH),
        eye: HOUSE_EYE,
        look: [-9439.1, 21.2, 58.0],
        minute: 720,
        subject: None,
    },
    // At midnight the SIDN night fraction (`grade.x`) is 1.0, so the MOMT 0x10 window glow is live;
    // every other WMO scenario sits before the 20:30 ramp.
    Scenario {
        name: "house-north-midnight",
        map: Some(MAP_AZEROTH),
        eye: HOUSE_EYE,
        look: [-9389.1, 71.2, 58.0],
        minute: 0,
        subject: None,
    },
    // The inn kitchen: its hearth carries the building's strongest MOCV-alpha bake, α≈100 at the
    // firebox (group-local (-32.9, 1.5, 2), world ≈ (-9461.7, -8.4, 58) per MODF uid 71414 on tile
    // 31,49, origin (-9464.25, 24.39, 56.53), rot -97°). Over a floor face, as for `INN_EYE`; the
    // reference culls a floorless pocket's group the same way.
    Scenario {
        name: "inn-interior",
        map: Some(MAP_AZEROTH),
        eye: [-9463.3, 4.4, 58.8],
        look: [-9462.1, -5.6, 58.5],
        minute: 720,
        subject: None,
    },
    Scenario {
        name: "northshire-dusk",
        map: Some(MAP_AZEROTH),
        eye: GROUND_EYE,
        look: GROUND_LOOK,
        minute: 1170, // 19:30, warm dusk light and fog
        subject: None,
    },
    Scenario {
        name: "northshire-sky-noon",
        map: Some(MAP_AZEROTH),
        eye: SKY_EYE,
        look: SKY_LOOK,
        minute: 720, // day sky-dome gradient + fog horizon
        subject: None,
    },
    Scenario {
        name: "northshire-sky-dusk",
        map: Some(MAP_AZEROTH),
        eye: SKY_EYE,
        look: SKY_LOOK,
        minute: 1170, // dusk dome warp + low sun + stars emerging
        subject: None,
    },
    // Straight into the sun at 17:30 (elevation ≈30°, azimuth 45°, clear of the Northshire ridge)
    // with the view lerp at max: the 20-unit sunGlare quad must fade off with no hard edge.
    Scenario {
        name: "northshire-sun-flare",
        map: Some(MAP_AZEROTH),
        eye: SKY_EYE,
        look: [-8797.0, 23.0, 264.0], // eye + 300·(elev 30°, az 45°), the sun at 17:30
        minute: 1050,
        subject: None,
    },
    // The moon rising at 22:44 (azimuth 45°, elevation ≈15°): the disc rises edge-first behind the
    // ridge (per-pixel terrain occlusion), and no glare ring shows, the moon dnCurve being zero
    // until 22:45.
    Scenario {
        name: "northshire-moonrise",
        map: Some(MAP_AZEROTH),
        eye: SKY_EYE,
        look: [-8775.0, 45.0, 190.0], // eye + 300·(elev 15°, az 45°), the moon at 22:44
        minute: 1364,
        subject: None,
    },
    // Midnight, moon overhead (azimuth 45°, elevation 55°), dnCurve 1.0, star curve 1.0: the disc
    // and its glare ring at full strength over the star field.
    Scenario {
        name: "northshire-moon-halo",
        map: Some(MAP_AZEROTH),
        eye: SKY_EYE,
        look: [-8858.0, -38.0, 358.0], // eye + 300·(elev 55°, az 45°), the moon at 00:00
        minute: 0,
        subject: None,
    },
    // The `.tele Stormwind` spot (vmangos `game_tele`: -8833.38, 628.63, 94.01, o=1.065) at head
    // height into the Trade District: the city-scale perf scene, the whole city WMO resident.
    Scenario {
        name: "stormwind",
        map: Some(MAP_AZEROTH),
        eye: [-8833.38, 628.63, 96.0],
        look: [-8809.1, 672.3, 94.0],
        minute: 720,
        subject: None,
    },
];

/// The Deeprun Tram tube (`tram-undersea`). The Subway WMO is the map's global `MODF` at the
/// origin with identity rotation, so these are also its model-space coords.
pub(super) const TRAM_EYE: [f32; 3] = [-2.44, -1250.0, -120.0];
pub(super) const TRAM_LOOK: [f32; 3] = [-2.44, -1400.0, -118.0];

/// The Tainted Scar (`tainted-scar-noon`): the eye is `.go xyz -11892.70 -2647.08 -4.68`
/// (`game_tele TheTaintedScar`) lifted clear of the crater floor, looking north 25° up, since the
/// rim hides the dome from a level look; the ridge sits low in the frame as the control.
pub(super) const SCAR_EYE: [f32; 3] = [-11892.7, -2647.1, 20.0];
pub(super) const SCAR_LOOK: [f32; 3] = [-11792.7, -2647.1, 66.6];
