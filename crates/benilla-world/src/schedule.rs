//! The frame ordering contract for the world-transition pipeline: a teleport's loading screen must
//! cover the swap the same frame, so four subsystems run in [`WorldStage`] order within `Update`.
//! Plugins join a stage with `.in_set(..)` and never name one another's functions.

use bevy::prelude::*;

/// The run condition every world-owning subsystem gates on: the world exists only while a
/// character is in it. The camera's gate (`player::setup::gate_world_camera`) is wider: it also
/// renders under an opaque loading screen, which compiles the world's pipelines early.
pub(crate) fn world_is_live(live: Res<WorldLive>) -> bool {
    live.0
}

/// Whether a world is live, written by whatever owns the session. Not a `States`: a mirrored state
/// applies at the next transition point, a frame late for every teardown.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub struct WorldLive(pub bool);

/// The falling edge of [`WorldLive`], the world's teardown trigger: the run condition only stops
/// upkeep, so without it a logout leaves the streamed world resident. Each gated system has its
/// own `Local`, so each sees the edge once.
pub(crate) fn world_left(live: Res<WorldLive>, mut was_live: Local<bool>) -> bool {
    let left = *was_live && !live.0;
    *was_live = live.0;
    left
}

/// Stages of the per-frame world-transition pipeline. A program with no game runs them in this
/// order ([`order_stages`]); the game puts each into its slot of the frame's loop.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldStage {
    /// `net::apply_net_updates`: the world stream into entities, teleport and worldport surfaced
    /// before the player reads them.
    Net,
    /// `player::control`: input and the teleport or worldport snap.
    Input,
    /// `terrain_stream::stream_terrain`: tiles around the possibly just-snapped position, and the
    /// residency (`loading_screen::WorldLoadProgress`) the cover reads.
    Stream,
    /// `loading_screen::drive_loading_screen`: the cover while the surrounding tiles are not
    /// resident, set here and rendered the same frame.
    Present,
}

/// Where a world system's work sits in the frame, by what it reads and writes, for the systems in
/// no [`WorldStage`] or other set of their own, in `Update` and in `PostUpdate`. A game puts each
/// into its loop slot; a program with no game orders `Update`'s against the stages
/// ([`order_stages`]), and `PostUpdate`'s `Update`, `Scene` and `Render` in that order.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldWork {
    /// What follows the world stream into entities: a world left released, a map change
    /// announced, the clip planes the new map validates.
    Net,
    /// The world's upkeep around the camera: the scene, its art and models, their fades and
    /// shades, and in `PostUpdate` the doodads' sequences and the shadow's aim.
    Update,
    /// The scene render's animate (`0x821a20` at `0x79ac13`), after the world's update: in
    /// `PostUpdate`, the sorted models ([`SceneModels`]), the time advance (`0x81c9c0` at
    /// `0x79ac08`) with the game's key walk, then the animate's batch-alpha lane ([`ModelAlphaSet`])
    /// sampling, composing and culling the tracks and posing the bones, then past the transform
    /// pass the scene's cull, joints, cards, effects, sky and draws ([`SceneStep`]).
    Scene,
    /// What reads the frame's drawn set: the sprites nothing showed, the camera the static pass
    /// draws into, the palette census, and in `PostUpdate` the effect streams, the shadow, the
    /// lights and the static pass.
    Render,
}

/// The scene's sorted models (`0x793450` at `0x79ab2f`), at the head of [`WorldWork::Scene`] in
/// `PostUpdate`, ahead of the time advance (`0x81c9c0` at `0x79ac08`): which
/// models animate (`0x823f10` at `0x793551`), then each object's callback (`0x4f9f70`, its update
/// `0x4f8d10` at `0x4f9fdb`): the pre-animate's fade (`0x744030` at `0x73dc4e`) and the animate's
/// world matrix (`0x7197d0` at `0x71fed0`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SceneModels;

/// The frame's occlusion volumes and buffer built (`0x7cd850` at `0x79a7a5`, `0x79a94b`-`0x79a974`),
/// ahead of every drawable kind the sort-table cull and the room walk test.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SceneQueries;

/// The world views' fill (`benilla-scene::scene_draw`), in the world render.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewFill;

/// The layer views' fill (`benilla-scene::scene_draw`), after the frame's last writer of a layer
/// view or its subjects.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerFill;

/// The model visibility authority inside `ModelVisSet`, between `classify_water_side` and
/// `take_up_shown`.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelVisAuthority;

/// The interior room-tracking pass inside `WmoPvsSet`, ahead of `benilla-scene`'s portal walk.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WmoInteriorTrack;

/// The ADT liquid surface cull (`0x7935a0`), ahead of the `WOW_NO_LIQUID` override.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiquidCullSet;

/// The retained static pass's bake, walk and publish, which the WMO groups' lamp pick follows
/// ([`crate::lighting::group_lamps`]): the bake claims each region's group slots.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StaticGxBake;

/// The scene's work in `PostUpdate`, inside [`crate::billboard::BillboardPlace`] and
/// [`WorldWork::Scene`], in 12340's order:
/// the scene render's animate (`0x821a20` at `0x79ac13`) poses each model's bones (`0x82f0f0` at
/// `0x821b4e`) and then its emitters (`0x82d2f0` at `0x830943`), the sky draws at the eye
/// (`0x7f09b0` at `0x79acbc`), and the models' draw callbacks and the spell visuals' lines run in
/// the world's render after it (`0x823cb0` at `0x4f911d`, `0x7f9ec0` at `0x4f91d9`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SceneStep {
    /// The joints and the faced cards.
    Pose,
    /// The particles, the ribbons and the ground effects off the posed joints.
    Effects,
    /// The camera-anchored sky ([`SkyDraw`]).
    Sky,
    /// The lines and strips drawn off a posed model: bowstrings, fishing lines (a model's draw
    /// callback, `0x6f8f50` set at `0x6f9803`), weapon trails, chain beams.
    Draw,
}

/// The sky's draws inside [`SceneStep::Sky`], in `0x7f09b0`'s order.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkyDraw {
    /// The stars (`0x9abd50` at `0x7f0b48`).
    Stars,
    /// The sun (`0x9ac660` at `0x7f0b52`).
    Sun,
    /// The two moons (`0x9ac660` at `0x7f0b5c` and `0x7f0b66`).
    Moons,
    /// The sky dome (`0x9acb00` at `0x7f0b70`).
    Dome,
    /// The clouds (`0x9acd40` at `0x7f0b7a`).
    Clouds,
    /// The sky models (`0x7f08c0` at `0x7f0c1a`).
    Skybox,
}

/// The scene render's animate after its time advance and key walk (`0x821a20` at `0x79ac13`):
/// the batch-alpha sample and the composition that consumes it, ahead of the pose post-passes, and
/// behind the posed models (`0x821b4e`) the visibility authority's skip below the full-alpha floor
/// (`0x821ea3`-`0x821efd`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelAlphaSet;

/// The batch-alpha writers inside [`ModelAlphaSet`]: the appear/despawn ramp, the unit lane, the
/// aura layer and the self feather, each composing this frame's sampled alpha into the part before
/// the water-side classification and the visibility authority.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelAlphaComposeSet;

/// Installs [`WorldLive`] and the boot-order fix below; add it after `DefaultPlugins`, whose
/// `StatesPlugin` seeds the order the fix moves.
pub(crate) struct SchedulePlugin;

impl Plugin for SchedulePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WorldLive>();
        // The sorted models' update (`0x793450` at `0x79ab2f`) before the scene's animate.
        app.configure_sets(
            PostUpdate,
            SceneModels
                .in_set(WorldWork::Scene)
                .before(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate),
        );
        move_initial_state_transition_after_startup(app);
    }
}

/// Chain the [`WorldStage`]s in `Update`, for a program with no game of its own, with the stage
/// readers that need them: the lighting after the wire drain's clock, the camera pose after the
/// controller, and each [`WorldWork`] after the stage it follows. The game slots each into its
/// frame loop instead.
pub fn order_stages(app: &mut App) {
    app.configure_sets(
        Update,
        (
            WorldStage::Net,
            WorldStage::Input,
            WorldStage::Stream,
            WorldStage::Present,
        )
            .chain(),
    )
    .configure_sets(
        Update,
        (
            crate::lighting::LightingResolveSet.after(WorldStage::Net),
            crate::view::CameraPoseSet.after(WorldStage::Input),
            WorldWork::Net
                .after(WorldStage::Net)
                .before(WorldStage::Input),
            WorldWork::Update.after(WorldStage::Input),
            WorldWork::Scene
                .after(WorldWork::Update)
                .before(WorldStage::Present),
            WorldWork::Render.after(WorldStage::Present),
        ),
    );
    // `PostUpdate`'s world update, then the render's scene (`0x79a870` at `0x77effe`), then the
    // rest of the render: the joint and effect-stream writers before their readers.
    app.configure_sets(
        PostUpdate,
        (WorldWork::Update, WorldWork::Scene, WorldWork::Render).chain(),
    );
    // The world render's viewport ahead of its scene (`0x681f60` at `0x4f905a`, `0x4f909f`).
    app.configure_sets(
        PostUpdate,
        bevy::camera::CameraUpdateSystems
            .after(WorldWork::Update)
            .before(WorldWork::Scene),
    );
}

/// Run the initial state's `OnEnter` after startup. `bevy_state` seeds the startup
/// `StateTransition` before `PreStartup` (`bevy_state-0.18.1/src/app.rs:309`), so an `OnEnter`
/// for the boot state would run before the patch chain, the Lua VM, the mixer and every catalog;
/// this moves it after `PostStartup`. Safe while no `Startup` system writes `NextState`;
/// `insert_state`/`init_state` insert `State<S>` at plugin build either way.
fn move_initial_state_transition_after_startup(app: &mut App) {
    use bevy::app::MainScheduleOrder;
    use bevy::state::state::StateTransition;

    let mut order = app.world_mut().resource_mut::<MainScheduleOrder>();
    let before = order.startup_labels.len();
    order.startup_labels.retain(|l| !(**l).eq(&StateTransition));
    // Re-seat only what was there: if `bevy_state` stops seeding it, do not invent it.
    if order.startup_labels.len() < before {
        order.insert_startup_after(PostStartup, StateTransition);
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;
    use bevy::state::app::StatesPlugin;

    use super::SchedulePlugin;

    /// A stand-in for the composing binary's states.
    #[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    enum Screen {
        #[default]
        InWorld,
    }

    #[derive(Resource)]
    struct BuiltAtStartup;

    #[test]
    fn the_initial_states_on_enter_sees_what_startup_built() {
        #[derive(Resource, Default)]
        struct Saw(Option<bool>);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin))
            .add_plugins(SchedulePlugin)
            .insert_state(Screen::InWorld)
            .init_resource::<Saw>()
            .add_systems(Startup, |mut c: Commands| c.insert_resource(BuiltAtStartup))
            .add_systems(
                OnEnter(Screen::InWorld),
                |built: Option<Res<BuiltAtStartup>>, mut saw: ResMut<Saw>| {
                    saw.0 = Some(built.is_some());
                },
            );

        app.update();

        assert_eq!(
            app.world().resource::<Saw>().0,
            Some(true),
            "the initial state's OnEnter ran before Startup — the boot-order trap is back"
        );
    }
}
