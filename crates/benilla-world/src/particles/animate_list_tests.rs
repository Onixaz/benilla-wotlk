//! A placed model's emitters tick on its scene animate list membership, not on the draw set: the
//! effect pass walks the list (`0x821bee`-`0x821c07`) and updates each linked model's emitters
//! (`0x828a00` at `0x821bfd`, `0x8309c0` at `0x828eca`, `0x97eb10` at `0x830d31`).

use super::*;
use crate::doodad_anim::DoodadAnimHost;
use bevy::camera::primitives::Frustum;
use bevy::camera::{Camera, PerspectiveProjection, Projection};
use bevy::ecs::system::RunSystemOnce;
use bevy::time::TimeUpdateStrategy;

/// The real particle sim over a camera at the origin facing WoW +X, 100 ms a frame.
fn sim_app() -> App {
    let mut app = App::new();
    app.add_plugins(bevy::MinimalPlugins);
    app.insert_resource(Assets::<Image>::default());
    app.init_resource::<ParticleTuning>()
        .init_resource::<buffer::EffectQuads>()
        .init_resource::<crate::view::ViewDistance>()
        .init_resource::<crate::wmo_portal::ExteriorWindows>()
        .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
        .init_resource::<crate::liquid::Underwater>()
        .init_resource::<crate::liquid::WaterIndex>()
        .init_resource::<avian3d::collider_tree::ColliderTrees>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ))
        .add_systems(PostUpdate, sim::simulate_particles);
    let looking = Transform::from_translation(Vec3::ZERO).looking_to(
        benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
        Vec3::Y,
    );
    let projection = Projection::Perspective(PerspectiveProjection {
        fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.0,
        near: 0.1,
        far: 1000.0,
        ..default()
    });
    let frustum = Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
    );
    app.world_mut().spawn((
        crate::view::WorldCamera,
        looking,
        GlobalTransform::from(looking),
        frustum,
        Camera::default(),
        projection,
    ));
    app
}

/// A placed doodad's host at a WoW point, as the map doodad culls judge it.
fn spawn_host(app: &mut App, at: [f32; 3], linked: bool) -> Entity {
    let center = benilla_assets::coords::wow_to_bevy(at);
    let host = DoodadAnimHost {
        meshes: Vec::new(),
        fade: EmitterFade::sphere(1.0, center),
        linked,
        // The culls keep what stands ahead of the camera.
        kept: at[0] > 0.0,
        active: false,
        drawn: false,
        parked_at: 0.0,
    };
    app.world_mut()
        .spawn((host, GlobalTransform::from_translation(center)))
        .id()
}

/// Spawns a plain looping emitter through the real spawn path on `host`, with the placement's
/// draw-set gate at the host's centre and its texture resident.
fn spawn_on_host(app: &mut App, host: Entity) -> Entity {
    let center = app.world().get::<DoodadAnimHost>(host).unwrap().fade.center;
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let emitter = ModelEmitter {
        def: crate::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &emitter,
                Transform::from_translation(center),
                EmitterFrames {
                    anchor: Some(host),
                    link_root: Some(host),
                    ..default()
                },
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut().entity_mut(e).insert((
        GlobalTransform::from_translation(center),
        EmitterFade::sphere(1.0, center),
    ));
    e
}

/// Spawns a plain looping emitter with resident texture, explicit frames and an optional fade,
/// placed at `center`.
fn spawn_framed(
    app: &mut App,
    frames: EmitterFrames,
    center: Vec3,
    fade: Option<EmitterFade>,
) -> Entity {
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let emitter = ModelEmitter {
        def: crate::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &emitter,
                Transform::from_translation(center),
                frames,
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    let mut entity = app.world_mut().entity_mut(e);
    entity.insert(GlobalTransform::from_translation(center));
    if let Some(fade) = fade {
        entity.insert(fade);
    }
    e
}

fn set_linked(app: &mut App, host: Entity, linked: bool) {
    app.world_mut()
        .get_mut::<DoodadAnimHost>(host)
        .unwrap()
        .linked = linked;
}

fn cloud(app: &App, e: Entity) -> &ParticleEmitter {
    app.world().get::<ParticleEmitter>(e).unwrap()
}

/// The pool's live count and the oldest live particle's age.
fn pool(app: &App, e: Entity) -> (usize, f32) {
    let c = cloud(app, e);
    let oldest = c.particles.iter().map(|p| p.age).fold(0.0, f32::max);
    (c.live(), oldest)
}

/// Quads pushed so far into the frame's effect stream.
fn pushed(app: &App) -> usize {
    let q = app.world().resource::<buffer::EffectQuads>();
    q.verts.len() + q.particles.len()
}

/// The numbers of the stock water splash: 250 particles at once that live 0.3 s, whose next edge
/// comes while they live, and one after that when they are gone.
#[test]
fn a_burst_fills_its_pool_and_adds_nothing_until_a_slot_is_free() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        c.def.flags |= 0x8000;
        c.def.timing = benilla_formats::EmitTiming::constant(250.0);
        c.def.params = benilla_formats::EmitParams::constant(ParamsNow {
            lifespan: 0.3,
            ..crate::testing::particle_params_now()
        });
    }
    // The first update has no time to emit in.
    app.update();
    app.update();
    let (live, first) = pool(&app, e);
    assert_eq!(live, 86, "0.3 s x 250 x 1.15");
    let rise = |app: &mut App| {
        app.world_mut()
            .get_mut::<ParticleEmitter>(e)
            .unwrap()
            .gate_prev = false;
        app.update();
    };
    rise(&mut app);
    let (live, second) = pool(&app, e);
    assert_eq!(live, 86, "a second edge finds the pool full");
    assert!(second > first, "and the same particles in it");
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(pool(&app, e).0, 0, "the lost ones are not owed");
    rise(&mut app);
    assert_eq!(pool(&app, e).0, 86, "with free slots it bursts again");
    app.world_mut()
        .get_mut::<ParticleEmitter>(e)
        .unwrap()
        .def
        .timing = benilla_formats::EmitTiming::constant(500.0);
    app.update();
    assert_eq!(cloud(&app, e).pool, 86, "it grows with a burst alone");
    rise(&mut app);
    assert_eq!(cloud(&app, e).pool, 172);
}

/// A burst whose particles are all gone while its track is off fires on the track's next edge: the
/// off frame arms it (`0x830a47`-`0x830a49`) ahead of the skip of an idle emitter (`0x830c2f`).
#[test]
fn a_burst_gone_dark_with_no_particles_left_fires_on_its_next_edge() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    let time = |app: &mut App, on: f32| {
        let track = benilla_formats::ScalarAnim {
            period: 0.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, on)],
        };
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        c.def.timing = benilla_formats::EmitTiming::gated_slots(100.0, vec![Some(track)]);
    };
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        c.def.flags |= 0x8000;
        c.def.params = benilla_formats::EmitParams::constant(ParamsNow {
            lifespan: 0.3,
            ..crate::testing::particle_params_now()
        });
    }
    time(&mut app, 1.0);
    app.update();
    app.update();
    let burst = pool(&app, e).0;
    assert!(burst > 0);
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(pool(&app, e).0, 0, "one burst, its track still on");
    time(&mut app, 0.0);
    app.update();
    time(&mut app, 1.0);
    app.update();
    assert_eq!(pool(&app, e).0, burst);
}

/// A pour that keeps more than 1024 particles alive.
#[test]
fn a_pours_pool_is_as_large_as_its_rate_needs() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        c.def.timing = benilla_formats::EmitTiming::constant(3000.0);
        c.def.params = benilla_formats::EmitParams::constant(ParamsNow {
            lifespan: 1.0,
            ..crate::testing::particle_params_now()
        });
    }
    for _ in 0..15 {
        app.update();
    }
    let live = pool(&app, e).0;
    assert!(
        (2400..=3300).contains(&live),
        "about a second's worth, {live}"
    );
    app.world_mut()
        .get_mut::<ParticleEmitter>(e)
        .unwrap()
        .def
        .timing = benilla_formats::EmitTiming::constant(10.0);
    app.update();
    assert_eq!(
        cloud(&app, e).pool,
        3449,
        "a lower rate takes no slots away"
    );
}

/// The cap is on the draw: the particles past it live on.
#[test]
fn an_emitter_draws_the_first_4096_of_its_particles() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    app.world_mut()
        .get_mut::<ParticleEmitter>(e)
        .unwrap()
        .def
        .timing = benilla_formats::EmitTiming::constant(6000.0);
    for _ in 0..12 {
        app.update();
    }
    let before = pushed(&app);
    app.update();
    let live = pool(&app, e).0;
    assert!(live > 4500, "{live} live");
    assert_eq!(pushed(&app) - before, 4096);
}

/// Of a depth-sorted emitter's particles the nearest stay undrawn, in the world's frame and in its
/// model's.
#[test]
fn a_depth_sorted_emitter_draws_its_farthest_particles() {
    for model_space in [false, true] {
        let mut app = sim_app();
        let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
        let e = spawn_on_host(&mut app, host);
        {
            let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
            c.def.flags |= 0x2;
            if model_space {
                c.def.flags |= 0x10;
            }
            assert_eq!(c.def.model_space(), model_space);
            c.def.timing = benilla_formats::EmitTiming::constant(6000.0);
        }
        for _ in 0..12 {
            app.update();
        }
        let c = cloud(&app, e);
        // The camera looks along WoW's +X, Bevy's -Z.
        let depth = |p: &Particle| {
            if model_space {
                p.pos.x
            } else {
                -p.pos.z
            }
        };
        let (drawn, left) = c.particles.split_at(4096);
        assert!(left.len() > 400, "{} undrawn", left.len());
        let nearest = drawn.iter().map(depth).fold(f32::MAX, f32::min);
        let farthest = left.iter().map(depth).fold(f32::MIN, f32::max);
        assert!(nearest >= farthest, "{nearest} drawn, {farthest} not");
    }
}

/// A child with a head and a tail quad draws half as many.
#[test]
fn a_child_emitter_draws_under_the_same_cap() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        let mut def = crate::testing::plain_particle_def();
        def.flags |= 0x8000 | 0x40000;
        def.timing = benilla_formats::EmitTiming::constant(4096.0);
        let mut child = ChildEmitter::bare(def);
        child.texture = c.texture.clone();
        c.accumulator = 1.0;
        c.children = vec![child];
    }
    app.update();
    let before = pushed(&app);
    app.update();
    let c = cloud(&app, e);
    let kids = c.children[0].particles.len();
    assert!(kids > 2048, "{kids} live");
    assert_eq!(pushed(&app) - before, c.live() + 2048);
}

/// A recursion model's emitter takes its pool from its parent's.
#[test]
fn a_child_emitter_bursts_no_more_than_its_pool() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    let mut def = crate::testing::plain_particle_def();
    def.flags |= 0x8000;
    def.timing = benilla_formats::EmitTiming::constant(250.0);
    def.params = benilla_formats::EmitParams::constant(ParamsNow {
        lifespan: 0.3,
        ..crate::testing::particle_params_now()
    });
    let mut child = ChildEmitter::bare(def);
    child.pool = 0;
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        // One slot: 0.9 x 1 x 1.15, truncated.
        c.def.timing = benilla_formats::EmitTiming::constant(1.0);
        c.def.params = benilla_formats::EmitParams::constant(ParamsNow {
            lifespan: 0.9,
            ..crate::testing::particle_params_now()
        });
        c.accumulator = 1.0;
        c.children = vec![child];
    }
    app.update();
    app.update();
    let c = cloud(&app, e);
    assert_eq!((c.pool, c.live()), (1, 1), "the parent's one particle");
    assert_eq!(c.children[0].pool, 86);
    assert_eq!(c.children[0].particles.len(), 86);
}

/// An emitter of 2 a second and its recursion model's of 2 a second for each particle of it: each
/// starts 250 ms in, half its interval.
#[test]
fn a_pour_and_a_childs_pour_start_half_an_interval_in() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    let mut def = crate::testing::plain_particle_def();
    def.timing = benilla_formats::EmitTiming::constant(2.0);
    def.params = benilla_formats::EmitParams::constant(ParamsNow {
        lifespan: 9.0,
        ..crate::testing::particle_params_now()
    });
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        c.def.timing = def.timing.clone();
        c.def.params = def.params.clone();
        c.children = vec![ChildEmitter::bare(def)];
    }
    let mut born = None;
    let mut child_born = None;
    for _ in 0..12 {
        app.update();
        let at = app.world().resource::<Time>().elapsed().as_millis();
        let c = cloud(&app, e);
        if c.live() > 0 {
            born.get_or_insert(at);
        }
        if !c.children[0].particles.is_empty() {
            child_born.get_or_insert(at);
        }
    }
    assert_eq!(born, Some(300), "the step that passes 250 ms");
    assert_eq!(child_born, Some(500), "250 ms of its parent's particle");
}

/// Births of an emitter of `rate` a second 100 yd off over 2 s, and of its child emitter of the
/// same rate, marked [`FullEmissionRate`] or not.
fn births_at_100_yd(marked: bool) -> (usize, usize) {
    let mut app = sim_app();
    let at = benilla_assets::coords::wow_to_bevy([100.0, 0.0, 0.0]);
    let e = spawn_framed(&mut app, EmitterFrames::default(), at, None);
    let mut def = crate::testing::plain_particle_def();
    def.timing = benilla_formats::EmitTiming::constant(40.0);
    def.params = benilla_formats::EmitParams::constant(ParamsNow {
        lifespan: 60.0,
        ..crate::testing::particle_params_now()
    });
    {
        let mut c = app.world_mut().get_mut::<ParticleEmitter>(e).unwrap();
        c.def.timing = def.timing.clone();
        c.def.params = def.params.clone();
        c.children = vec![ChildEmitter::bare(def)];
    }
    if marked {
        app.world_mut().entity_mut(e).insert(FullEmissionRate);
    }
    // The first update steps no time.
    for _ in 0..21 {
        app.update();
    }
    let c = cloud(&app, e);
    (c.live(), c.children[0].particles.len())
}

/// The distance factor is 0.25 at 100 yd (`0x97d8dc`-`0x97d919`), and an emitter with the flag
/// skips it (`0x97d8cf`).
#[test]
fn a_full_rate_emitter_keeps_its_rate_at_100_yd() {
    let (marked, _) = births_at_100_yd(true);
    let (unmarked, _) = births_at_100_yd(false);
    assert_eq!((marked, unmarked), (80, 20));
}

/// A recursion model's emitters never take the flag from their parent's, which `0x6f75f0` walks
/// alone: a particle of either parent births at the factor's quarter.
#[test]
fn a_full_rate_emitters_children_still_thin_out() {
    let (marked, marked_child) = births_at_100_yd(true);
    let (unmarked, unmarked_child) = births_at_100_yd(false);
    // Four times the parents, so about four times the children, never sixteen.
    let per_parent = |child: usize, parent: usize| child as f32 / parent as f32;
    let (a, b) = (
        per_parent(marked_child, marked),
        per_parent(unmarked_child, unmarked),
    );
    assert!(
        (a / b - 1.0).abs() < 0.1,
        "{marked_child}/{marked} against {unmarked_child}/{unmarked}"
    );
}

/// A baked attachment visibility table whose id 0 holds a constant `shown` byte.
fn attachment_track(shown: bool) -> crate::scene_list::AttachmentVisibility {
    let anim = benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, f32::from(u8::from(shown)))],
    };
    let loops = benilla_formats::SeqLoops::new(vec![Some(anim)]).expect("a loop");
    crate::scene_list::AttachmentVisibility(std::sync::Arc::new(
        benilla_formats::AttachmentVisibility::new(vec![Some(loops)]),
    ))
}

/// An emitter whose doodad is not in the animate list holds pool and age even inside the draw set,
/// and resumes once the culls link it (`0x821bf5`-`0x821c07` reaches only linked models).
#[test]
fn an_unlinked_doodads_emitter_freezes_in_view_and_resumes_when_linked() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    for _ in 0..4 {
        app.update();
    }
    let (live, age) = pool(&app, e);
    assert!(
        live > 0 && age > 0.0,
        "linked in view it emits ({live}, {age})"
    );
    assert!(cloud(&app, e).drawn());
    set_linked(&mut app, host, false);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(pool(&app, e), (live, age), "unlinked, pool and age hold");
    assert!(!cloud(&app, e).drawn(), "a frozen cloud pushes no quads");
    set_linked(&mut app, host, true);
    app.update();
    let (_, resumed) = pool(&app, e);
    assert!(
        resumed > age,
        "linked again, the ages advance ({age} -> {resumed})"
    );
}

/// A linked doodad outside the draw set (the culls link a rejected doodad within 10 yd,
/// `0x799a79` -> `0x799aab`) ticks its emitters but pushes no quads: the draw follows the draw set.
#[test]
fn a_linked_doodad_outside_the_draw_set_ticks_its_emitter_but_pushes_no_quads() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [-5.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    for _ in 0..4 {
        app.update();
    }
    let (live, age) = pool(&app, e);
    assert!(
        live > 0 && age > 0.0,
        "linked behind the camera it still emits ({live}, {age})"
    );
    assert!(
        !cloud(&app, e).drawn(),
        "behind the camera it is out of the draw set"
    );
    assert_eq!(pushed(&app), 0, "and nothing out of the draw set is drawn");
    // The same cloud in front of the camera draws, so the zero above is the gate's.
    let ahead = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let seen = spawn_on_host(&mut app, ahead);
    for _ in 0..4 {
        app.update();
    }
    assert!(cloud(&app, seen).drawn());
    assert!(
        pushed(&app) > 0,
        "a linked cloud in the draw set pushes its quads"
    );
}

/// An attached child model out of its attachment is not walked (`0x828f50`/`0x828f57`): its
/// emitter freezes while the child root is hidden and resumes once shown.
#[test]
fn a_hidden_attached_models_emitter_freezes_until_shown() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let child = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            Visibility::Inherited,
        ))
        .id();
    let e = spawn_framed(
        &mut app,
        EmitterFrames {
            owner: Some((child, [0.0; 3])),
            anchor: Some(child),
            link_root: Some(host),
            on_owner_loss: OwnerLoss::Free,
            ..default()
        },
        center,
        Some(EmitterFade::sphere(1.0, center)),
    );
    for _ in 0..4 {
        app.update();
    }
    let (live, age) = pool(&app, e);
    assert!(live > 0 && age > 0.0, "shown it emits ({live}, {age})");
    app.world_mut().entity_mut(child).insert(Visibility::Hidden);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        pool(&app, e),
        (live, age),
        "hidden, the attachment's emitter holds pool and age"
    );
    app.world_mut()
        .entity_mut(child)
        .insert(Visibility::Inherited);
    app.update();
    let (_, resumed) = pool(&app, e);
    assert!(
        resumed > age,
        "shown again, the ages advance ({age} -> {resumed})"
    );
}

/// An attached model's cloud sorts at the depth of the model at the head of its chain
/// (`0x82e371`), an unattached one's at its own model's. Within that depth both sort by the
/// emitter's own place on its own model (`0x822c46`-`0x822ca2`).
#[test]
fn an_attached_models_cloud_sorts_at_its_hosts_origin() {
    let at = |x: f32| benilla_assets::coords::wow_to_bevy([x, 0.0, 0.0]);
    for attached in [false, true] {
        let mut app = sim_app();
        let mut spawn = |x| {
            app.world_mut()
                .spawn(GlobalTransform::from_translation(at(x)))
                .id()
        };
        let (unit, item) = (spawn(12.0), spawn(10.0));
        spawn_framed(
            &mut app,
            EmitterFrames {
                owner: Some((item, [0.0; 3])),
                anchor: Some(item),
                sort_group: Some(unit.to_bits()),
                sort_host: attached.then_some(unit),
                ..default()
            },
            at(10.0),
            None,
        );
        for _ in 0..4 {
            app.update();
        }
        let quads = app.world().resource::<buffer::EffectQuads>();
        let sort = quads.draws.last().and_then(|d| d.sort).expect("it draws");
        assert_eq!(sort.origin, at(if attached { 12.0 } else { 10.0 }));
        let own =
            benilla_assets::coords::wow_to_bevy(crate::testing::plain_particle_def().position);
        assert_ne!(own, Vec3::ZERO, "off its model's origin");
        assert!(
            sort.center.distance(at(10.0) + own) < 1e-3,
            "{:?}",
            sort.center
        );
    }
}

/// A destroyed owner frees its emitter whatever the animate list says: an unlinked emitter whose
/// pool is frozen still despawns with its owner (`0x828a00` decides the update, never the free).
#[test]
fn a_destroyed_owner_frees_an_unlinked_emitters_pool() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let owner = app
        .world_mut()
        .spawn(GlobalTransform::from_translation(center))
        .id();
    let e = spawn_framed(
        &mut app,
        EmitterFrames {
            owner: Some((owner, [0.0; 3])),
            anchor: Some(host),
            link_root: Some(host),
            on_owner_loss: OwnerLoss::Free,
            ..default()
        },
        center,
        Some(EmitterFade::sphere(1.0, center)),
    );
    for _ in 0..4 {
        app.update();
    }
    let (live, age) = pool(&app, e);
    assert!(live > 0 && age > 0.0, "linked, it emits ({live}, {age})");
    set_linked(&mut app, host, false);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(pool(&app, e), (live, age), "unlinked, pool and age hold");
    app.world_mut().entity_mut(owner).despawn();
    for _ in 0..3 {
        app.update();
    }
    assert!(
        app.world().get_entity(e).is_err(),
        "the destroyed owner frees the emitter"
    );
}

/// An attached child model whose parent attachment track keys its slot hidden freezes its
/// emitter until the track shows again (`0x82e550` -> `0x82e5b8`, read at `0x828f50`).
#[test]
fn an_attachment_visibility_track_freezes_the_childs_emitter_until_shown() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let parent = app
        .world_mut()
        .spawn((
            attachment_track(false),
            GlobalTransform::from_translation(center),
        ))
        .id();
    let child = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            Visibility::Inherited,
            crate::model_fade::ParentModel(parent),
            crate::scene_list::AttachedSlot(0),
        ))
        .id();
    let e = spawn_framed(
        &mut app,
        EmitterFrames {
            owner: Some((child, [0.0; 3])),
            anchor: Some(child),
            link_root: Some(parent),
            on_owner_loss: OwnerLoss::Free,
            ..default()
        },
        center,
        Some(EmitterFade::sphere(1.0, center)),
    );
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        pool(&app, e).0,
        0,
        "the hidden slot freezes the emitter from the start"
    );
    app.world_mut()
        .entity_mut(parent)
        .insert(attachment_track(true));
    for _ in 0..4 {
        app.update();
    }
    let (live, age) = pool(&app, e);
    assert!(
        live > 0 && age > 0.0,
        "shown, the emitter ticks ({live}, {age})"
    );
    app.world_mut()
        .entity_mut(parent)
        .insert(attachment_track(false));
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        pool(&app, e),
        (live, age),
        "hidden again, pool and age hold"
    );
    // Another attachment id on the same parent is not the hidden slot.
    app.world_mut()
        .entity_mut(child)
        .insert(crate::scene_list::AttachedSlot(1));
    app.update();
    assert!(pool(&app, e).0 > live, "an id with no hiding track shows");
}

/// The scene gate hides and shows a child root ahead of the frame's draw: the
/// emitters' visibility check reads this frame's `Visibility` writes, not the previous frame's
/// flag, so a just-shown child emits on that frame.
#[test]
fn a_just_shown_child_root_is_visible_this_frame() {
    use bevy::camera::visibility::Visibility;

    let mut app = App::new();
    app.add_plugins(bevy::MinimalPlugins);
    let parent = app.world_mut().spawn(Visibility::Inherited).id();
    let child = app
        .world_mut()
        .spawn((
            Visibility::Inherited,
            crate::model_fade::ParentModel(parent),
            crate::scene_list::AttachedSlot(0),
            ChildOf(parent),
        ))
        .id();
    let seen = app
        .world_mut()
        .run_system_once(move |links: crate::scene_list::ModelLinks| links.shown(child, 0.0))
        .expect("the links system runs");
    assert!(seen, "the gate's live Inherited write shows the child");
    app.world_mut().entity_mut(child).insert(Visibility::Hidden);
    let seen = app
        .world_mut()
        .run_system_once(move |links: crate::scene_list::ModelLinks| links.shown(child, 0.0))
        .expect("the links system runs");
    assert!(
        !seen,
        "the gate's live Hidden write hides the child before propagation"
    );
}

/// The attachment record's byte samples the record bone's own sequence (`0x82e5a1`-`0x82e5ab`
/// indexes the bone state array by the record's bone; `0x82b270` reads that state's sequence at
/// `0x82b280`), so an upper-body overlay's node on bone 1 wins over a heavier base on bone 0.
#[test]
fn an_attachment_visibility_track_samples_the_record_bones_overlay_sequence() {
    use crate::rig_anim::{AnimClock, AnimPlayer};
    use bevy::ecs::system::RunSystemOnce;

    let pose = benilla_assets::PoseSource {
        bone_parents: vec![-1, 0],
        ..Default::default()
    };
    let clip = |seq_index| benilla_assets::AnimClip {
        anim_id: 0,
        seq_index,
        looping: true,
        duration: 4.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
        outgoing_clamps: false,
    };
    let anims = benilla_assets::ModelAnimations {
        clips: vec![clip(0), clip(1)],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimPlayer::default();
    let clock = AnimClock::default();
    player.arm_held(0, 0, &anims.clips[0], 0, &clock);
    player.arm_held(1, 1, &anims.clips[1], 0, &clock);
    let track = |base_shown: bool, overlay_shown: bool| {
        let constant = |v: bool| benilla_formats::KeyAnim {
            period: 0.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, f32::from(u8::from(v)))],
        };
        let loops = benilla_formats::SeqLoops::new(vec![
            Some(constant(base_shown)),
            Some(constant(overlay_shown)),
        ])
        .expect("a loop");
        crate::scene_list::AttachmentVisibility(std::sync::Arc::new(
            benilla_formats::AttachmentVisibility::with_bones(vec![Some((1, loops))]),
        ))
    };
    let mut world = World::new();
    let parent = world.spawn((track(true, false), player, anims)).id();
    let child = world
        .spawn((
            Visibility::Inherited,
            crate::model_fade::ParentModel(parent),
            crate::scene_list::AttachedSlot(0),
        ))
        .id();
    let shown = world
        .run_system_once(move |links: crate::scene_list::ModelLinks| links.shown(child, 0.0))
        .expect("the links system runs");
    assert!(!shown, "the record bone's overlay sequence hides the slot");
    world.entity_mut(parent).insert(track(false, true));
    let shown = world
        .run_system_once(move |links: crate::scene_list::ModelLinks| links.shown(child, 0.0))
        .expect("the links system runs");
    assert!(shown, "the record bone's overlay sequence shows the slot");
}

/// An emitter's clock samples its own bone's sequence and clip time (`0x82d377`/`0x82d37d`
/// indexes the bone-state array by the emitter's bone; `0x82b280` reads that state's sequence),
/// so an upper-body overlay's node on bone 1 wins over a heavier base on bone 0.
#[test]
fn an_emitters_clock_samples_the_overlay_on_its_own_bone() {
    use crate::rig_anim::{AnimClock, AnimPlayer};

    let pose = benilla_assets::PoseSource {
        bone_parents: vec![-1, 0],
        ..Default::default()
    };
    let clip = |seq_index| benilla_assets::AnimClip {
        anim_id: seq_index as u16,
        seq_index,
        looping: true,
        duration: 4.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
        outgoing_clamps: false,
    };
    let anims = benilla_assets::ModelAnimations {
        clips: vec![clip(0), clip(1)],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimPlayer::default();
    let clock = AnimClock::default();
    player.arm_held(0, 0, &anims.clips[0], 500, &clock);
    player.arm_held(1, 1, &anims.clips[1], 100, &clock);

    let mut app = sim_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut def = crate::testing::plain_particle_def();
    def.bone = 1;
    // Slot 0 (the heavier base) is dark; the overlay's slot 1 lights only in [0.05, 0.2) s, so
    // the overlay clip's 0.1 s time is required to emit.
    let gate = |keys: Vec<(f32, f32)>| {
        Some(benilla_formats::ScalarAnim {
            period: 4.0,
            step: true,
            wrap: true,
            gseq: false,
            keys,
        })
    };
    def.timing = benilla_formats::EmitTiming::gated_slots(
        10.0,
        vec![
            Some(benilla_formats::ScalarAnim {
                period: 0.0,
                step: true,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, 0.0)],
            }),
            gate(vec![(0.0, 0.0), (0.05, 1.0), (0.2, 0.0)]),
        ],
    );
    let emitter = ModelEmitter {
        def,
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &emitter,
                Transform::from_translation(center),
                EmitterFrames::default(),
                EmitClock::Host(host),
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        cloud(&app, e).seq,
        Some(1),
        "the emitter's bone 1 reads the overlay's slot, not the heavier base on bone 0"
    );
    assert!(
        pool(&app, e).0 > 0,
        "the emitter's bone 1 reads the overlay's 0.1 s time, so its gate lights and it emits"
    );
}

/// An emitter on a leg bone outside an upper-body overlay's mask keeps the gait's sequence even
/// when the overlay plays heavier: its bone state (`0x82d373`-`0x82d37d`, the emitter's bone
/// times stride `0xac` into the array at model `+0x94`) holds the base, and `0x82b280` reads it.
#[test]
fn an_emitter_on_a_bone_outside_the_overlay_keeps_the_gaits_sequence() {
    use crate::rig_anim::{AnimClock, AnimPlayer};

    // Bone 0 is the root (gait), bone 1 is a foot (inherits bone 0), bone 2 is the upper body.
    let pose = benilla_assets::PoseSource {
        bone_parents: vec![-1, 0, 0],
        ..Default::default()
    };
    let clip = |seq_index| benilla_assets::AnimClip {
        anim_id: seq_index as u16,
        seq_index,
        looping: true,
        duration: 2.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
        outgoing_clamps: false,
    };
    let anims = benilla_assets::ModelAnimations {
        clips: vec![clip(4), clip(7)],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimPlayer::default();
    let clock = AnimClock::default();
    player.arm_held(0, 0, &anims.clips[0], 0, &clock);
    player.arm_held(2, 1, &anims.clips[1], 0, &clock);

    let mut app = sim_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let center = benilla_assets::coords::wow_to_bevy([12.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut def = crate::testing::plain_particle_def();
    def.bone = 1;
    let emitter = ModelEmitter {
        def,
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &emitter,
                Transform::from_translation(center),
                EmitterFrames::default(),
                EmitClock::Host(host),
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        cloud(&app, e).seq,
        Some(4),
        "the foot bone outside the overlay's mask reads the gait's slot, not the heavier overlay's"
    );
}

/// A constant linear looping scalar track for test-built emission params; linear tracks blend
/// the secondary slot (`0x82b340` returns before the blend branch only for a step track).
fn scalar_linear(v: f32) -> benilla_formats::ScalarAnim {
    benilla_formats::ScalarAnim {
        period: 0.0,
        step: false,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, v)],
    }
}

/// An emitter's float parameter tracks blend the bone state's secondary sequence by its blend
/// factor (`0x82b3ca`-`0x82b447`: value = primary + (secondary − primary) · factor), so a base
/// cross-fade from slot 0 to slot 1 reads a gravity between the two slots' values.
#[test]
fn an_emitters_float_params_blend_the_secondary_sequence() {
    use crate::rig_anim::{AnimClock, AnimPlayer, ArmParams};

    let pose = benilla_assets::PoseSource {
        bone_parents: vec![-1],
        ..Default::default()
    };
    let clip = |seq_index| benilla_assets::AnimClip {
        anim_id: seq_index as u16,
        seq_index,
        looping: true,
        duration: 4.0,
        move_speed: 0.0,
        blend_time: 1.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
        outgoing_clamps: false,
    };
    let anims = benilla_assets::ModelAnimations {
        clips: vec![clip(0), clip(1)],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimPlayer::default();
    let clock = AnimClock::default();
    player.arm_bone(0, 0, &anims.clips[0], ArmParams::default(), &clock);
    player.arm_bone(
        0,
        1,
        &anims.clips[1],
        ArmParams {
            blend: true,
            ..ArmParams::default()
        },
        &clock,
    );
    // Hold the outgoing blend weight at 0.25 across the 0.3 s test window.
    let state = player.bone_mut(0).unwrap();
    state.blend_end_ms = 1_000_000;
    state.inv_blend_ms = 1.0 / 1_000_000.0;
    state.amplitude = 0.25;

    let mut app = sim_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut def = crate::testing::plain_particle_def();
    def.params =
        benilla_formats::EmitParams::gravity_slots(vec![scalar_linear(0.0), scalar_linear(10.0)]);
    let emitter = ModelEmitter {
        def,
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &emitter,
                Transform::from_translation(center),
                EmitterFrames::default(),
                EmitClock::Host(host),
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..4 {
        app.update();
    }
    let particles = &cloud(&app, e).particles;
    assert!(!particles.is_empty(), "live particles");
    // Primary slot 1 gravity 10, secondary slot 0 gravity 0, old weight share 0.25 → 7.5.
    let max = particles.iter().map(|p| p.vel.length()).fold(0.0, f32::max);
    assert!(
        (max - 1.5).abs() < 0.05,
        "two 0.1 s steps of blended gravity 7.5 give speed 1.5, got {max}"
    );
}

/// A gated-off emitter holds its last sampled parameter tracks after the first animate
/// (`0x82d3e3`-`0x82d3f3` jumps past every track sample when the enable byte is zero and
/// `model+0x90` is set), so a live pool keeps integrating with the held gravity.
#[test]
fn a_gated_off_emitters_live_pool_holds_its_last_sampled_params() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let step = |keys: Vec<(f32, f32)>| benilla_formats::ScalarAnim {
        period: 4.0,
        step: true,
        wrap: true,
        gseq: false,
        keys,
    };
    let mut def = crate::testing::plain_particle_def();
    def.timing = benilla_formats::EmitTiming::gated_slots(
        10.0,
        vec![Some(step(vec![(0.0, 1.0), (0.15, 0.0), (0.7, 1.0)]))],
    );
    def.params =
        benilla_formats::EmitParams::gravity_slots(vec![step(vec![(0.0, 0.0), (0.15, 100.0)])]);
    let emitter = ModelEmitter {
        def,
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &emitter,
                Transform::from_translation(center),
                EmitterFrames::default(),
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..3 {
        app.update();
    }
    let particles = &cloud(&app, e).particles;
    assert!(
        !particles.is_empty(),
        "the live pool survives the gate window"
    );
    for p in particles {
        assert!(
            p.vel.length() < 1e-3,
            "the gate-off window holds the gravity 0 sampled before 0.15 s, got {:?}",
            p.vel
        );
    }
    for _ in 0..6 {
        app.update();
    }
    assert!(
        cloud(&app, e)
            .particles
            .iter()
            .any(|p| p.vel.length() > 1.0),
        "the gate back on samples the track again"
    );
}

/// `model+0x90` is set only after the model's animate pass at full alpha (`0x828f6d` compares
/// `+0x198` with 1.0, `0x828f7b` stores 1), not on an emitter's first sample: a model still
/// fading in keeps sampling every parameter and rate track while its enable byte is zero
/// (`0x82d3e3`-`0x82d3f3` skips the samples only once that byte is set).
#[test]
fn a_fading_in_models_gated_off_emitter_keeps_sampling_its_tracks() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let step = |keys: Vec<(f32, f32)>| benilla_formats::ScalarAnim {
        period: 4.0,
        step: true,
        wrap: true,
        gseq: false,
        keys,
    };
    let mut def = crate::testing::plain_particle_def();
    def.timing = benilla_formats::EmitTiming::gated_slots(
        10.0,
        vec![Some(step(vec![(0.0, 1.0), (0.15, 0.0), (0.7, 1.0)]))],
    );
    def.params =
        benilla_formats::EmitParams::gravity_slots(vec![step(vec![(0.0, 0.0), (0.15, 100.0)])]);
    let emitter = ModelEmitter {
        def,
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let spawn = |app: &mut App, alpha: f32| {
        let host = app
            .world_mut()
            .spawn(crate::model_fade::ModelAlpha(alpha))
            .id();
        let em = emitter.clone();
        let e = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                spawn_emitter(
                    &mut c,
                    &em,
                    Transform::from_translation(center),
                    EmitterFrames {
                        alpha: Some(host),
                        ..default()
                    },
                    EmitClock::Pinned,
                )
            })
            .unwrap()
            .expect("the emitter spawns");
        app.world_mut()
            .entity_mut(e)
            .insert(GlobalTransform::from_translation(center));
        (host, e)
    };
    let (fading, fading_e) = spawn(&mut app, 0.5);
    let (opaque, opaque_e) = spawn(&mut app, 1.0);
    for _ in 0..4 {
        app.update();
    }
    let fastest = |e: Entity| {
        cloud(&app, e)
            .particles
            .iter()
            .map(|p| p.vel.length())
            .fold(0.0, f32::max)
    };
    assert!(
        fastest(fading_e) > 10.0,
        "the fading model samples the gate-off gravity 100, got {}",
        fastest(fading_e)
    );
    assert!(
        fastest(opaque_e) < 1e-3,
        "the full-alpha model holds the gravity 0 sampled before 0.15 s, got {}",
        fastest(opaque_e)
    );
    assert!(
        app.world()
            .get::<crate::model_fade::ModelAnimatedFullAlpha>(fading)
            .is_none(),
        "a model below full alpha never arms the hold"
    );
    assert!(
        app.world()
            .get::<crate::model_fade::ModelAnimatedFullAlpha>(opaque)
            .is_some(),
        "a full-alpha model arms the hold after its animate pass"
    );
}

/// A draining cloud whose host model was despawned does not arm the dead model: `0x828f7b`
/// stores the full-alpha byte on a model during its own animate pass, so a gone model never
/// gets one and the orphan lives out its pool.
#[test]
fn a_draining_cloud_whose_host_despawned_does_not_arm_it() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let host = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            crate::model_fade::ModelAlpha(1.0),
        ))
        .id();
    let e = spawn_framed(
        &mut app,
        EmitterFrames {
            owner: Some((host, [0.0; 3])),
            anchor: Some(host),
            alpha: Some(host),
            link_root: Some(host),
            on_owner_loss: OwnerLoss::Drain,
            ..default()
        },
        center,
        Some(EmitterFade::sphere(1.0, center)),
    );
    for _ in 0..4 {
        app.update();
    }
    let (live, _) = pool(&app, e);
    assert!(live > 0, "the cloud emits on its host");
    app.world_mut().entity_mut(host).despawn();
    for _ in 0..4 {
        app.update();
    }
    let (draining, _) = pool(&app, e);
    assert!(
        draining > 0 && app.world().get_entity(e).is_ok(),
        "the orphaned pool drains in place"
    );
}

/// A recursion model's emitters are never animated by the scene (`0x97aeb0` creates the model
/// through the scene, `0x97ae00` takes up to 4 of its emitters and sets their flag 0x1): the
/// child cloud keeps the values its emitter was built with (`0x833c02`-`0x833c9d` reads each
/// track's first value), so its track's later key never takes effect on the parent's age.
#[test]
fn a_child_cloud_keeps_the_values_its_emitter_was_built_with() {
    let mut app = sim_app();
    app.insert_resource(Assets::<benilla_assets::M2Model>::default())
        .add_systems(Update, wire_child_emitters);
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    // The child's gravity track opens at 30 and drops to 0 at 50 ms; a sampled track would read
    // 0 on the first frame (age 0.1 s), while the built value is 30.
    let mut child_def = crate::testing::plain_particle_def();
    child_def.timing = benilla_formats::EmitTiming::constant(100.0);
    child_def.params =
        benilla_formats::EmitParams::gravity_slots(vec![benilla_formats::ScalarAnim {
            period: 4.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 30.0), (0.05, 0.0)],
        }]);
    let child = ModelEmitter {
        def: child_def,
        texture: Some(texture.clone()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let model = app
        .world_mut()
        .resource_mut::<Assets<benilla_assets::M2Model>>()
        .add(recursion_model(vec![child]));
    let parent = ModelEmitter {
        def: crate::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: Some(model),
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &parent,
                Transform::from_translation(center),
                EmitterFrames::default(),
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..4 {
        app.update();
    }
    let child = &cloud(&app, e).children[0];
    assert!(
        !child.particles.is_empty(),
        "the child cloud births from its built rate"
    );
    let max = child
        .particles
        .iter()
        .map(|p| p.vel.length())
        .fold(0.0, f32::max);
    assert!(
        max > 1.0,
        "the child integrates with its built gravity 30, not the track's later 0 or the default 0, got {max}"
    );
}

/// A child emitter never reads the host model's full-alpha marker (`0x82d3ec` tests `+0x90` of
/// the model being animated, and the recursion model at `0x97aeb0` never animates, so its
/// `+0x90` stays 0): with the host armed and the child's gate off, the child still emits at its
/// built rate and gravity rather than holding zeroed defaults.
#[test]
fn a_child_cloud_never_reads_the_hosts_full_alpha_hold() {
    let mut app = sim_app();
    app.insert_resource(Assets::<benilla_assets::M2Model>::default())
        .add_systems(Update, wire_child_emitters);
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let host = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            crate::model_fade::ModelAlpha(1.0),
            crate::model_fade::ModelAnimatedFullAlpha,
        ))
        .id();
    let gate_off = benilla_formats::ScalarAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, 0.0)],
    };
    let mut child_def = crate::testing::plain_particle_def();
    child_def.timing = benilla_formats::EmitTiming::gated_slots(100.0, vec![Some(gate_off)]);
    child_def.params =
        benilla_formats::EmitParams::gravity_slots(vec![benilla_formats::ScalarAnim {
            period: 0.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 10.0)],
        }]);
    let child = ModelEmitter {
        def: child_def,
        texture: Some(texture.clone()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let model = app
        .world_mut()
        .resource_mut::<Assets<benilla_assets::M2Model>>()
        .add(recursion_model(vec![child]));
    let parent = ModelEmitter {
        def: crate::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: Some(model),
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &parent,
                Transform::from_translation(center),
                EmitterFrames {
                    alpha: Some(host),
                    ..default()
                },
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..4 {
        app.update();
    }
    let child = &cloud(&app, e).children[0];
    assert!(
        !child.particles.is_empty(),
        "an armed host's full-alpha marker never holds a child cloud's built rate"
    );
    let max = child
        .particles
        .iter()
        .map(|p| p.vel.length())
        .fold(0.0, f32::max);
    assert!(
        max > 1.0,
        "the child integrates with its built gravity 10, got {max}"
    );
}

/// A recursion model holding only `emitters`, as the loader hands it to [`wire_child_emitters`].
pub(crate) fn recursion_model(emitters: Vec<ModelEmitter>) -> benilla_assets::M2Model {
    benilla_assets::M2Model {
        submeshes: Vec::new(),
        bounds: None,
        collision: None,
        hull: Default::default(),
        emitters,
        ribbons: Vec::new(),
        lights: Vec::new(),
        skeleton: benilla_assets::ModelSkeleton {
            joints: Vec::new(),
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        },
        inverse_bindposes: Handle::default(),
        animations: None,
        first_seq_span: None,
        idle_seq_bounds: None,
        sequences: Vec::new(),
        attachments: Vec::new(),
        attachment_visibility: Default::default(),
        markers: Vec::new(),
        portrait_camera: None,
        portrait_camera_rejected: false,
        camera0: None,
        pane_camera: None,
        cameras: Vec::new(),
        string_anchors: None,
        cch_marker: None,
        global_flags: 0,
    }
}

/// A child cloud wired from a resolved recursion model falls on the gravity its emitter was
/// built with: the model's load reads each track's first value (`0x833c6b`-`0x833c7b` for
/// gravity) and, never placed in the scene (`0x97aeb0` creates it, `0x97ae00` binds up to 4 of
/// its emitters), nothing samples its tracks again, so the track's later 0 never takes effect.
#[test]
fn a_wired_child_cloud_falls_on_the_gravity_its_emitter_was_built_with() {
    let mut app = sim_app();
    app.insert_resource(Assets::<benilla_assets::M2Model>::default())
        .add_systems(Update, wire_child_emitters);
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut child_def = crate::testing::plain_particle_def();
    child_def.timing = benilla_formats::EmitTiming::constant(100.0);
    // Built at gravity 50; the parent's age (0.1 s on) would sample the later 0.
    child_def.params =
        benilla_formats::EmitParams::gravity_slots(vec![benilla_formats::ScalarAnim {
            period: 4.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 50.0), (0.05, 0.0)],
        }]);
    let child = ModelEmitter {
        def: child_def,
        texture: Some(texture.clone()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let model = app
        .world_mut()
        .resource_mut::<Assets<benilla_assets::M2Model>>()
        .add(recursion_model(vec![child]));
    let parent = ModelEmitter {
        def: crate::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: Some(model),
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &parent,
                Transform::from_translation(center),
                EmitterFrames::default(),
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..5 {
        app.update();
    }
    let children = &cloud(&app, e).children;
    assert_eq!(
        children.len(),
        1,
        "the recursion model's emitter is wired as a child"
    );
    assert!(
        !children[0].particles.is_empty(),
        "the child cloud births at its built rate"
    );
    let fastest = children[0]
        .particles
        .iter()
        .map(|p| p.vel.length())
        .fold(0.0, f32::max);
    assert!(
        fastest > 1.0,
        "the child integrates its built gravity 50, not the track's later 0: {fastest}"
    );
}

/// A child cloud's emitter emits with its own enable track keyed off and its host model armed at
/// full alpha: `0x97ae8d` sets its emit flag 0x1, which only an animated model's pass clears
/// (`0x830a51`-`0x830a63`), and the full-alpha hold (`0x82d3ec`) reads `+0x90` of the model being
/// animated, never the recursion model `0x97aeb0` creates.
#[test]
fn a_wired_child_cloud_emits_with_its_enable_track_off_under_an_armed_host() {
    let mut app = sim_app();
    app.insert_resource(Assets::<benilla_assets::M2Model>::default())
        .add_systems(Update, wire_child_emitters);
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let host = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            crate::model_fade::ModelAlpha(1.0),
            crate::model_fade::ModelAnimatedFullAlpha,
        ))
        .id();
    let off = benilla_formats::ScalarAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, 0.0)],
    };
    let mut child_def = crate::testing::plain_particle_def();
    child_def.timing = benilla_formats::EmitTiming::gated_slots(100.0, vec![Some(off)]);
    let child = ModelEmitter {
        def: child_def,
        texture: Some(texture.clone()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let model = app
        .world_mut()
        .resource_mut::<Assets<benilla_assets::M2Model>>()
        .add(recursion_model(vec![child]));
    let parent = ModelEmitter {
        def: crate::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: Some(model),
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut c: Commands| {
            spawn_emitter(
                &mut c,
                &parent,
                Transform::from_translation(center),
                EmitterFrames {
                    alpha: Some(host),
                    ..default()
                },
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::from_translation(center));
    for _ in 0..5 {
        app.update();
    }
    let children = &cloud(&app, e).children;
    assert_eq!(
        children.len(),
        1,
        "the recursion model's emitter is wired as a child"
    );
    assert!(
        !cloud(&app, e).particles.is_empty(),
        "the parent cloud emits under the armed host"
    );
    assert!(
        !children[0].particles.is_empty(),
        "the child emits at its built rate: its flag 0x1 stays set and no host hold reaches it"
    );
}

/// An emitter on a unit straight ahead that the culls linked but left out of the draw
/// (`0x793551` after `0x793535`-`0x793546`): the effect pass updates it (`0x828eca`), and its
/// model's cleared draw bits (`0x828eda`, `0x828f05`) keep it out of the draw.
#[test]
fn a_linked_units_emitter_ticks_and_draws_only_while_the_culls_keep_it() {
    use crate::scene_list::{SceneAnimLinked, SceneKept};
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let unit = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            Visibility::Inherited,
            SceneAnimLinked(true),
            SceneKept(false),
        ))
        .id();
    let e = spawn_framed(
        &mut app,
        EmitterFrames {
            owner: Some((unit, [0.0; 3])),
            anchor: Some(unit),
            link_root: Some(unit),
            on_owner_loss: OwnerLoss::Free,
            ..default()
        },
        center,
        None,
    );
    for _ in 0..4 {
        app.update();
    }
    let (live, age) = pool(&app, e);
    assert!(live > 0 && age > 0.0, "left out it ticks ({live}, {age})");
    assert!(!cloud(&app, e).drawn(), "and is not drawn");
    assert_eq!(pushed(&app), 0, "nor pushed");
    app.world_mut().entity_mut(unit).insert(SceneKept(true));
    app.update();
    assert!(cloud(&app, e).drawn(), "kept, it draws that frame");
    assert!(pushed(&app) > 0);
}

/// A placed doodad's emitter draws by its model's cull, not by a test of its own: in full view on a
/// doodad the culls linked by the 10 yd rule alone (`0x799aab`), it ticks undrawn.
#[test]
fn a_left_out_doodads_emitter_in_view_is_not_drawn() {
    let mut app = sim_app();
    let host = spawn_host(&mut app, [10.0, 0.0, 0.0], true);
    let e = spawn_on_host(&mut app, host);
    let keep = |app: &mut App, kept: bool| {
        app.world_mut()
            .get_mut::<DoodadAnimHost>(host)
            .unwrap()
            .kept = kept;
        app.update();
    };
    keep(&mut app, false);
    for _ in 0..4 {
        app.update();
    }
    assert!(pool(&app, e).0 > 0, "left out it ticks");
    assert!(!cloud(&app, e).drawn(), "and is not drawn");
    assert_eq!(pushed(&app), 0);
    keep(&mut app, true);
    assert!(cloud(&app, e).drawn(), "kept, it draws that frame");
    assert!(pushed(&app) > 0);
}

/// An ended effect's particles keep composing onto their parent model (`0x82f25c`-`0x82f279`):
/// they follow the parent's alpha after their own model is gone, times that model's last factor.
/// One that took no parent alpha takes none. With the parent gone too they keep the last alpha,
/// which is Benilla's choice and not a rule of the reference.
#[test]
fn an_ended_effects_particles_follow_its_parents_alpha() {
    use crate::model_fade::{ModelAlpha, OwnAlpha, ParentModel};

    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    for (own_alpha, [alive, shown]) in [(false, [0.125, 0.5]), (true, [0.5, 0.5])] {
        let mut app = sim_app();
        let at = GlobalTransform::from_translation(center);
        let parent = app.world_mut().spawn((ModelAlpha(0.25), at)).id();
        let model = app
            .world_mut()
            .spawn((ModelAlpha(0.5), ParentModel(parent), at))
            .id();
        if own_alpha {
            app.world_mut().entity_mut(model).insert(OwnAlpha);
        }
        let e = spawn_framed(
            &mut app,
            EmitterFrames {
                owner: Some((model, [0.0; 3])),
                anchor: Some(model),
                alpha: Some(model),
                on_owner_loss: OwnerLoss::Drain,
                ..default()
            },
            center,
            None,
        );
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(cloud(&app, e).alpha, alive, "its model lives");
        app.world_mut().entity_mut(model).despawn();
        app.update();
        assert!(pool(&app, e).0 > 0, "its particles outlive it");
        assert_eq!(cloud(&app, e).alpha, alive, "its model is gone");
        app.world_mut().entity_mut(parent).insert(ModelAlpha(1.0));
        app.update();
        assert_eq!(cloud(&app, e).alpha, shown, "the parent shows again");
        app.world_mut().entity_mut(parent).despawn();
        app.update();
        assert!(pool(&app, e).0 > 0, "they are still in the air");
        assert_eq!(
            cloud(&app, e).alpha,
            shown,
            "the parent is gone too: Benilla's choice"
        );
    }
}

/// A frame scene's model on a booth's layer: a unit under the frame's root, a joint with no
/// visibility of its own under the unit and a kit model hung there, a cloud on the unit's body
/// and one on the kit model, both in the frame's scene. Returns `(root, unit, [body, kit])`.
fn frame_model_clouds(app: &mut App) -> (Entity, Entity, [Entity; 2]) {
    use crate::scene_list::FrameSceneMember;
    use bevy::camera::visibility::RenderLayers;
    let layer = RenderLayers::layer(5);
    app.world_mut().spawn((
        bevy::camera::Camera3d::default(),
        Camera::default(),
        GlobalTransform::IDENTITY,
        layer.clone(),
    ));
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let at = GlobalTransform::from_translation(center);
    let root = app.world_mut().spawn((at, Visibility::Visible)).id();
    let unit = app
        .world_mut()
        .spawn((at, Visibility::Inherited, ChildOf(root)))
        .id();
    let joint = app.world_mut().spawn((at, ChildOf(unit))).id();
    let kit = app
        .world_mut()
        .spawn((at, Visibility::Inherited, ChildOf(joint)))
        .id();
    let clouds = [unit, kit].map(|model| {
        let e = spawn_framed(
            app,
            EmitterFrames {
                owner: Some((model, [0.0; 3])),
                anchor: Some(model),
                alpha: Some(model),
                on_owner_loss: OwnerLoss::Free,
                ..default()
            },
            center,
            None,
        );
        app.world_mut()
            .entity_mut(e)
            .insert((layer.clone(), FrameSceneMember));
        e
    });
    (root, unit, clouds)
}

/// The draws `e` made since the stream was last emptied.
fn draws_of(app: &App, e: Entity) -> usize {
    let q = app.world().resource::<buffer::EffectQuads>();
    q.draws.iter().filter(|d| d.main_entity == e).count()
}

fn empty_stream(app: &mut App) {
    *app.world_mut().resource_mut::<buffer::EffectQuads>() = buffer::EffectQuads::default();
}

/// A frame scene's model out of its frame's walk (a select record another one replaced:
/// `0x827560` at `0x4e3d1c`/`0x4e3d3e`; the walk `0x828a00`, children at `0x828f30`-`0x828f5e`)
/// neither ticks nor draws its clouds, its kit model's under a joint included, though its booth
/// camera draws. Back in the walk, its first animate steps them by the whole time it was away
/// (scene time less `model+0x8c`, `0x828ccc`-`0x828cfe`), in tenths up to their lifespan
/// (`0x97acb0`): a one-second cloud away three seconds comes back as if it had run all along.
#[test]
fn a_frame_models_clouds_out_of_its_walk_hold_and_catch_up_on_return() {
    let mut app = sim_app();
    let (_, unit, clouds) = frame_model_clouds(&mut app);
    for _ in 0..4 {
        app.update();
    }
    let held = clouds.map(|e| pool(&app, e));
    for (live, age) in held {
        assert!(
            live > 0 && age > 0.0,
            "in the walk they emit ({live}, {age})"
        );
    }
    assert!(clouds.iter().all(|&e| draws_of(&app, e) > 0), "and draw");
    assert!(
        clouds.iter().all(|&e| cloud(&app, e).walked_in_frame()),
        "the click's frame may withdraw what they drew"
    );
    app.world_mut().entity_mut(unit).insert(Visibility::Hidden);
    empty_stream(&mut app);
    for _ in 0..30 {
        app.update();
    }
    for (e, was) in clouds.iter().zip(held) {
        assert_eq!(pool(&app, *e), was, "out of the walk, pool and age hold");
        assert_eq!(draws_of(&app, *e), 0, "and nothing draws");
        assert!(!cloud(&app, *e).walked_in_frame(), "nothing to withdraw");
    }
    app.world_mut()
        .entity_mut(unit)
        .insert(Visibility::Inherited);
    empty_stream(&mut app);
    app.update();
    for (&e, (_, age)) in clouds.iter().zip(held) {
        let (live, oldest) = pool(&app, e);
        // 3.1 s at a one-second life: ten tenths, every held particle gone, a full second of
        // births at ten a second.
        assert!(
            live >= 9 && oldest > 0.8,
            "back, it stepped by the time away ({live} live, oldest {oldest}, was {age})"
        );
        assert!(draws_of(&app, e) > 0, "and draws that frame");
        assert!(cloud(&app, e).walked_in_frame());
    }
}

/// A model under a stage whose art is still coming is passed over with all on it (`0x828a0c`-
/// `0x828a12`): its clouds hold, then catch up once the stage stands.
#[test]
fn a_frame_models_clouds_hold_on_a_stage_still_loading() {
    let mut app = sim_app();
    let (root, _, clouds) = frame_model_clouds(&mut app);
    app.world_mut()
        .entity_mut(root)
        .insert(crate::scene_list::FrameUnloaded);
    for _ in 0..6 {
        app.update();
    }
    for e in clouds {
        assert_eq!(pool(&app, e), (0, 0.0), "on a loading stage nothing emits");
        assert_eq!(draws_of(&app, e), 0, "or draws");
    }
    app.world_mut()
        .entity_mut(root)
        .remove::<crate::scene_list::FrameUnloaded>();
    app.update();
    for e in clouds {
        let (live, oldest) = pool(&app, e);
        assert!(
            live >= 4 && oldest > 0.3,
            "the stage up, they step by the wait ({live} live, oldest {oldest})"
        );
    }
}
