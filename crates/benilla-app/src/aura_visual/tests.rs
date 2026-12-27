//! Tests for the aura-state CharProc layer over shipped kit rows (`benilla-extract charprocs`), so
//! a schema or column-order regression shows as a wrong number, not a silent nothing.

use std::collections::HashMap;

use benilla_formats::{
    char_proc_type, CharProc, SpellVisualCatalog, VisualKit, VisualStages, KIT_CHAR_PROCS,
};

use super::*;
use crate::creature_anim::SpellVisuals;

// ── The shipped chains ───────────────────────────────────────────────────────────────────────────

/// Stealth rank 1 → `SpellVisual` 184 → state kit 312: proc 7 and proc 14 at 0.3, nothing else.
const STEALTH: u32 = 1784;
const STEALTH_VISUAL: u32 = 184;
const STEALTH_KIT: u32 = 312;
/// The ghost aura → visual 886 → kit 989: proc 1 tint `9222653.0` (`0x8CB9FD`) and proc 14 at 0.5.
const GHOST: u32 = 8326;
const GHOST_VISUAL: u32 = 886;
const GHOST_KIT: u32 = 989;
/// Ice Block → `SpellVisual` 4325 → state kit 3709: proc 1 tint `9074175.0` and proc 11 at 0.0.
const ICE_BLOCK: u32 = 11958;
const ICE_BLOCK_VISUAL: u32 = 4325;
const ICE_BLOCK_KIT: u32 = 3709;

fn proc(ty: i32, param0: f32) -> CharProc {
    CharProc {
        ty,
        params: [param0, 0.0, 0.0, 0.0],
    }
}

fn proc_kit(procs: &[CharProc]) -> VisualKit {
    let mut slots = [None; KIT_CHAR_PROCS];
    for (slot, p) in slots.iter_mut().zip(procs) {
        *slot = Some(*p);
    }
    VisualKit {
        char_proc_slots: slots,
        ..Default::default()
    }
}

// ── The dispatch ─────────────────────────────────────────────────────────────────────────────────

/// [`node_for`] follows the client's proc jump table: 14 alpha, 1 tint, 11 rate, else no node.
#[test]
fn the_dispatch_names_only_the_verified_procs() {
    assert_eq!(
        node_for(proc(char_proc_type::ALPHA, 0.3)),
        Some(AuraNode::Alpha(0.3, 0.0)),
        "the sneak family's 0.3 rides params[0]"
    );
    assert_eq!(
        node_for(proc(char_proc_type::ALPHA, 0.0)),
        Some(AuraNode::Alpha(0.0, 0.0)),
        "kit 5129's 0.0 is a real value, not an absent one"
    );
    // 9222653 is 0x8CB9FD, the ghost's blue-white; the client ORs on the opaque byte.
    assert_eq!(
        node_for(proc(char_proc_type::TINT, 9_222_653.0)),
        Some(AuraNode::Tint([0x8C, 0xB9, 0xFD])),
    );
    // 65280 is 0x00FF00, the poison state kit's green.
    assert_eq!(
        node_for(proc(char_proc_type::TINT, 65_280.0)),
        Some(AuraNode::Tint([0x00, 0xFF, 0x00])),
    );
    // Proc 11's rate passes on unexamined to the bone speed setter.
    assert_eq!(
        node_for(proc(char_proc_type::ANIM_RATE, 0.0)),
        Some(AuraNode::AnimRate(0.0)),
        "the freeze family's rate rides params[0]"
    );
    assert_eq!(
        node_for(proc(char_proc_type::ANIM_RATE, 8_947_848.0)),
        Some(AuraNode::AnimRate(8_947_848.0)),
    );
    // Types on shipped state kits whose mechanism is untraced get no node, so none arms a kit.
    for ty in [2, 7, 8, 13] {
        assert_eq!(node_for(proc(ty, 1.0)), None, "type {ty} is unmodelled");
    }
}

// ── The target and the ramp ──────────────────────────────────────────────────────────────────────

/// The target is `baseAlpha` times the head (newest) node's factor alone.
#[test]
fn the_target_is_base_times_the_newest_node() {
    let mut n = AuraNodes::new(1.0);
    assert_eq!(n.target(), 1.0, "no nodes → opaque");

    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    assert!((n.target() - 0.3).abs() < 1e-6);

    install(&mut n, GHOST, 0, &[AuraNode::Alpha(0.5, 0.0)], 0.0);
    assert!(
        (n.target() - 0.5).abs() < 1e-6,
        "the newest node is the term"
    );

    n.alpha.retain(|(s, ..)| *s != GHOST);
    n.retarget(0.0);
    assert!((n.target() - 0.3).abs() < 1e-6);

    // A translucent display's base (128/255) scales the head term, or stands alone with no node.
    let mut half = AuraNodes::new(1.0);
    half.base = 128.0 / 255.0;
    install(&mut half, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    assert!((half.target() - (128.0 / 255.0) * 0.3).abs() < 1e-6);
    half.alpha.clear();
    half.retarget(0.0);
    assert!((half.target() - 128.0 / 255.0).abs() < 1e-6);
}

/// A display swap's base change ([`refresh_base_alpha`]) rides the same ramp.
#[test]
fn a_base_change_rides_the_same_ramp() {
    let wolf = 102.0 / 255.0;
    let mut n = AuraNodes::new(1.0);
    n.base = wolf;
    n.retarget(0.0);
    assert!((n.tick(0.0) - 1.0).abs() < 1e-6, "starts where it was");
    assert!(
        (n.tick(AURA_ALPHA_FADE_SECS) - wolf).abs() < 1e-6,
        "arrives"
    );
    assert!(n.translucent());

    n.base = 1.0;
    n.retarget(AURA_ALPHA_FADE_SECS);
    assert!((n.from - wolf).abs() < 1e-6);
    assert!((n.tick(2.0 * AURA_ALPHA_FADE_SECS) - 1.0).abs() < 1e-6);
    assert!(!n.translucent(), "settled opaque again");
}

/// Nodes are keyed by spell id (`node+0x18`): a re-applied aura replaces its node.
#[test]
fn re_arming_the_same_spell_replaces_its_node() {
    let mut n = AuraNodes::new(1.0);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    assert_eq!(n.alpha.len(), 1);
    assert!((n.target() - 0.3).abs() < 1e-6);
}

/// A 1000 ms linear alpha fade both ways (`0x743e10`), retargeted from the live value.
#[test]
fn the_ramp_eases_over_one_second_both_ways() {
    let mut n = AuraNodes::new(1.0);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);

    assert!((n.tick(0.0) - 1.0).abs() < 1e-6, "t=0 is still opaque");
    // Linear ramp: halfway is 0.5 of the way from 1.0 to 0.3 (= 0.65).
    let half = n.tick(0.5);
    assert!(
        (half - 0.65).abs() < 1e-6,
        "linear ramp, 0.65 at 500 ms (got {half})"
    );
    assert!(
        (n.tick(AURA_ALPHA_FADE_SECS) - 0.3).abs() < 1e-6,
        "arrived at 1000 ms"
    );
    assert!((n.tick(5.0) - 0.3).abs() < 1e-6, "and clamps past the end");
    assert!(n.translucent());

    n.alpha.clear();
    n.retarget(AURA_ALPHA_FADE_SECS);
    assert!((n.from - 0.3).abs() < 1e-6, "ramps from the live value");
    assert!((n.to - 1.0).abs() < 1e-6);
    assert!((n.tick(2.0 * AURA_ALPHA_FADE_SECS) - 1.0).abs() < 1e-6);
    assert!(!n.translucent(), "settled opaque again");

    let mut m = AuraNodes::new(1.0);
    install(&mut m, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    let mid = m.tick(0.7);
    m.alpha.clear();
    m.retarget(0.7);
    assert!((m.from - mid).abs() < 1e-6);
}

/// `0x744030`: a target equal to the live alpha settles there with no ramp.
#[test]
fn a_retarget_to_the_live_value_settles_with_no_ramp() {
    let mut n = AuraNodes::new(1.0);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    n.tick(AURA_ALPHA_FADE_SECS);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 10.0);
    assert!(!n.fading(10.0), "same as the live alpha → no ramp");
    assert!((n.tick(10.0) - 0.3).abs() < 1e-6, "and stays arrived");
}

/// `0x744030` compares with the live alpha, not the ramp's end: the same target mid-ramp restarts
/// the ramp from where it is, over the full duration.
#[test]
fn a_retarget_mid_ramp_restarts_from_the_live_value() {
    let mut n = AuraNodes::new(1.0);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    let half = AURA_ALPHA_FADE_SECS / 2.0;
    let mid = n.tick(half);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], half);
    assert_eq!(n.started, half);
    assert!((n.from - mid).abs() < 1e-6);
    assert!(n.fading(half + AURA_ALPHA_FADE_SECS * 0.9));
    assert!((n.tick(half + AURA_ALPHA_FADE_SECS) - 0.3).abs() < 1e-6);
}

/// Proc 1's nodes link at the head of `unit+0xce0`, so the newest aura's tint applies.
#[test]
fn the_tint_head_node_is_the_newest_installed() {
    let mut n = AuraNodes::new(1.0);
    assert_eq!(n.head_tint(), None);
    install(&mut n, GHOST, 0, &[AuraNode::Tint([0x8C, 0xB9, 0xFD])], 0.0);
    install(&mut n, 12881, 0, &[AuraNode::Tint([0x00, 0xFF, 0x00])], 0.0);
    assert_eq!(n.head_tint(), Some([0x00, 0xFF, 0x00]));
    n.tint.retain(|(s, _)| *s != 12881);
    assert_eq!(n.head_tint(), Some([0x8C, 0xB9, 0xFD]));
    assert_eq!(n.target(), 1.0, "a tint node is not an alpha term");
}

// ── The watcher → drain edge ─────────────────────────────────────────────────────────────────────

fn app_with_chains() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<crate::creature_anim::SpellKitFx>();
    app.add_message::<crate::creature_anim::spell_visual::StateDoneKit>();
    app.add_message::<crate::net::FieldChanged>();
    app.add_message::<crate::creature_anim::SpellKitSound>();
    app.add_message::<AuraProc>();
    app.add_message::<crate::creature_anim::ChainProcPlay>()
        .add_message::<crate::creature_anim::ChannelSpellLeft>()
        .add_message::<crate::entities::DisplaySwapped>()
        .add_message::<crate::creature_anim::SpellKitShake>()
        .add_message::<crate::weapon_trail::TrailArm>()
        .add_message::<crate::creature_anim::SpellEffectClear>()
        .add_message::<crate::creature_anim::KitEffectClear>()
        .add_message::<crate::creature_anim::UnitEffectClear>();
    app.init_resource::<crate::net::GuidIndex>();
    app.add_message::<crate::creature_anim::BaseAnimRecompute>();
    app.add_message::<crate::creature_anim::AnimKitEffectAdd>();
    app.add_message::<crate::creature_anim::SheathRequest>();
    app.add_message::<BodyProcPlay>();
    app.init_resource::<benilla_world::model_render::FarSideTwins>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                STEALTH_VISUAL,
                VisualStages {
                    state: STEALTH_KIT,
                    ..Default::default()
                },
            ),
            (
                GHOST_VISUAL,
                VisualStages {
                    state: GHOST_KIT,
                    ..Default::default()
                },
            ),
            (
                ICE_BLOCK_VISUAL,
                VisualStages {
                    state: ICE_BLOCK_KIT,
                    ..Default::default()
                },
            ),
        ]),
        HashMap::from([
            // Kit 312's shipped order: the unmodelled proc 7 must not shadow proc 14 after it.
            (
                STEALTH_KIT,
                proc_kit(&[proc(7, 1.0), proc(char_proc_type::ALPHA, 0.3)]),
            ),
            (
                GHOST_KIT,
                proc_kit(&[
                    proc(char_proc_type::TINT, 9_222_653.0),
                    proc(char_proc_type::ALPHA, 0.5),
                ]),
            ),
            (
                ICE_BLOCK_KIT,
                proc_kit(&[
                    proc(char_proc_type::TINT, 9_074_175.0),
                    proc(char_proc_type::ANIM_RATE, 0.0),
                ]),
            ),
        ]),
    )));
    app.insert_resource(crate::ui_action::Spells {
        catalog: benilla_formats::SpellCatalog::from_displays(HashMap::from([
            (
                STEALTH,
                benilla_formats::SpellDisplay {
                    visual: STEALTH_VISUAL,
                    ..Default::default()
                },
            ),
            (
                GHOST,
                benilla_formats::SpellDisplay {
                    visual: GHOST_VISUAL,
                    ..Default::default()
                },
            ),
            (
                ICE_BLOCK,
                benilla_formats::SpellDisplay {
                    visual: ICE_BLOCK_VISUAL,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::ui_action::Spells::empty_for_tests()
    });
    app.add_systems(
        Update,
        (
            crate::creature_anim::arm_aura_state_fx_for_test,
            drain_aura_procs,
        )
            .chain(),
    );
    app
}

fn app_with_tint_channel() -> App {
    let mut app = app_with_chains();
    app.init_resource::<benilla_world::instance_tint::InstanceTints>();
    app.init_resource::<benilla_world::rig_palette::RigPalettes>();
    app.add_systems(Update, apply_aura_tint.after(drain_aura_procs));
    app
}

/// A rig with nothing moving leaves the tint table unwritten after its first frame (a city holds
/// thousands of rigs).
#[test]
fn an_idle_rig_leaves_the_tint_table_unwritten() {
    let mut app = app_with_tint_channel();
    let skin = benilla_world::rig_palette::RigSkin::allocate_bones(
        app.world_mut()
            .resource_mut::<benilla_world::rig_palette::RigPalettes>()
            .as_mut(),
        8,
        Handle::default(),
    )
    .expect("a fresh palette has room");
    app.world_mut().spawn(skin);
    app.update();
    let written = |app: &App| {
        app.world()
            .resource_ref::<benilla_world::instance_tint::InstanceTints>()
            .last_changed()
    };
    let settled = written(&app);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        written(&app),
        settled,
        "an idle frame rewrote the tint table"
    );
}

/// Stealth's proc-only state kit (no effect models) still installs its proc-14 node.
#[test]
fn a_proc_only_state_kit_arms_stealth_translucency() {
    let mut app = app_with_chains();

    let unit = app
        .world_mut()
        .spawn(crate::unit_auras::aura_unit_for_test(&[STEALTH]))
        .id();
    app.update();

    let n = app
        .world()
        .entity(unit)
        .get::<AuraNodes>()
        .expect("the sneak kit armed a node set");
    assert_eq!(
        n.alpha.iter().map(|&(s, f, _)| (s, f)).collect::<Vec<_>>(),
        [(STEALTH, 0.3)]
    );
    assert!((n.target() - 0.3).abs() < 1e-6);
    assert!(n.head_tint().is_none(), "kit 312 carries no tint");

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert!(n.alpha.is_empty(), "reaped on the aura-remove edge");
    assert!((n.target() - 1.0).abs() < 1e-6);
}

/// One slot edge installs both of the ghost kit's nodes: the dispatcher walks all four proc slots.
#[test]
fn a_kit_with_both_procs_installs_both_nodes() {
    let mut app = app_with_chains();
    let unit = app
        .world_mut()
        .spawn(crate::unit_auras::aura_unit_for_test(&[GHOST]))
        .id();
    app.update();

    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert_eq!(
        n.alpha.iter().map(|&(s, f, _)| (s, f)).collect::<Vec<_>>(),
        [(GHOST, 0.5)]
    );
    assert_eq!(n.head_tint(), Some([0x8C, 0xB9, 0xFD]));
}

/// The newest node holds the head; reaping the older aura leaves it.
#[test]
fn two_auras_stack_and_unstack_through_the_slots() {
    let mut app = app_with_chains();
    let unit = app
        .world_mut()
        .spawn(crate::unit_auras::aura_unit_for_test(&[STEALTH, GHOST]))
        .id();
    app.update();
    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert!(
        (n.target() - 0.5).abs() < 1e-6,
        "the ghost node installed last → it is the head term"
    );

    // Stealth alone drops.
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[GHOST]);
    app.update();
    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert_eq!(
        n.alpha.iter().map(|&(s, f, _)| (s, f)).collect::<Vec<_>>(),
        [(GHOST, 0.5)]
    );
    assert!((n.target() - 0.5).abs() < 1e-6);
}

#[test]
fn an_unmodelled_proc_only_kit_arms_nothing() {
    const SAP: u32 = 6770;
    const SAP_VISUAL: u32 = 700;
    const SAP_KIT: u32 = 691;

    let mut app = app_with_chains();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            SAP_VISUAL,
            VisualStages {
                state: SAP_KIT,
                ..Default::default()
            },
        )]),
        // Kit 691's shipped content: proc 7 at 2.0 and nothing else.
        HashMap::from([(SAP_KIT, proc_kit(&[proc(7, 2.0)]))]),
    )));
    app.insert_resource(crate::ui_action::Spells {
        catalog: benilla_formats::SpellCatalog::from_displays(HashMap::from([(
            SAP,
            benilla_formats::SpellDisplay {
                visual: SAP_VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::ui_action::Spells::empty_for_tests()
    });

    let unit = app
        .world_mut()
        .spawn(crate::unit_auras::aura_unit_for_test(&[SAP]))
        .id();
    app.update();
    assert!(
        app.world().entity(unit).get::<AuraNodes>().is_none(),
        "an unmodelled proc invents no body change"
    );
}

// ── The render authoring ─────────────────────────────────────────────────────────────────────────

/// A unit whose aura alpha is 0 and whose batch's colour alpha is 1 is skipped by the visibility
/// authority on the same update (`0x821ea3`-`0x821efd`), not left drawn at alpha 0.
#[test]
fn a_zero_aura_alpha_hides_the_batch_on_the_same_update() {
    use benilla_formats::ModelBlend;
    use benilla_world::model_render::{ModelKind, ModelPart};
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<benilla_assets::materials::WowModelMaterial>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::rig_palette::RigPalettes>()
        .init_resource::<benilla_world::dev_state::DebugState>()
        .init_resource::<benilla_world::view::ProjectedTextures>()
        .init_resource::<benilla_world::view::Viewer>()
        .init_resource::<benilla_world::art_scope::ArtScopeState>()
        .init_resource::<benilla_world::art_scope::ArtCensus>()
        .init_resource::<benilla_world::straddle::WaterClips>()
        .add_message::<benilla_world::world_map::MapChange>()
        .init_resource::<benilla_world::interior::InteriorReauthor>();
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_plugins(benilla_world::doodad_anim::DoodadAnimPlugin);
    benilla_world::model_fade::plugin(&mut app);
    benilla_world::model_render::plugin(&mut app);
    app.add_systems(
        PostUpdate,
        apply_aura_alpha
            .in_set(benilla_world::schedule::ModelAlphaComposeSet)
            .after(benilla_world::model_fade::apply_render_fade),
    );
    let cutout: Handle<benilla_assets::materials::WowModelMaterial> =
        bevy::asset::uuid_handle!("c0000000-0000-4000-8000-00000000a900");
    let root = app.world_mut().spawn(AuraNodes::steady(0.0)).id();
    let part = app
        .world_mut()
        .spawn((
            ModelPart {
                kind: ModelKind::Creature,
                blend: ModelBlend::Opaque,
            },
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
            MeshTag(0),
            MeshMaterial3d(cutout.clone()),
            FadeMaterials {
                cutout,
                blend: Handle::default(),
                bake_blend: None,
                zfill: None,
                always_transparent: false,
                instance_alpha: 1.0,
            },
            ChildOf(root),
        ))
        .id();
    app.update();
    assert_eq!(
        *app.world().entity(part).get::<Visibility>().unwrap(),
        Visibility::Hidden,
        "aura alpha 0 skips the batch on the same update"
    );
}

/// The author writes the alpha down the whole tree (the reference's alpha is per unit object) and
/// moves each part to its blend twin, as a cutout batch ignores alpha; at opaque it releases.
#[test]
fn the_author_owns_the_tree_then_releases_at_opaque() {
    use benilla_world::model_fade::FadeMaterials;
    use bevy::mesh::MeshTag;

    let cutout: Handle<benilla_assets::materials::WowModelMaterial> =
        bevy::asset::uuid_handle!("c0000000-0000-4000-8000-00000000a114");
    let blend: Handle<benilla_assets::materials::WowModelMaterial> =
        bevy::asset::uuid_handle!("b1000000-0000-4000-8000-00000000a114");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<benilla_world::interior::InteriorReauthor>();
    app.init_resource::<benilla_world::model_render::FarSideTwins>();
    app.add_systems(Update, (tick_body_procs, apply_aura_alpha).chain());

    let fm = FadeMaterials {
        cutout: cutout.clone(),
        blend: blend.clone(),
        bake_blend: None,
        zfill: None,
        always_transparent: false,
        instance_alpha: 1.0,
    };
    // root → body part, and root → joint → held weapon (the depth the walk must reach).
    let mut nodes = AuraNodes::new(1.0);
    install(&mut nodes, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    let root = app.world_mut().spawn(nodes).id();
    let body = app
        .world_mut()
        .spawn((
            fm.clone(),
            MeshTag(0),
            MeshMaterial3d(cutout.clone()),
            ChildOf(root),
        ))
        .id();
    let joint = app.world_mut().spawn(ChildOf(root)).id();
    let weapon = app
        .world_mut()
        .spawn((
            fm.clone(),
            MeshTag(0),
            MeshMaterial3d(cutout.clone()),
            ChildOf(joint),
        ))
        .id();

    // A helm whose solid shell the file holds at 0.6: it blends with the unit whole too.
    let shell = benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
        color: Some(benilla_formats::ScalarAnim {
            period: 0.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 0.6)],
        }),
        weight: None,
    }]);
    let helm = app
        .world_mut()
        .spawn((
            fm.clone(),
            MeshTag(0),
            MeshMaterial3d(cutout.clone()),
            benilla_world::doodad_anim::MatAnim::resting(std::sync::Arc::new(shell.unwrap())),
            ChildOf(joint),
        ))
        .id();

    // `MinimalPlugins`' clock barely advances per update, so the ramp is ended on its own clock.
    app.update();
    {
        let mut root_mut = app.world_mut().entity_mut(root);
        let mut n = root_mut.get_mut::<AuraNodes>().unwrap();
        n.started = -10.0; // the ramp finished 10 s ago
    }
    app.update();

    for part in [body, weapon] {
        let tag = app.world().entity(part).get::<MeshTag>().unwrap().0;
        assert!(
            (benilla_world::mesh_tag::alpha_of(tag) - 0.3).abs() < 1.0 / 63.0,
            "part {part} carries the aura alpha (tag {tag:#x})"
        );
        assert_eq!(
            app.world()
                .entity(part)
                .get::<MeshMaterial3d<benilla_assets::materials::WowModelMaterial>>()
                .unwrap()
                .0,
            blend,
            "part {part} draws on the blend twin while translucent"
        );
    }

    // The aura drops and the ramp completes: the release frame restores opacity and material.
    {
        let mut root_mut = app.world_mut().entity_mut(root);
        let mut n = root_mut.get_mut::<AuraNodes>().unwrap();
        n.alpha.clear();
        n.retarget(0.0);
        n.started = -10.0;
    }
    app.update();
    for part in [body, weapon] {
        let tag = app.world().entity(part).get::<MeshTag>().unwrap().0;
        assert!((benilla_world::mesh_tag::alpha_of(tag) - 1.0).abs() < 1.0 / 63.0);
        assert_eq!(
            app.world()
                .entity(part)
                .get::<MeshMaterial3d<benilla_assets::materials::WowModelMaterial>>()
                .unwrap()
                .0,
            cutout,
            "released back to the part's steady law"
        );
    }
    assert_eq!(
        app.world()
            .entity(helm)
            .get::<MeshMaterial3d<benilla_assets::materials::WowModelMaterial>>()
            .unwrap()
            .0,
        blend,
        "the helm's own alpha keeps its twin past the release"
    );
    assert!(
        !app.world()
            .entity(root)
            .get::<AuraNodes>()
            .unwrap()
            .authoring,
        "and stops claiming the channel"
    );
}

// ── The tint's render channel ─────────────────────────────────────────────────────

/// The ghost's tint lands at the unit's rig slot packed as `param | 0xff000000`, and clears with
/// the aura.
#[test]
fn the_ghost_tint_reaches_the_instance_table_and_clears_with_the_aura() {
    let mut app = app_with_tint_channel();
    let skin = benilla_world::rig_palette::RigSkin::allocate_bones(
        app.world_mut()
            .resource_mut::<benilla_world::rig_palette::RigPalettes>()
            .as_mut(),
        8,
        Handle::default(),
    )
    .expect("a fresh palette has room");
    let slot = skin.slot;
    assert!(slot >= 1, "slot 0 is the world's no-rig sentinel");
    let unit = app
        .world_mut()
        .spawn((crate::unit_auras::aura_unit_for_test(&[GHOST]), skin))
        .id();

    app.update();
    let tints = app
        .world()
        .resource::<benilla_world::instance_tint::InstanceTints>();
    assert_eq!(
        tints.get(slot),
        0xff8c_b9fd,
        "the ghost's pale blue-white, alpha byte and all"
    );

    // Dropped with no ease; identity is the shader's no-op word, not a colour.
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    let tints = app
        .world()
        .resource::<benilla_world::instance_tint::InstanceTints>();
    assert_eq!(tints.get(slot), benilla_world::instance_tint::IDENTITY);
}

/// A rigged attached model has its own instance slot, which the vertex stage indexes the palette
/// by, so its tint comes up the `ParentModel` chain, as the reference composes it.
#[test]
fn a_rigged_attachment_inherits_its_wearers_tint_through_the_model_chain() {
    let mut app = app_with_tint_channel();
    let (body, shoulder) = {
        let mut palettes = app
            .world_mut()
            .resource_mut::<benilla_world::rig_palette::RigPalettes>();
        let mut alloc = |bones| {
            benilla_world::rig_palette::RigSkin::allocate_bones(
                &mut palettes,
                bones,
                Handle::default(),
            )
            .expect("a fresh palette has room")
        };
        (alloc(8), alloc(3))
    };
    let (body_slot, shoulder_slot) = (body.slot, shoulder.slot);
    assert_ne!(body_slot, shoulder_slot, "two rigs, two slots");
    let unit = app
        .world_mut()
        .spawn((crate::unit_auras::aura_unit_for_test(&[GHOST]), body))
        .id();
    // The item root: its own rig, no aura nodes of its own, chained to the unit wearing it.
    app.world_mut()
        .spawn((shoulder, benilla_world::model_fade::ParentModel(unit)));

    app.update();
    let tints = app
        .world()
        .resource::<benilla_world::instance_tint::InstanceTints>();
    assert_eq!(tints.get(body_slot), 0xff8c_b9fd, "the body is ghost-blue");
    assert_eq!(
        tints.get(shoulder_slot),
        0xff8c_b9fd,
        "and so is the pauldron riding it"
    );

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    let tints = app
        .world()
        .resource::<benilla_world::instance_tint::InstanceTints>();
    assert_eq!(tints.get(body_slot), benilla_world::instance_tint::IDENTITY);
    assert_eq!(
        tints.get(shoulder_slot),
        benilla_world::instance_tint::IDENTITY
    );
}

#[test]
fn an_unchained_rig_inherits_nothing() {
    let mut app = app_with_tint_channel();
    let (body, loose) = {
        let mut palettes = app
            .world_mut()
            .resource_mut::<benilla_world::rig_palette::RigPalettes>();
        let mut alloc = |bones| {
            benilla_world::rig_palette::RigSkin::allocate_bones(
                &mut palettes,
                bones,
                Handle::default(),
            )
            .expect("a fresh palette has room")
        };
        (alloc(8), alloc(3))
    };
    let loose_slot = loose.slot;
    app.world_mut()
        .spawn((crate::unit_auras::aura_unit_for_test(&[GHOST]), body));
    app.world_mut().spawn(loose);
    app.update();
    assert_eq!(
        app.world()
            .resource::<benilla_world::instance_tint::InstanceTints>()
            .get(loose_slot),
        benilla_world::instance_tint::IDENTITY,
        "a tinted unit standing next to it changes nothing"
    );
}

/// `RigSkin`'s free hook clears the tint on a despawn or a component swap, before any reuse.
#[test]
fn the_rig_free_hook_clears_a_dead_units_tint() {
    let mut app = app_with_tint_channel();
    let skin = benilla_world::rig_palette::RigSkin::allocate_bones(
        app.world_mut()
            .resource_mut::<benilla_world::rig_palette::RigPalettes>()
            .as_mut(),
        8,
        Handle::default(),
    )
    .expect("a fresh palette has room");
    let slot = skin.slot;
    let unit = app
        .world_mut()
        .spawn((crate::unit_auras::aura_unit_for_test(&[GHOST]), skin))
        .id();
    app.update();
    assert_eq!(
        app.world()
            .resource::<benilla_world::instance_tint::InstanceTints>()
            .get(slot),
        0xff8c_b9fd,
    );

    // Despawn with no aura edge: the unit streamed out mid-buff.
    app.world_mut().entity_mut(unit).despawn();
    assert_eq!(
        app.world()
            .resource::<benilla_world::instance_tint::InstanceTints>()
            .get(slot),
        benilla_world::instance_tint::IDENTITY,
        "the slot is clean before anyone can reallocate it",
    );
}

// ── The freeze (proc 11) ─────────────────────────────────────────────────────────────────────────

const FREEZE_STEP: std::time::Duration = std::time::Duration::from_millis(50);

fn app_with_freeze() -> App {
    let mut app = app_with_chains();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(FREEZE_STEP));
    app.add_plugins((AssetPlugin::default(), bevy::animation::AnimationPlugin));
    app.add_systems(Update, apply_aura_anim_rate.after(drain_aura_procs));
    app.add_systems(
        PostUpdate,
        (
            hold_frozen_clocks
                .after(bevy::animation::transition::advance_transitions)
                .before(bevy::animation::advance_animations),
            release_frozen_clocks.after(bevy::animation::transition::expire_completed_transitions),
        )
            .in_set(bevy::app::AnimationSystems),
    );
    app
}

/// Build an `AnimationGraph` with `count` 10-second clips and return `(graph_handle, nodes)`.
fn freeze_graph(app: &mut App, count: usize) -> (AnimationGraphHandle, Vec<AnimationNodeIndex>) {
    let clip_handles: Vec<Handle<AnimationClip>> = {
        let mut clips = app.world_mut().resource_mut::<Assets<AnimationClip>>();
        (0..count)
            .map(|_| {
                let mut c = AnimationClip::default();
                c.set_duration(10.0);
                clips.add(c)
            })
            .collect()
    };
    let mut graph = AnimationGraph::new();
    let nodes: Vec<AnimationNodeIndex> = clip_handles
        .into_iter()
        .map(|h| graph.add_clip(h, 1.0, graph.root))
        .collect();
    let handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    (AnimationGraphHandle(handle), nodes)
}

fn rig_playing(nodes: &[(AnimationNodeIndex, f32)]) -> AnimationPlayer {
    let mut player = AnimationPlayer::default();
    for &(node, speed) in nodes {
        player.play(node).set_speed(speed);
    }
    player
}

/// `(seek_time, speed)` of one armed clip: the freeze holds the clock and leaves the speed.
fn clip(app: &App, rig: Entity, node: AnimationNodeIndex) -> (f32, f32) {
    let a = app
        .world()
        .entity(rig)
        .get::<AnimationPlayer>()
        .expect("the rig kept its player")
        .animation(node)
        .expect("the clip is still armed");
    (a.seek_time(), a.speed())
}

/// Ice Block's proc 11 at rate 0 holds the gait and the cast one-shot; the aura's end frees them.
#[test]
fn ice_block_holds_the_clocks_and_the_drop_lets_them_go() {
    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 2);
    let (gait, cast) = (nodes[0], nodes[1]);
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            // A built model: a proc-11 kit waits for one.
            crate::entities::VisualAttached,
            graph,
            rig_playing(&[(gait, 1.35), (cast, 1.0)]),
        ))
        .id();
    app.update();
    app.update();

    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert_eq!(n.head_anim_rate(), Some(0.0), "kit 3709's proc 11 is 0");
    // 9074175 is 0x8A75FF, the same kit's ice-blue tint.
    assert_eq!(n.head_tint(), Some([0x8A, 0x75, 0xFF]), "kit 3709's proc 1");
    assert_eq!(clip(&app, unit, gait).0, 0.0, "the gait stops mid-stride");
    assert_eq!(clip(&app, unit, cast).0, 0.0, "so does the cast one-shot");
    // The speeds are untouched, so `transplant_up`, copying a clip's rate, never inherits a freeze.
    assert_eq!(clip(&app, unit, gait).1, 1.35);
    assert_eq!(clip(&app, unit, cast).1, 1.0);

    app.update(); // idempotent
    assert_eq!(clip(&app, unit, gait).0, 0.0, "still held");

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    assert!(app
        .world()
        .entity(unit)
        .get::<AuraNodes>()
        .unwrap()
        .rate
        .is_empty());
    assert!(clip(&app, unit, gait).0 > 0.0, "running again");
    assert!(clip(&app, unit, cast).0 > 0.0);
    assert_eq!(clip(&app, unit, gait).1, 1.35, "at its own rate");
    assert!(
        app.world().entity(unit).get::<AnimRateFreeze>().is_none(),
        "the release drops the marker with it"
    );
}

/// A one-shot moved to the torso overlay under the freeze copies its source's speed, which the
/// freeze leaves real, so the thaw runs it out; a copied 0 would never finish or free the overlay.
#[test]
fn a_clip_armed_under_the_freeze_comes_back_at_its_own_speed() {
    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 3);
    let (gait, cast, torso) = (nodes[0], nodes[1], nodes[2]);
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            // A built model: a proc-11 kit waits for one.
            crate::entities::VisualAttached,
            graph,
            rig_playing(&[(gait, 1.35), (cast, 1.0)]),
        ))
        .id();
    app.update();

    // `transplant_up`'s own shape: read the frozen source clip, arm the torso twin from it.
    let (seek, speed) = clip(&app, unit, cast);
    assert_eq!(speed, 1.0, "the source's speed is not the freeze");
    {
        let mut ent = app.world_mut().entity_mut(unit);
        let mut player = ent.get_mut::<AnimationPlayer>().unwrap();
        let upper = player.play(torso);
        upper.seek_to(seek);
        upper.set_speed(speed);
    }
    app.update();
    app.update();
    assert_eq!(clip(&app, unit, torso).0, seek, "held on arrival");

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    assert!(clip(&app, unit, torso).0 > seek);
    assert_eq!(
        clip(&app, unit, torso).1,
        1.0,
        "the overlay runs out and releases instead of welding a cast pose on"
    );
}

/// The reference's freeze writes the mount (`unit+0x98c`) before the body (`unit+0xb4`,
/// `0x6f80b0`): the mount freezes too.
#[test]
fn the_freeze_reaches_the_mount_body() {
    let mut app = app_with_freeze();
    let (mount_graph, mount_nodes) = freeze_graph(&mut app, 2);
    let (rider_graph, rider_nodes) = freeze_graph(&mut app, 2);
    let mount = app
        .world_mut()
        .spawn((
            mount_graph,
            rig_playing(&[(mount_nodes[0], 2.0), (mount_nodes[1], 1.0)]),
        ))
        .id();
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            // A built model: a proc-11 kit waits for one.
            crate::entities::VisualAttached,
            rider_graph,
            rig_playing(&[(rider_nodes[0], 1.0), (rider_nodes[1], 1.0)]),
            crate::entities::mount::MountChild(mount),
        ))
        .id();
    app.update();
    app.update();

    assert_eq!(clip(&app, unit, rider_nodes[0]).0, 0.0, "the rider");
    assert_eq!(
        clip(&app, mount, mount_nodes[0]).0,
        0.0,
        "and the mount under them"
    );

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    assert!(clip(&app, mount, mount_nodes[0]).0 > 0.0);
    assert_eq!(clip(&app, mount, mount_nodes[0]).1, 2.0);
}

/// The freeze is proc 11's alone, never any aura's and never the stun flag's (`0x40000`).
#[test]
fn an_aura_without_the_proc_never_touches_a_clock() {
    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 2);
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[STEALTH]),
            graph,
            rig_playing(&[(nodes[0], 1.35), (nodes[1], 1.0)]),
        ))
        .id();
    app.update();
    app.update();
    assert!(clip(&app, unit, nodes[0]).0 > 0.0);
    assert!(app.world().entity(unit).get::<AnimRateFreeze>().is_none());
}

/// The one shipped non-zero rate, `8947848.0`, installs a node and holds no clock
/// ([`apply_aura_anim_rate`]).
#[test]
fn a_non_zero_rate_installs_a_node_and_holds_nothing() {
    let mut n = AuraNodes::new(1.0);
    install(&mut n, 17624, 0, &[AuraNode::AnimRate(8_947_848.0)], 0.0);
    assert_eq!(n.head_anim_rate(), Some(8_947_848.0));

    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 1);
    let unit = app
        .world_mut()
        .spawn((graph, rig_playing(&[(nodes[0], 1.35)])))
        .id();
    app.world_mut().entity_mut(unit).insert(n);
    app.update();
    app.update();
    assert!(clip(&app, unit, nodes[0]).0 > 0.0);
    assert_eq!(clip(&app, unit, nodes[0]).1, 1.35);
}

/// A base switched under the freeze fades the old main out, so only the new base is left at thaw.
#[test]
fn base_switch_under_freeze_does_not_orphan_previous_clip() {
    use bevy::animation::transition::AnimationTransitions;
    use std::time::Duration;

    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 2);
    let (cast, stand) = (nodes[0], nodes[1]);

    let mut player = AnimationPlayer::default();
    let mut tr = AnimationTransitions::new();
    tr.play(&mut player, cast, Duration::ZERO);

    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            crate::entities::VisualAttached,
            graph,
            player,
            tr,
        ))
        .id();
    app.update();
    app.update();
    assert_eq!(clip(&app, unit, cast).0, 0.0, "cast clip is frozen");

    // Arm a new base under the freeze (as Ice Block's root flag edge re-arms Stand).
    {
        let mut ent = app.world_mut().entity_mut(unit);
        let (mut player, mut tr) = ent
            .get_components_mut::<(&mut AnimationPlayer, &mut AnimationTransitions)>()
            .unwrap();
        tr.play(&mut player, stand, Duration::from_millis(150))
            .repeat();
    }
    // Run past the 150 ms cross-fade while still frozen: the blend expires, clocks stay held.
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        clip(&app, unit, stand).0,
        0.0,
        "new base clock stays frozen until thaw"
    );

    // Thaw: only the new base remains, at full weight, and its clock resumes.
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    let playing: Vec<_> = player.playing_animations().collect();
    assert_eq!(
        playing.len(),
        1,
        "only the new base clip remains after thaw (got {playing:?})"
    );
    assert_eq!(playing[0].0, &stand);
    assert!(
        (playing[0].1.weight() - 1.0).abs() < 1e-6,
        "new base holds full weight (got {})",
        playing[0].1.weight()
    );
    assert!(playing[0].1.seek_time() > 0.0, "new base clock resumed");
}

/// Two base switches under the freeze leave only the final base at full weight after thaw.
#[test]
fn arming_twice_under_freeze_leaves_only_the_final_base() {
    use bevy::animation::transition::AnimationTransitions;
    use std::time::Duration;

    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 3);
    let (cast, stand, run) = (nodes[0], nodes[1], nodes[2]);

    let mut player = AnimationPlayer::default();
    let mut tr = AnimationTransitions::new();
    tr.play(&mut player, cast, Duration::ZERO);

    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            crate::entities::VisualAttached,
            graph,
            player,
            tr,
        ))
        .id();
    app.update();

    let arm = |app: &mut App, node: AnimationNodeIndex| {
        let mut ent = app.world_mut().entity_mut(unit);
        let (mut player, mut tr) = ent
            .get_components_mut::<(&mut AnimationPlayer, &mut AnimationTransitions)>()
            .unwrap();
        tr.play(&mut player, node, Duration::from_millis(100))
            .repeat();
    };

    arm(&mut app, stand);
    app.update(); // mid-transition from cast to stand
    arm(&mut app, run);
    for _ in 0..3 {
        app.update(); // let both 100 ms transitions expire while still frozen
    }

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    let playing: Vec<_> = player.playing_animations().collect();
    assert_eq!(
        playing.len(),
        1,
        "only the final base clip remains after thaw (got {playing:?})"
    );
    assert_eq!(playing[0].0, &run);
    assert!(
        (playing[0].1.weight() - 1.0).abs() < 1e-6,
        "final base holds full weight (got {})",
        playing[0].1.weight()
    );
    assert!(playing[0].1.seek_time() > 0.0, "final base clock resumed");
}

/// A held clip stays paused through the event passes, so an event behind its clock never refires.
#[test]
fn a_held_clip_fires_no_event_while_frozen() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    let mut app = app_with_freeze();
    let fired = Arc::new(AtomicU32::new(0));
    let clip_handle = {
        let mut c = AnimationClip::default();
        c.set_duration(10.0);
        // An event every 10 ms, so any held clock's last step has some behind it.
        for i in 0..1000 {
            let count = fired.clone();
            c.add_event_fn(i as f32 * 0.01, move |_, _, _, _| {
                count.fetch_add(1, Ordering::Relaxed);
            });
        }
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let mut graph = AnimationGraph::new();
    let node = graph.add_clip(clip_handle, 1.0, graph.root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[]),
            crate::entities::VisualAttached,
            AnimationGraphHandle(graph),
            rig_playing(&[(node, 1.0)]),
        ))
        .id();
    for _ in 0..3 {
        app.update();
    }
    assert!(
        fired.load(Ordering::Relaxed) > 0,
        "events fire while running"
    );

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[ICE_BLOCK]);
    for _ in 0..4 {
        if app.world().entity(unit).get::<AnimRateFreeze>().is_some() {
            break;
        }
        app.update();
    }
    assert!(app.world().entity(unit).get::<AnimRateFreeze>().is_some());
    let held_at = fired.load(Ordering::Relaxed);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        fired.load(Ordering::Relaxed),
        held_at,
        "no replay while held"
    );
}

/// The freeze resumes only what it paused: a clip paused by anyone else stays paused after thaw.
#[test]
fn the_thaw_leaves_an_outside_pause_alone() {
    let mut app = app_with_freeze();
    let (graph, nodes) = freeze_graph(&mut app, 2);
    let (gait, posed) = (nodes[0], nodes[1]);
    let mut player = rig_playing(&[(gait, 1.0), (posed, 1.0)]);
    player.animation_mut(posed).unwrap().pause();
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            crate::entities::VisualAttached,
            graph,
            player,
        ))
        .id();
    app.update();
    app.update();
    let paused = |app: &App, node| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(node)
            .unwrap()
            .is_paused()
    };
    assert!(
        !paused(&app, gait),
        "the hold is invisible outside the chain"
    );
    assert!(paused(&app, posed), "the outside pause survives the freeze");

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    assert!(clip(&app, unit, gait).0 > 0.0, "the gait runs again");
    assert!(paused(&app, posed), "and the outside pause still holds");
    assert_eq!(clip(&app, unit, posed).0, 0.0);
}

/// The freeze takes the models loaded at its start (`0x6f80b0`): a mount summoned later runs.
#[test]
fn a_mount_summoned_under_the_freeze_runs() {
    let mut app = app_with_freeze();
    let (mount_graph, mount_nodes) = freeze_graph(&mut app, 1);
    let (rider_graph, rider_nodes) = freeze_graph(&mut app, 1);
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            crate::entities::VisualAttached,
            rider_graph,
            rig_playing(&[(rider_nodes[0], 1.0)]),
        ))
        .id();
    app.update();
    app.update();
    assert!(app.world().entity(unit).get::<AnimRateFreeze>().is_some());

    let mount = app
        .world_mut()
        .spawn((mount_graph, rig_playing(&[(mount_nodes[0], 1.0)])))
        .id();
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::entities::mount::MountChild(mount));
    app.update();
    app.update();
    assert!(
        app.world().entity(mount).get::<AnimRateFreeze>().is_none(),
        "the new mount is not held"
    );
    assert!(clip(&app, mount, mount_nodes[0]).0 > 0.0, "and runs");
    assert_eq!(
        clip(&app, unit, rider_nodes[0]).0,
        0.0,
        "the rider stays held"
    );
}

/// A rig whose freezing unit is gone thaws, though the aura never ended.
#[test]
fn a_rig_outliving_its_frozen_unit_thaws() {
    let mut app = app_with_freeze();
    let (mount_graph, mount_nodes) = freeze_graph(&mut app, 1);
    let (rider_graph, rider_nodes) = freeze_graph(&mut app, 1);
    let mount = app
        .world_mut()
        .spawn((mount_graph, rig_playing(&[(mount_nodes[0], 1.0)])))
        .id();
    let unit = app
        .world_mut()
        .spawn((
            crate::unit_auras::aura_unit_for_test(&[ICE_BLOCK]),
            crate::entities::VisualAttached,
            rider_graph,
            rig_playing(&[(rider_nodes[0], 1.0)]),
            crate::entities::mount::MountChild(mount),
        ))
        .id();
    app.update();
    app.update();
    assert!(app.world().entity(mount).get::<AnimRateFreeze>().is_some());

    app.world_mut().entity_mut(unit).despawn();
    app.update();
    assert!(
        app.world().entity(mount).get::<AnimRateFreeze>().is_none(),
        "the orphaned mount drops the marker"
    );
    assert!(clip(&app, mount, mount_nodes[0]).0 > 0.0, "and runs again");
}

// ── The fade time and the one-shot body procs ────────────────────────────────────────────────────

/// Proc 14's fade time is `CharParamTwo` in seconds, whole ms (`0x72683a`); 0 takes the default.
#[test]
fn the_head_alpha_node_names_its_own_fade_time() {
    let shadowform = CharProc {
        ty: char_proc_type::ALPHA,
        params: [0.65, 0.0, 2.0, 0.0],
    };
    assert_eq!(node_for(shadowform), Some(AuraNode::Alpha(0.65, 2.0)));
    let mut n = AuraNodes::new(1.0);
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.65, 2.0)], 0.0);
    assert!(n.tick(1.0) > 0.65 + 1e-3, "still easing at 1 s");
    assert!((n.tick(2.0) - 0.65).abs() < 1e-6, "arrived at 2 s");
    n.alpha.clear();
    n.retarget(2.0);
    assert!(
        (n.tick(2.0 + AURA_ALPHA_FADE_SECS) - 1.0).abs() < 1e-6,
        "no head node: the 1000 ms default"
    );
}

/// The flash holds its colour through the delay, then eases to white and ends (`0x71a9a0`).
#[test]
fn a_flash_holds_then_fades_to_white() {
    let f = Flash {
        rgb: [0, 0x80, 0xff],
        fades: 1.0,
        duration: 2.0,
    };
    assert_eq!(
        f.color(0.5),
        Some([0, 0x80, 0xff]),
        "held through the delay"
    );
    assert_eq!(
        f.color(1.0),
        Some([0, 0x80, 0xff]),
        "the full colour at the start"
    );
    let mid = f.color(2.0).expect("running");
    assert!(mid[0] > 100 && mid[0] < 155, "halfway to white: {mid:?}");
    assert_eq!(f.color(3.0), None, "run out");
}

fn body_app() -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<BodyProcPlay>()
        .add_systems(Update, (play_body_procs, tick_body_procs).chain());
    let unit = app
        .world_mut()
        .spawn(crate::net::NetEntity {
            kind: EntityKind::Unit,
            display_id: None,
            scale: 1.0,
        })
        .id();
    (app, unit)
}

fn play(app: &mut App, unit: Entity, ty: i32, params: [f32; 4]) {
    app.world_mut().write_message(BodyProcPlay {
        entity: unit,
        spell_id: 0,
        proc: CharProc { ty, params },
    });
    app.update();
}

/// Kit 220's bleed flash: its colour lands on the head tint at once.
#[test]
fn a_flash_proc_paints_the_head_tint() {
    let (mut app, unit) = body_app();
    play(&mut app, unit, 13, [15_479_296.0, 0.5, 6.0, 0.0]);
    let n = app.world().get::<AuraNodes>(unit).expect("a node set");
    assert_eq!(n.head_tint(), Some([0xec, 0x32, 0x00]));
}

/// Any factor under 1 fades out whole, as the byte truncates (`0x726881`); 1 stays opaque.
#[test]
fn the_procedural_fade_truncates_its_target() {
    let (mut app, unit) = body_app();
    play(&mut app, unit, 15, [0.5, 0.0, 1.0, 0.0]);
    let n = app.world().get::<AuraNodes>(unit).expect("a node set");
    assert_eq!((n.to, n.ramp), (0.0, PROC_FADE_OUT_SECS));
    assert!(n.fade_back.is_some(), "the return is armed");

    let (mut app, unit) = body_app();
    play(&mut app, unit, 15, [1.0, 0.0, 1.0, 0.0]);
    let n = app.world().get::<AuraNodes>(unit).expect("a node set");
    assert_eq!(n.to, 1.0);
}

/// A proc-15 return with a zero return ramp lands at base on its due frame: the pre-animate fires
/// the due return and arms it (`0x73dc1f`-`0x73dc4e`) before it applies the alpha (`0x743ec0` at
/// `0x73dc63`).
#[test]
fn a_zero_ramp_fade_return_lands_on_its_due_frame() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<BodyProcPlay>()
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ))
        .add_systems(Update, (play_body_procs, tick_body_procs).chain());
    let unit = app
        .world_mut()
        .spawn(crate::net::NetEntity {
            kind: EntityKind::Unit,
            display_id: None,
            scale: 1.0,
        })
        .id();
    // Fade out over 500 ms to 0, hold nothing, and return over 0 ms to base.
    app.world_mut().write_message(BodyProcPlay {
        entity: unit,
        spell_id: 0,
        proc: CharProc {
            ty: 15,
            params: [0.5, 0.0, 0.0, 0.0],
        },
    });
    let mut landed = false;
    for _ in 0..12 {
        app.update();
        let n = app
            .world()
            .entity(unit)
            .get::<AuraNodes>()
            .expect("a node set");
        if n.fade_back.is_some() {
            continue;
        }
        let fade = app
            .world()
            .entity(unit)
            .get::<benilla_world::model_fade::ModelFade>()
            .map(|f| f.0);
        assert!(
            (n.current - 1.0).abs() < 1e-5,
            "the return landed at base on its due frame: {}",
            n.current
        );
        assert_eq!(
            fade,
            Some(1.0),
            "the declared alpha is the returned one on its due frame"
        );
        landed = true;
        break;
    }
    assert!(landed, "the return fired within 12 frames");
}

/// A kit clear drops the anim-rate effects of its kit alone, as they sit in the unit's effect list;
/// another kit's rate and the tint stay (`0x744bd0`, `0x7265c0`).
#[test]
fn a_kit_clear_drops_only_the_anim_rate_of_its_kit() {
    const SPELL: u32 = 30888;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<AuraProc>()
        .add_message::<crate::creature_anim::KitEffectClear>()
        .add_message::<crate::creature_anim::UnitEffectClear>();
    app.add_systems(Update, drain_aura_procs);
    let unit = app.world_mut().spawn_empty().id();
    for kit_id in [5, 9] {
        app.world_mut().write_message(AuraProc::Begin {
            entity: unit,
            spell_id: SPELL,
            nodes: vec![AuraNode::AnimRate(0.0), AuraNode::Tint([1, 2, 3])],
            kit_id,
            body_only: false,
        });
    }
    app.update();
    let rates = |app: &App| -> Vec<u32> {
        let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
        n.rate.iter().map(|r| r.kit_id).collect()
    };
    assert_eq!(rates(&app), vec![9, 5]);
    let clear = |app: &mut App, kit_id| {
        app.world_mut()
            .write_message(crate::creature_anim::KitEffectClear {
                entity: unit,
                kit_id,
                spell_id: None,
                fade: None,
            });
        app.update();
    };
    clear(&mut app, 7);
    assert_eq!(rates(&app).len(), 2, "another kit matches nothing");
    clear(&mut app, 9);
    assert_eq!(rates(&app), vec![5]);
    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert_eq!(n.head_tint(), Some([1, 2, 3]), "the tint is no effect");
}

/// The effect-list clear drops the anim-rate effects, as they sit in the unit's effect list: a
/// death spares a death-persistent spell's and the alpha and tint, which are not effects; a
/// release takes every rate (`0x744ac0`).
#[test]
fn a_list_clear_drops_the_anim_rates_but_a_death_persistent_spells() {
    use crate::creature_anim::{EffectListClear, UnitEffectClear};
    const FROZEN: u32 = 30888;
    const SOULSTONE: u32 = 20707;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<AuraProc>()
        .add_message::<crate::creature_anim::KitEffectClear>()
        .add_message::<UnitEffectClear>();
    app.insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE));
    app.add_systems(Update, drain_aura_procs);
    let unit = app.world_mut().spawn_empty().id();
    for spell_id in [FROZEN, SOULSTONE] {
        app.world_mut().write_message(AuraProc::Begin {
            entity: unit,
            spell_id,
            nodes: vec![
                AuraNode::AnimRate(0.0),
                AuraNode::Tint([1, 2, 3]),
                AuraNode::Alpha(0.5, 0.0),
            ],
            kit_id: 5,
            body_only: false,
        });
    }
    app.update();
    let rates = |app: &App| -> Vec<u32> {
        let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
        n.rate.iter().map(|r| r.spell_id).collect()
    };
    assert_eq!(rates(&app), vec![SOULSTONE, FROZEN]);
    let clear = |app: &mut App, mode| {
        app.world_mut()
            .write_message(UnitEffectClear { entity: unit, mode });
        app.update();
    };
    clear(&mut app, EffectListClear::Death);
    assert_eq!(rates(&app), vec![SOULSTONE]);
    let n = app.world().entity(unit).get::<AuraNodes>().unwrap();
    assert_eq!(n.alpha.len(), 2, "the alpha is no effect");
    assert_eq!(n.tint.len(), 2, "nor the tint");
    clear(&mut app, EffectListClear::Release);
    assert!(rates(&app).is_empty());
}

/// One alpha-authored unit: a body part, a mount child with its own part and the rider's seat frame
/// holding a weapon part, and a kit effect keeping its own alpha. Returns the parts in that order.
fn mounted_unit_at(body_only: bool) -> (App, [Entity; 4]) {
    mounted_unit_with(body_only, 1.0)
}

/// [`mounted_unit_at`] with the mount's part already at `mount_alpha`.
fn mounted_unit_with(body_only: bool, mount_alpha: f32) -> (App, [Entity; 4]) {
    use benilla_world::model_fade::FadeMaterials;
    use bevy::mesh::MeshTag;

    let cutout: Handle<benilla_assets::materials::WowModelMaterial> =
        bevy::asset::uuid_handle!("c0000000-0000-4000-8000-00000000a400");
    let blend: Handle<benilla_assets::materials::WowModelMaterial> =
        bevy::asset::uuid_handle!("b1000000-0000-4000-8000-00000000a400");
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<benilla_world::interior::InteriorReauthor>();
    app.init_resource::<benilla_world::model_render::FarSideTwins>();
    app.add_systems(Update, (tick_body_procs, apply_aura_alpha).chain());
    let fm = FadeMaterials {
        cutout: cutout.clone(),
        blend,
        bake_blend: None,
        zfill: None,
        always_transparent: false,
        instance_alpha: 1.0,
    };
    let mut nodes = AuraNodes::new(1.0);
    install_kit(
        &mut nodes,
        47585,
        0,
        &[AuraNode::Alpha(0.3, 0.0)],
        body_only,
        0.0,
    );
    let root = app.world_mut().spawn(nodes).id();
    let part = |app: &mut App, parent: Entity| {
        app.world_mut()
            .spawn((
                fm.clone(),
                MeshTag(0),
                MeshMaterial3d(cutout.clone()),
                ChildOf(parent),
            ))
            .id()
    };
    let body = part(&mut app, root);
    let mount = app.world_mut().spawn(ChildOf(root)).id();
    app.world_mut()
        .entity_mut(root)
        .insert(crate::entities::mount::MountChild(mount));
    let mount_part = part(&mut app, mount);
    app.world_mut()
        .entity_mut(mount_part)
        .insert(MeshTag(benilla_world::mesh_tag::with_alpha(0, mount_alpha)));
    let seat = app
        .world_mut()
        .spawn((benilla_world::rig_anim::RigFrame(root), ChildOf(mount)))
        .id();
    let weapon = part(&mut app, seat);
    let fx = app.world_mut().spawn((OwnModelAlpha, ChildOf(root))).id();
    let fx_part = part(&mut app, fx);
    app.update();
    app.world_mut()
        .entity_mut(root)
        .get_mut::<AuraNodes>()
        .unwrap()
        .started = -10.0;
    app.update();
    (app, [body, mount_part, weapon, fx_part])
}

fn part_alpha(app: &App, part: Entity) -> f32 {
    let tag = app
        .world()
        .entity(part)
        .get::<bevy::mesh::MeshTag>()
        .unwrap()
        .0;
    benilla_world::mesh_tag::alpha_of(tag)
}

/// Kit flag `0x400` fades the rider and its held items but holds the mount opaque; without it the
/// whole mounted unit fades.
#[test]
fn a_body_only_kit_fades_the_rider_and_not_the_mount() {
    let (app, [body, mount, weapon, _]) = mounted_unit_at(true);
    for p in [body, weapon] {
        assert!(
            (part_alpha(&app, p) - 0.3).abs() < 1.0 / 63.0,
            "rider part {p}"
        );
    }
    assert!(
        (part_alpha(&app, mount) - 1.0).abs() < 1.0 / 63.0,
        "the mount stays opaque"
    );

    let (app, [body, mount, weapon, _]) = mounted_unit_at(false);
    for p in [body, mount, weapon] {
        assert!(
            (part_alpha(&app, p) - 0.3).abs() < 1.0 / 63.0,
            "part {p} fades"
        );
    }
}

/// Kit flag `0x200` cuts only the particle and ribbon chain: the kit model's geometry still takes
/// its host's fade (`0x827b6e` reads the inherited alpha).
#[test]
fn an_own_alpha_effect_still_fades_its_geometry_with_the_host() {
    let (app, [body, .., fx]) = mounted_unit_at(false);
    assert!((part_alpha(&app, body) - 0.3).abs() < 1.0 / 63.0);
    assert!(
        (part_alpha(&app, fx) - 0.3).abs() < 1.0 / 63.0,
        "the effect's mesh fades with the unit"
    );
}

/// The latch follows the last proc-14 install, and a reap latches the reaped kit's own bit, so the
/// fade back lands on the model the fade went to (`0x71aba7`).
#[test]
fn the_body_only_latch_follows_install_and_reap() {
    let mut n = AuraNodes::new(1.0);
    install_kit(&mut n, 47585, 0, &[AuraNode::Alpha(0.3, 0.0)], true, 0.0);
    assert!(n.body_only);
    install_kit(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], false, 0.0);
    assert!(!n.body_only, "a plain alpha kit clears it");
    reap(&mut n, 47585, 0.0);
    assert!(n.body_only, "the reaped body-only node latches it back");
    // A kit with no alpha node leaves the latch alone.
    install_kit(&mut n, GHOST, 0, &[AuraNode::Tint([1, 2, 3])], false, 0.0);
    assert!(n.body_only);
}

/// A proc-14 alpha outside 0..=1 only releases: the spell's node goes, none is installed, and the
/// latch takes the released kit's bit (`0x7265c0`).
#[test]
fn an_out_of_range_alpha_releases_and_installs_nothing() {
    let mut n = AuraNodes::new(1.0);
    install_kit(&mut n, 47585, 0, &[AuraNode::Alpha(0.3, 0.0)], true, 0.0);
    install_kit(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.5, 0.0)], false, 0.0);
    assert!(!n.body_only);
    install_kit(&mut n, 47585, 0, &[AuraNode::Alpha(1.5, 0.0)], false, 0.0);
    assert!(
        n.alpha.iter().all(|&(s, ..)| s != 47585),
        "nothing installed"
    );
    assert!(n.body_only, "the released body-only node latched it");
    install_kit(&mut n, STEALTH, 0, &[AuraNode::Alpha(-1.0, 0.0)], true, 0.0);
    assert!(n.alpha.is_empty());
    assert!(
        !n.body_only,
        "the released plain node latched it, not the new kit"
    );
}

/// A body-only alpha never writes the mount: a mount another fade left translucent stays at that
/// alpha, as `0x71ac41` points the write at the rider's own model.
#[test]
fn a_body_only_kit_leaves_the_mount_where_it_was() {
    let (app, [body, mount, ..]) = mounted_unit_with(true, 0.5);
    assert!((part_alpha(&app, body) - 0.3).abs() < 1.0 / 63.0);
    assert!(
        (part_alpha(&app, mount) - 0.5).abs() < 1.0 / 63.0,
        "the mount keeps the alpha it had, not 1.0"
    );

    let (app, [_, mount, ..]) = mounted_unit_with(false, 0.5);
    assert!(
        (part_alpha(&app, mount) - 0.3).abs() < 1.0 / 63.0,
        "without the bit the mount takes the fade"
    );
}

/// The unit's alpha lands on its mount's model, so the mount's particles and ribbons fade with it
/// down the composed chain; a body-only alpha leaves the mount at the alpha it had (`0x71ac39`).
#[test]
fn the_mounts_particles_take_the_units_alpha_unless_body_only() {
    use benilla_world::model_fade::{ModelAlphas, ModelFade};
    let mount_alpha = |body_only: bool, before: Option<f32>| {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::interior::InteriorReauthor>();
        app.init_resource::<benilla_world::model_render::FarSideTwins>();
        app.add_systems(Update, (tick_body_procs, apply_aura_alpha).chain());
        let mut nodes = AuraNodes::new(1.0);
        install_kit(
            &mut nodes,
            47585,
            0,
            &[AuraNode::Alpha(0.3, 0.0)],
            body_only,
            0.0,
        );
        nodes.started = -10.0;
        let root = app.world_mut().spawn(nodes).id();
        let mount = app.world_mut().spawn(ChildOf(root)).id();
        if let Some(a) = before {
            app.world_mut().entity_mut(mount).insert(ModelFade(a));
        }
        // The mount's own translucent display is the rider's to declare.
        app.world_mut()
            .entity_mut(mount)
            .insert(AuraNodes::steady(0.6));
        app.world_mut()
            .entity_mut(root)
            .insert(crate::entities::mount::MountChild(mount));
        app.update();
        app.update();
        let mut state = bevy::ecs::system::SystemState::<ModelAlphas>::new(app.world_mut());
        state.get(app.world()).get(mount)
    };
    assert!(
        (mount_alpha(false, None) - 0.3).abs() < 1e-6,
        "the mount's clouds fade with the unit"
    );
    assert!(
        (mount_alpha(true, Some(0.5)) - 0.5).abs() < 1e-6,
        "body-only: the mount keeps the alpha it had"
    );
    assert!(
        (mount_alpha(true, None) - 1.0).abs() < 1e-6,
        "body-only: a mount never faded stays opaque"
    );
}

/// Appear fade (`0x744a6b`, `0x743e10`): 1000 ms linear ramp, reaching 0.5 at 500 ms and 1.0 at
/// 1000 ms.
#[test]
fn an_appear_fade_reaches_half_at_500ms_and_full_at_1000ms() {
    use benilla_world::model_fade::{RenderFade, APPEAR_FADE_SECS};
    assert!((APPEAR_FADE_SECS - 1.0).abs() < 1e-6);
    let fade = RenderFade::appear(0.0);
    assert!((fade.alpha_at(0.0) - 0.0).abs() < 1e-6);
    assert!((fade.alpha_at(0.5) - 0.5).abs() < 1e-6);
    assert!((fade.alpha_at(1.0) - 1.0).abs() < 1e-6);
}

/// A unit created stealthed carries `UNIT_FIELD_BYTES_1` byte 2 `0x2`, so `0x716650` refuses its
/// appear fade and it lands steady (`0x744a50` with 0 ms); the stealth aura then retargets the one
/// ramp from 1.0 to 0.3 over 1000 ms (`0x71abe0`): 0.65 at 500 ms, never a product of two fades.
#[test]
fn a_unit_created_stealthed_lands_steady_then_ramps_to_stealth_alpha() {
    let mut n = AuraNodes::new(1.0);
    assert!((n.tick(0.0) - 1.0).abs() < 1e-6, "steady at create");
    install(&mut n, STEALTH, 0, &[AuraNode::Alpha(0.3, 0.0)], 0.0);
    assert!((n.tick(0.0) - 1.0).abs() < 1e-6);
    assert!(
        (n.tick(0.5) - 0.65).abs() < 1e-6,
        "500 ms linear 1.0 -> 0.3 is 0.65 (got {})",
        n.tick(0.5)
    );
    assert!((n.tick(1.0) - 0.3).abs() < 1e-6);
}

/// A unit held behind the loading cover (`UnitAppearFade::Pending`) stays at 0.0, then ramps
/// linearly from 0.0 to its target over 1000 ms once live.
#[test]
fn pending_appear_fade_holds_unit_at_zero_until_live() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<benilla_world::interior::InteriorReauthor>();
    app.init_resource::<benilla_world::model_render::FarSideTwins>();
    app.add_systems(Update, (tick_body_procs, apply_aura_alpha).chain());

    let root = app
        .world_mut()
        .spawn((
            AuraNodes::new(0.8),
            benilla_world::model_fade::UnitAppearFade::Pending {
                since: 0.0,
                arrived: 0.0,
            },
        ))
        .id();
    app.update();
    let n = app.world().get::<AuraNodes>(root).unwrap();
    assert!(n.waiting_appear);
    assert!((n.current - 0.0).abs() < 1e-6);
    assert!(app
        .world()
        .get::<benilla_world::model_fade::UnitAppearFade>(root)
        .is_some());

    let now = app.world().resource::<Time>().elapsed_secs();
    app.world_mut()
        .entity_mut(root)
        .insert(benilla_world::model_fade::UnitAppearFade::Live { started: now });
    app.update();
    assert!(app
        .world()
        .get::<benilla_world::model_fade::UnitAppearFade>(root)
        .is_none());
    let mut n = app.world_mut().get_mut::<AuraNodes>(root).unwrap();
    assert!(!n.waiting_appear);
    assert!((n.from - 0.0).abs() < 1e-6);
    assert!((n.to - 0.8).abs() < 1e-6);
    let started = n.started;
    assert!((n.tick(started + 0.5) - 0.4).abs() < 1e-6);
    assert!((n.tick(started + 1.0) - 0.8).abs() < 1e-6);
}

/// A held appear whose fade is taken away before it goes live (a `Reattached` rebuild spawns its
/// parts steady) lifts to the settled alpha instead of staying hidden.
#[test]
fn a_pending_appear_dropped_by_a_rebuild_does_not_stay_hidden() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<benilla_world::interior::InteriorReauthor>();
    app.init_resource::<benilla_world::model_render::FarSideTwins>();
    app.add_systems(Update, (tick_body_procs, apply_aura_alpha).chain());

    let root = app
        .world_mut()
        .spawn((
            AuraNodes::new(0.8),
            benilla_world::model_fade::UnitAppearFade::Pending {
                since: 0.0,
                arrived: 0.0,
            },
        ))
        .id();
    app.update();
    assert!(app.world().get::<AuraNodes>(root).unwrap().waiting_appear);
    app.world_mut()
        .entity_mut(root)
        .remove::<benilla_world::model_fade::UnitAppearFade>();
    app.update();
    let n = app.world().get::<AuraNodes>(root).unwrap();
    assert!(!n.waiting_appear);
    assert!((n.current - 0.8).abs() < 1e-6, "got {}", n.current);
    let declared = app
        .world()
        .get::<benilla_world::model_fade::ModelFade>(root)
        .map(|d| d.0);
    assert_eq!(declared, Some(0.8));
}

/// `0x716650`: units with `UNIT_FIELD_FLAGS & 0x2`, `UNIT_FIELD_FLAGS_2 & 0x20`, or
/// `UNIT_FIELD_BYTES_1` byte 2 `& 0x2` skip the appear fade and land at full alpha.
#[test]
fn appear_gate_rejects_12340_instant_flags() {
    use crate::entities::appear_ramps;
    use crate::net::ObjectStore;
    use benilla_protocol::{field, ObjectFields};

    let plain = ObjectStore(ObjectFields::from_pairs(&[]));
    assert!(appear_ramps(Some(&plain), None, |_, _| true));

    let flag2 = ObjectStore(ObjectFields::from_pairs(&[(field::FIELD_UNIT_FLAGS, 0x2)]));
    assert!(!appear_ramps(Some(&flag2), None, |_, _| true));

    let flags2_20 = ObjectStore(ObjectFields::from_pairs(&[(
        field::FIELD_UNIT_FLAGS_2,
        0x20,
    )]));
    assert!(!appear_ramps(Some(&flags2_20), None, |_, _| true));

    let bytes1_vis2 = ObjectStore(ObjectFields::from_pairs(&[(
        field::FIELD_UNIT_BYTES_1,
        0x0002_0000,
    )]));
    assert!(!appear_ramps(Some(&bytes1_vis2), None, |_, _| true));

    // Attached vehicle passenger while the vehicle is fading skips its own fade.
    let passenger = crate::vehicle::Passenger {
        vehicle: 42,
        seat: 0,
        state: 0,
    };
    assert!(!appear_ramps(Some(&plain), Some(&passenger), |_, _| false,));
}

// ── Harmful colour on a creature with type flag 0x40 ─────────────────────────────────────────────

/// Frostbolt rank 1: `Targets` 0x80 classes it harmful (`0x7fe1b0`); its state kit 3531 tints
/// `0x3C3CFF`.
const FROSTBOLT: u32 = 116;
/// A helpful spell: `Targets` 0x100.
const HELPFUL: u32 = 1243;
/// A template with type flag `0x40` (Patchwerk's PTR DPS test, `0x4c`) and one without.
const SHIELDED_ENTRY: u32 = 33663;
const PLAIN_ENTRY: u32 = 69;
const UNQUERIED_ENTRY: u32 = 4242;

fn colour_app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<AuraProc>()
        .add_message::<crate::creature_anim::KitEffectClear>()
        .add_message::<crate::creature_anim::UnitEffectClear>()
        .add_message::<BodyProcPlay>()
        .add_systems(
            Update,
            (drain_aura_procs, play_body_procs, tick_body_procs).chain(),
        );
    let mut names = crate::names::NameCache::default();
    let record = |type_flags: u32| crate::names::CreatureRecord {
        name: "unit".into(),
        type_flags,
        ..Default::default()
    };
    names.insert_creature(SHIELDED_ENTRY, Some(record(0x4c)));
    names.insert_creature(PLAIN_ENTRY, Some(record(0x4 | 0x8 | 0x80)));
    app.insert_resource(names);
    app.insert_resource(crate::ui_action::Spells {
        catalog: benilla_formats::SpellCatalog::from_displays(HashMap::from([
            (
                FROSTBOLT,
                benilla_formats::SpellDisplay {
                    targets: 0x80,
                    ..Default::default()
                },
            ),
            (
                HELPFUL,
                benilla_formats::SpellDisplay {
                    targets: 0x100,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::ui_action::Spells::empty_for_tests()
    });
    app
}

fn spawn_with_entry(app: &mut App, kind: EntityKind, entry: u32) -> Entity {
    const OBJECT_FIELD_ENTRY: u16 = 3;
    app.world_mut()
        .spawn((
            crate::net::NetEntity {
                kind,
                display_id: None,
                scale: 1.0,
            },
            crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                OBJECT_FIELD_ENTRY,
                entry,
            )])),
        ))
        .id()
}

fn begin(app: &mut App, entity: Entity, spell_id: u32, nodes: Vec<AuraNode>) {
    app.world_mut().write_message(AuraProc::Begin {
        entity,
        spell_id,
        nodes,
        kit_id: 3531,
        body_only: false,
    });
    app.update();
}

const BLUE: [u8; 3] = [0x3c, 0x3c, 0xff];

fn head_tint(app: &App, entity: Entity) -> Option<[u8; 3]> {
    app.world()
        .get::<AuraNodes>(entity)
        .and_then(AuraNodes::head_tint)
}

/// A harmful spell's tint passes a creature with type flag `0x40` by, while the kit's other nodes
/// still install (`0x72668c`-`0x7266a8` jumps to the next proc).
#[test]
fn a_harmful_tint_passes_a_creature_with_type_flag_0x40_by() {
    let mut app = colour_app();
    let shielded = spawn_with_entry(&mut app, EntityKind::Unit, SHIELDED_ENTRY);
    begin(
        &mut app,
        shielded,
        FROSTBOLT,
        vec![AuraNode::Tint(BLUE), AuraNode::Alpha(0.5, 0.0)],
    );
    let n = app
        .world()
        .get::<AuraNodes>(shielded)
        .expect("the alpha node still builds a set");
    assert_eq!(
        n.head_tint(),
        None,
        "no harmful tint on the flagged creature"
    );
    assert_eq!(n.alpha.len(), 1, "the kit's alpha installs");

    let mut app = colour_app();
    let shielded = spawn_with_entry(&mut app, EntityKind::Unit, SHIELDED_ENTRY);
    begin(&mut app, shielded, FROSTBOLT, vec![AuraNode::Tint(BLUE)]);
    assert!(
        app.world().get::<AuraNodes>(shielded).is_none(),
        "a kit whose only node is skipped builds no node set"
    );
}

/// Every other case is tinted: a creature without the flag, a helpful spell on a flagged one, a
/// player (no creature record, `0x72db11`) and a creature whose query has not answered.
#[test]
fn every_other_case_takes_the_tint() {
    let cases = [
        (EntityKind::Unit, PLAIN_ENTRY, FROSTBOLT, "no flag 0x40"),
        (EntityKind::Unit, SHIELDED_ENTRY, HELPFUL, "a helpful spell"),
        (EntityKind::Player, SHIELDED_ENTRY, FROSTBOLT, "a player"),
        (
            EntityKind::Unit,
            UNQUERIED_ENTRY,
            FROSTBOLT,
            "no record yet",
        ),
    ];
    for (kind, entry, spell, what) in cases {
        let mut app = colour_app();
        let unit = spawn_with_entry(&mut app, kind, entry);
        let rgb = if spell == HELPFUL { [1, 2, 3] } else { BLUE };
        begin(&mut app, unit, spell, vec![AuraNode::Tint(rgb)]);
        assert_eq!(head_tint(&app, unit), Some(rgb), "{what}");
    }
}

/// The skip comes before the release of the spell's older tint (`0x7266b4`): a tint installed
/// before the record arrived stays when the kit plays again.
#[test]
fn a_skipped_tint_keeps_the_spells_older_tint() {
    let mut app = colour_app();
    let unit = spawn_with_entry(&mut app, EntityKind::Unit, UNQUERIED_ENTRY);
    begin(&mut app, unit, FROSTBOLT, vec![AuraNode::Tint(BLUE)]);
    assert_eq!(head_tint(&app, unit), Some(BLUE), "no record yet: tinted");
    app.world_mut()
        .resource_mut::<crate::names::NameCache>()
        .insert_creature(
            UNQUERIED_ENTRY,
            Some(crate::names::CreatureRecord {
                type_flags: 0x40,
                ..Default::default()
            }),
        );
    begin(
        &mut app,
        unit,
        FROSTBOLT,
        vec![AuraNode::Tint([9, 9, 9]), AuraNode::Alpha(0.5, 0.0)],
    );
    assert_eq!(
        head_tint(&app, unit),
        Some(BLUE),
        "the replay's tint installs nothing and releases nothing"
    );
}

/// Only the tint case releases the spell's tint (`0x7266b4`; the other caller of `0x7178e0` is the
/// reap, `0x73ebaa`): a kit of the same spell without a tint keeps it.
#[test]
fn a_kit_without_a_tint_keeps_the_spells_tint() {
    let mut app = colour_app();
    let unit = spawn_with_entry(&mut app, EntityKind::Unit, PLAIN_ENTRY);
    begin(&mut app, unit, FROSTBOLT, vec![AuraNode::Tint(BLUE)]);
    begin(&mut app, unit, FROSTBOLT, vec![AuraNode::Alpha(0.5, 0.0)]);
    assert_eq!(head_tint(&app, unit), Some(BLUE));
    begin(&mut app, unit, FROSTBOLT, vec![AuraNode::Tint([1, 2, 3])]);
    let n = app.world().get::<AuraNodes>(unit).unwrap();
    assert_eq!(
        n.tint.iter().map(|&(_, c)| c).collect::<Vec<_>>(),
        vec![[1, 2, 3]],
        "a tint node replaces the spell's own"
    );
}

/// Only the alpha case releases the spell's alpha, and with it the kit's body-only bit
/// (`0x7267b7`): a kit of the same spell without an alpha keeps both.
#[test]
fn a_kit_without_an_alpha_keeps_the_spells_alpha() {
    let mut n = AuraNodes::new(1.0);
    install_kit(&mut n, GHOST, 1, &[AuraNode::Alpha(0.3, 0.0)], true, 0.0);
    install_kit(&mut n, GHOST, 2, &[AuraNode::Tint(BLUE)], false, 1.0);
    assert_eq!(n.alpha, vec![(GHOST, 0.3, 0.0)], "the tint kit keeps it");
    assert_eq!(n.head_tint(), Some(BLUE));
    assert!(n.body_only, "nothing was released, so the latch stands");
    install_kit(&mut n, STEALTH, 3, &[AuraNode::Alpha(0.5, 0.0)], false, 2.0);
    reap(&mut n, GHOST, 3.0);
    assert!(n.body_only, "the kept node still latches its own bit");
    install_kit(&mut n, STEALTH, 3, &[AuraNode::Alpha(1.5, 0.0)], false, 4.0);
    assert!(
        n.alpha.is_empty(),
        "one out of range releases and installs none"
    );
}

/// The tint's float is truncated, not rounded (`0x7266ec`-`0x7266fe`).
#[test]
fn a_tints_colour_is_truncated() {
    let proc = CharProc {
        ty: 1,
        params: [255.75, 0.0, 0.0, 0.0],
    };
    assert_eq!(node_for(proc), Some(AuraNode::Tint([0, 0, 255])));
}

/// Each tint node releases the spell's tint right before it links (`0x7266b4`, per proc), so of two
/// tints in one kit only the second stays; another spell's tint is untouched.
#[test]
fn of_two_tints_in_one_kit_the_second_stays() {
    let mut app = colour_app();
    let unit = spawn_with_entry(&mut app, EntityKind::Unit, PLAIN_ENTRY);
    begin(&mut app, unit, HELPFUL, vec![AuraNode::Tint([7, 7, 7])]);
    begin(
        &mut app,
        unit,
        FROSTBOLT,
        vec![AuraNode::Tint(BLUE), AuraNode::Tint([1, 2, 3])],
    );
    let n = app.world().get::<AuraNodes>(unit).unwrap();
    assert_eq!(
        n.tint.clone(),
        vec![(FROSTBOLT, [1, 2, 3]), (HELPFUL, [7, 7, 7])],
        "the second tint replaced the first, and the other spell's stays"
    );
}

/// The flash makes the same test (`0x72671d`-`0x726739`).
#[test]
fn a_harmful_flash_passes_a_creature_with_type_flag_0x40_by() {
    let flash = |app: &mut App, unit, spell_id| {
        app.world_mut().write_message(BodyProcPlay {
            entity: unit,
            spell_id,
            proc: CharProc {
                ty: 13,
                params: [15_479_296.0, 0.5, 6.0, 0.0],
            },
        });
        app.update();
    };
    let mut app = colour_app();
    let shielded = spawn_with_entry(&mut app, EntityKind::Unit, SHIELDED_ENTRY);
    flash(&mut app, shielded, FROSTBOLT);
    assert_eq!(head_tint(&app, shielded), None, "skipped");
    let cases = [
        (EntityKind::Unit, PLAIN_ENTRY, FROSTBOLT, "no flag 0x40"),
        (EntityKind::Unit, SHIELDED_ENTRY, HELPFUL, "a helpful spell"),
        (EntityKind::Player, SHIELDED_ENTRY, FROSTBOLT, "a player"),
    ];
    for (kind, entry, spell, what) in cases {
        let mut app = colour_app();
        let unit = spawn_with_entry(&mut app, kind, entry);
        flash(&mut app, unit, spell);
        assert_eq!(head_tint(&app, unit), Some([0xec, 0x32, 0x00]), "{what}");
    }
}
