//! The frame on one page (#1368): `Update` runs in the order of one pass of 12340's main loop
//! (`0x47eff0`), each system in the slot whose work it does. This file alone orders the slots and
//! puts every existing set into one; a plugin orders its own systems inside their slot only, and
//! [`tests`] fails a cross-slot order declared anywhere else.
//!
//! Systems with no 12340 counterpart sit in the slot of what they read and write: the art scopes
//! with the stream around the camera ([`WorldStep::Stream`]), the quad lane and the loading cover
//! where the render draws them.
//!
//! The idle step keeps 12340's handler list (`0x4804f0`): [`IdleList`] holds the registered
//! handlers in their run order, each registered and unregistered at 12340's moment, and
//! [`run_idle`] runs them in that order with the `World` lent. The movement (2.0) runs ahead of every
//! 0.0 handler and the world frame's (-1000.0) behind them; the 0.0 group is the one order in the
//! frame that moves at runtime: a `/reload` re-registers the UI idle in front of the client idle,
//! and auto-combat runs first while it exists.
//!
//! 12340's idle handlers and where benilla runs each:
//!
//! | Handler | Priority | Registered, unregistered | benilla |
//! |---|---|---|---|
//! | `0x7659c0`, the console's idle | 7.0 | console make `0x76601d` (`0x765ff0` at `0x766239`) | [`IdleHandler::Console`]: the `repeat` command's pending line, once per call (`0x7659fd`-`0x765a2a`); the drop-down console's slide it also runs has no screen in benilla |
//! | `0x6f1490`, the movement idle | 2.0 | world entry `0x4015d3` (from `0x405662`), game destroy `0x4065f7` | [`IdleHandler::Movement`]: our player's control, the transports, then the other players |
//! | `0x6e2be0`, auto-combat | 0.0 | the combat-mode enter's auto-ranged path `0x6e4b3a`, taken with `autoRangedCombat` on and an auto-ranged spell known (`0x6e4995`-`0x6e49a3`; else the melee enter `0x6e4a99` -> `0x6e2610`); the teardown `0x6e16e5`, the exit `0x6cf2b1`, our destroy `0x6e5142` | [`IdleHandler::AutoCombat`]: [`crate::spell::auto_combat::idle`] |
//! | `0x80ddd0`, the periodic client triggers | 0.0 | first trigger `0x80df27`, last `0x80e048` | not run: benilla casts no client-triggered spell (#1682) |
//! | `0x403340`, the client idle | 0.0 | world entry `0x40566e`, game destroy `0x40652f` | [`IdleHandler::Client`]: the game time's tick (`0x40334a` -> `0x7e27f0`), then the zone update (`0x6d7bb0` at `0x403352`) |
//! | `0x52af40`, the UI idle | 0.0 | FrameXML init `0x52ae4f`, UI shutdown `0x529112`, both inside a `/reload` (`0x52b03e`, `0x52b043`) | [`IdleHandler::Ui`] |
//! | `0x4c9910`, the zone sounds' idle | 0.0 | world entry `0x4055e7` -> `0x4c9bd7` (`0x4c9bd0`'s first registration), game destroy `0x406510` -> `0x4c9bf6` | [`IdleHandler::ZoneSounds`]: the zone audio scheduler, with the Lua music loop and the server's plays ahead of it |
//! | `0x4d2390`, the water sounds' idle | 0.0 | world entry `0x4055e7` -> `0x4c9bd0`'s `0x4c9bdf` jump to `0x4d2740`, registered at `0x4d2747`; game destroy `0x4c9c16` -> `0x4d2750`, unregistered at `0x4d276f` | [`IdleHandler::WaterSounds`]: the nearest-liquid ambient loop (`drive_liquid_loop`); registered after the zone sounds at equal priority, so it runs first (`0x4804f0`) |
//! | `0x4dab40`, the glue screen's idle | 0.0 | glue init `0x4dbb27` (process start, `0x4041ef`), glue shutdown `0x4dbbf9` | [`IdleHandler::Glue`]: the glue screens' polls and raises (`drive_glue_mgr`), then the world entry's owed login and its game init |
//! | `0x4f8730`, the world frame's idle | -1000.0 | world frame create `0x4fae91`, destroy `0x4fa3b3` | [`IdleHandler::WorldFrame`]: the active mover's display, its tracking walk (`0x6deb8c` -> `0x7317a0`) |

use bevy::ecs::schedule::{ExecutorKind, ScheduleLabel};
use bevy::prelude::*;

use benilla_world::schedule::{WorldStage, WorldWork};

/// One pass of 12340's main loop (`0x47eff0`), in its order. Bevy's `First` and `PreUpdate` run
/// ahead of it (the OS input queue read into the key and button planes, as `0x869e00` hands the
/// input pass its events), and `PostUpdate` after it, as the paint's tail: the world update's
/// engine half, the render and the present ([`PostPaint`]).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GameLoop {
    /// The event timers (`0x481100` at `0x47f113`): the client timers (`0x403370`) that came due,
    /// earliest first ([`run_timers`]).
    Timers,
    /// The input pass (`0x480410` at `0x47f12d`): every key and click of the frame, in arrival
    /// order, to the keyboard frames, the click handlers and the bindings, before any packet.
    Input,
    /// The network poll (`0x47dc20` at `0x47f149` -> `0x401fd0` -> `0x464bc0`): the packet
    /// handlers in wire order.
    Net,
    /// The posted events (`0x480bd0` at `0x47f14f`): benilla posts no event to a context queue, so
    /// no system runs here.
    Posted,
    /// The idle (`0x47dbc0` at `0x47f15b`): the registered handlers in their list order
    /// ([`run_idle`]).
    Idle,
    /// The paint (`0x47dc50` at `0x47f163` -> `0x4a8720`): the layer update and the world update
    /// ([`PaintStep`]); the rest of it runs in `PostUpdate` ([`PostPaint`]).
    Paint,
}

/// The poll's steps (`0x47dc20` at `0x47f149`), in [`GameLoop::Net`]: its event's handlers run
/// last-registered-first (`0x47d770`), so their order is the registration history's. The network
/// poll (`0x401fd0`) registers at startup (`0x4042b3`) after the sound's two handlers, and the
/// run-time ones after it; benilla keeps that first order as fixed steps, because the handlers
/// whose place moves are the sound's (its device, music, volume and voice work), which hold no
/// state a handler or the UI reads in the frame. 12340 re-registers the sound's two on every sound restart, which then runs them ahead of
/// the poll, and its two run-time ones in the order they happened to register.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NetStep {
    /// The last paint's present callback (`0x4a8aaa` -> `0x4a8ab0`) with the capture's outcome,
    /// which benilla's render hands back after the paint, so it is taken at the next frame's head.
    Present,
    /// The handlers registered at run time, ahead of the poll: the sound device change's
    /// (`0x4c66b0`, registered by the device callback at `0x4c6707`) and the glue music's update
    /// (`0x986080`, registered at `0x9862b0` when the music starts), each ahead of the other when
    /// it registered last; benilla runs the device change first.
    Runtime,
    /// The network poll (`0x401fd0`): the packet stream ([`WorldStage::Net`]).
    Packets,
    /// What the packets' handlers do in their calls, run by benilla after the stream from what it
    /// wrote, until each moves into its handler: the data first, then the passes that raise
    /// events, which fire as each returns.
    Handlers,
    /// The passes of [`NetStep::Handlers`] that raise events.
    Raise,
    /// The sound's two handlers as startup registers them, ahead of the network poll so behind it
    /// in the run: the sound interface's update (`0x4ca7b0`, `0x4c84eb`) and the sound engine's
    /// heartbeat (`0x87c4b0`, `0x87c9c5`). A sound restart unregisters both (`0x4c7c2c`,
    /// `0x87e017` from `0x4c7c3d`) and its init (`0x4c82e0`, from `0x4c7c50`, `0x4c7dc7`,
    /// `0x4c7f55`, the device check's `0x4c6692` and the panel's restart `0x985d43`) registers
    /// them again, after the poll; benilla keeps them behind it.
    Startup,
}

/// The paint's steps (`0x4a8720`) in `Update`; its render and present follow the world update's
/// engine half in `PostUpdate` ([`PostPaint`]).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PaintStep {
    /// The UI's layer update (`0x495810` -> `0x495320`), its strata walked from the lowest
    /// (`0x4953a0`-`0x4953d1`): every shown frame's update in its walk slot, the world frame's
    /// own work ([`WorldFrameWork`]) in the world frame's, after its `OnUpdate`.
    LayerUpdate,
    /// The world update (`0x4fa5f0`, reached from the render `0x4fb080` -> `0x4faf90`), in its
    /// call order ([`WorldStep`]).
    WorldUpdate,
}

/// The drains after the layer update's walk, inside [`crate::ui_host::script::UiDrain`], each standing
/// in for work 12340 runs in a call, each step with the open issue that moves it there: the
/// frames', then the present's.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LayerDrain {
    /// The cursor's park on the arrow under the loading cover and with no VM (the glue screens),
    /// where 12340 writes the mode only inside calls: the glue's arrow from the cursor init
    /// (`0x6163c3`, art `0x616499`) (#1929). Every other cursor write and payload change rebuilds
    /// the device cursor inside its call (`0x616818`, `0x616937`, `0x616506`, `0x6167f3` ->
    /// `0x6162c0`).
    Cursor,
    /// The engine's own CVar writes' callbacks, which 12340 runs inside the set (`0x7668ec`,
    /// #1707).
    Cvars,
    /// The barber close's owed stand request, which 12340 runs inside the close (`0x52e9f0` ->
    /// `0x52ea5f`, #1712); the posture queue reads it.
    Barber,
    /// The screenshot ask, whose capture 12340 takes after the present (`0x682a00`, #1674).
    Present,
}

/// The world update's steps (`0x4fa5f0`), in its call order, inside [`PaintStep::WorldUpdate`].
/// Day and night's own call (`0x4f8410` at `0x4fa820`) only hands it its inputs (the camera, the
/// time of day, the last weather update's intensity); its resolve runs inside the world's update
/// ([`WorldStep::DayNight`]). 12340's other calls there have no benilla system of their own yet:
/// the object effect managers and the pending portraits (`0x744140` at `0x4faa47`, `0x616e80` at
/// `0x4faa4c`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WorldStep {
    /// The passengers' walk (`0x74b130` at `0x4fa7ae`).
    Passengers,
    /// The camera (`0x607b00` at `0x4fa7bc`), with its view calls drained ahead of it, then its lens
    /// and view (`0x5fe880` at `0x4fa812`).
    Camera,
    /// The sound listener at the camera (`0x4c5b20`, `0x4fa98e`-`0x4faa3f`).
    Listener,
    /// Every visible object's display (`0x4d4b30` at `0x4faa74`), with the missiles' flights and
    /// the spells in transit benilla moves beside it (`0x703b00` at `0x4faa88`, `0x804c10` at
    /// `0x4faa9b`).
    Objects,
    /// The effect and missile lists after every object's display (`0x6fa450` at `0x4faa83`,
    /// `0x703b00` at `0x4faa88`): each missed arrival's log, ahead of the world at the camera.
    Lists,
    /// The world's update at the camera (`0x7831a0` at `0x4faadf`), its head: the frame time
    /// (`0x7831bc`), the area of interest (`0x780860` at `0x783209`), the map's prepare (`0x7b6b00`
    /// at `0x783352`) and the viewer's locate (`0x795d40` at `0x783381`): the terrain and art
    /// streamed around the camera, the camera's area and its WMO group.
    Stream,
    /// Its day and night (`0x7816f0` at `0x783394`): the light, sky, skybox and clouds at the
    /// camera, and the sky's parts shown off them.
    DayNight,
    /// Its weather (`0x78d170` at `0x7833f5`), after the day and night that read the last one.
    Weather,
    /// The rest of it: the characters' ambient at our player's area (`0x782560` at `0x783434`),
    /// then the scene the render draws: its art, models, fades and shades, and the viewer's liquid
    /// the scene render decides at its head (`0x790920` at `0x79a888`).
    World,
    /// The tail's missile trajectory update (`0x6fe7e0` at `0x4fabb2`).
    Tail,
    /// Every unit's display facing turned toward its goal (`0x739630` at `0x4fabb7`).
    Facing,
    /// The world state UI timers (`0x5488f0` at `0x4fabbc`), the update's last call.
    StateTimers,
}

/// The world's update's head inside [`WorldStep::Stream`] (`0x7831a0`), in its call order.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StreamStep {
    /// The frame time it stores first (`0x7831bc`).
    FrameTime,
    /// The area of interest (`0x780860` at `0x783209`) and the map's prepare (`0x7b6b00` at
    /// `0x783352`): the focus published, the terrain and art streamed around it.
    Interest,
    /// The viewer's locate (`0x795d40` at `0x783381`), on what the stream left resident: the
    /// interior claims and the portal flood, then the area under the viewer.
    Locate,
}

/// The render's steps, [`RenderStep::Ahead`] at the head of `PostUpdate` and the rest inside
/// [`PostPaint::Render`], in the paint's order (`0x4a8720`): its layers
/// from the lowest z, the UI's (z 1.0, `0x495f97`) first, whose strata are built and rendered one
/// at a time (`0x494ee0` at `0x49544f`, `0x494f30` at `0x495456`, looped at `0x495461`): the world
/// frame's, the lowest, renders its callback (`0x4fb080` queues `0x4faf90` at `0x4fb0a1`), the
/// world update and the world render under every other frame, whose strata build after it; then
/// the loading screen's layer (z 9.0, `0x40aa83`) and the fading screen's (z 10.0, `0x5ed53e`),
/// every layer drawn through the one quad pass ([`crate::ui_host::screen_layer`]). A step that
/// moves a view or a node after the scene's animate sets what follows from it for its own entities
/// (`benilla_world::camera_step`, `benilla_world::rig_anim`), so each strata's writes draw in its
/// paint as 12340's do.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RenderStep {
    /// Work 12340 runs ahead of the paint that benilla still runs here, at `PostUpdate`'s head
    /// before the world update's engine half and the scene, so it keeps 12340's order against the
    /// scene's keys and every render step: a dead socket's channel teardown (the poll at
    /// `0x47f149`, #1796), and the font engine's build, which 12340 has up before any text draws.
    Ahead,
    /// The world frame's render after the world update (`0x4faf90`): the name text (`0x7e6480` at
    /// `0x4fb036`), the world render (`0x4f8ea0` at `0x4fb03d`) past its scene
    /// ([`PostPaint::Scene`]), with the sounds and shakes the scene's keys play, and the world text
    /// (`0x7e5140` at `0x4fb042`).
    World,
    /// The batches of the strata over the world frame's, built (`0x494ee0` at `0x49544f`) after its
    /// callback: the nameplates' gate and seat (`0x725890` at `0x4f90dd`, in the world render), the
    /// frames' draws, the model panes' and the minimap's, each lending the `World` to its raises.
    UiBatches,
    /// The batches rendered (`0x494f30` at `0x495456`): the append lane's quads, the plates and
    /// marks, the model booths, and the UI mesh they make.
    UiRender,
    /// The layers over the UI's, in z order: the loading screen's cover (z 9.0, `0x40aa83`), then
    /// the fading screen's tick and draw (z 10.0, `0x5ed53e`; `0x5ed219`, `0x5ed3a4`) and the
    /// cinematic its end starts (`0x5ed429`); then the world camera's switch and the software
    /// cursor, which read the cover, and the quads of every layer packed for the draw.
    Layers,
    /// The instruments that read the drawn frame ([`Probe::Read`]), after everything they read.
    Read,
}

/// The dev instruments, which have no 12340 counterpart, by what they do: [`Probe::Act`] drives the
/// client as a player does, so it runs in the input pass (`0x480410`), where a player's keys,
/// clicks and typed lines run; [`Probe::Read`] reads the frame, so it runs with the render.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Probe {
    /// Keys, clicks, chat lines, Lua chunks and the window, as a player's input.
    Act,
    /// Counters, censuses and readbacks of the frame's state.
    Read,
}

/// The paint's tail, `PostUpdate`, which Bevy runs after every `Update` step and before the render
/// sub-app draws: behind the idle's leftovers ([`RenderStep::Ahead`]), the world update's work
/// there, the render's scene, then the render that reads both and the
/// present. Its chain keeps 12340's order, the world at the camera (`0x7831a0` at `0x4faadf`)
/// ahead of the render (`0x4f8ea0` at `0x4fb03d`): the world update runs whole before the render
/// reads it, in the same frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PostPaint {
    /// The world at the camera: the doodads' sequences and the shadow's aim.
    WorldUpdate,
    /// The world's target, where the world render sets its viewport (`0x681f60` at `0x4f905a` in
    /// `0x4f8ea0` at `0x4fb03d`), then its scene (`0x79a870` at `0x77effe`): the sorted models'
    /// update (`0x793450` at `0x79ab2f`), which models animate, their fade, tilt and the units'
    /// pre-animate (`0x71fa90` at `0x73dadc`), then the time advance (`0x81c9c0` at `0x79ac08`),
    /// its key walk and the units' key handlers, then the animate (`0x821a20` at `0x79ac13`)
    /// sampling, composing and culling the batch alpha and posing and placing the models,
    /// the cull, the cards and effects on them and the camera-anchored
    /// sky, then the models' draw callbacks and the spell visuals' lines (`0x823cb0` at
    /// `0x4f911d`, `0x7f9ec0` at `0x4f91d9`); [`benilla_world::schedule::WorldWork::Scene`].
    Scene,
    /// The render, in its steps ([`RenderStep`]).
    Render,
    /// The present (`0x682a00`), which Bevy's render sub-app runs after the main schedules: here,
    /// Bevy's asset flush again for what the render changed ([`flush_after_render`]), so the draw
    /// that presents prepares it this frame.
    Present,
}

/// The world frame's own update (`0x4fa040`), after its base layer update runs its `OnUpdate`
/// (`0x4fa052` -> `0x490770`): the tick's walk runs it in the world frame's slot
/// ([`run_world_frame_work`]), so a frame earlier in the walk runs before it, and its children
/// (stratum WORLD, `0x4fad83`) and every higher stratum after. In its order: the chat bubbles'
/// world step (`0x4fa057` -> `0x56d050`), the nameplate focus (`0x4fa0c8`-`0x4fa0ee`), the mouse
/// hit test (`0x4fa13a` -> `0x4f9da0`) on the focus the last walk's mouse move left (`0x4953f8`),
/// the cursor's mode on its verdict (`0x4fa314`, `0x4fa31e`), the object track (`0x4fa329` ->
/// `0x4f5980`), the input control's step's angle report (`0x4fa33c` -> `0x5fab70` -> `0x5fac4b`),
/// the interact target (`0x4fa34a`), the corpse distance (`0x4fa34f`), the spirit healer's
/// (`0x4fa354`) and the pending mail's countdown (`0x4fa360`).
#[derive(ScheduleLabel, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct WorldFrameWork;

/// The VM's world frame step: [`WorldFrameWork`] on the lent `World`, from the world frame's walk
/// slot. Its systems lend the `World` again around their own raises. A harness with no camera rig
/// (a headless client ticking the stock UI) has no world view to hit-test, and skips it.
pub(crate) fn run_world_frame_work(_: &mlua::Lua) {
    crate::ui_host::script::safe_world::with_world(|world| {
        if world.contains_resource::<crate::player::CameraControl>() {
            let _ = world.try_run_schedule(WorldFrameWork);
        }
    });
}

/// A handler on 12340's idle list. Its work is the schedule [`IdleWork`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum IdleHandler {
    /// `0x7659c0`, the console's idle: registered at 7.0 when the console is made (`0x76601d`), at
    /// process start, never unregistered; its work is [`crate::host::console::console_idle`].
    Console,
    /// `0x6f1490`, the movement idle: registered at 2.0 by the movement init (`0x4015d3`, from the
    /// game init at `0x405662`), unregistered by the game's destroy (`0x4065f7`). Our player's
    /// control and its teleport snap, the transports (`0x6f14ae`); the cast a move start ends is the
    /// move verb's, in the input pass (`0x5faa40`); the input control's per-frame step's angle
    /// report is the world frame's work (`0x4fa33c` -> `0x5fab70` -> `0x5fac4b`), and mouselook's
    /// vehicle pitch is the relative move's in the input pass (`0x5fba60` at `0x512ce7`, the UI
    /// top's mouse-motion filter `0x512cd0` in `0x480410`).
    Movement,
    /// `0x6e2be0`, auto-combat: registered by the combat-mode enter's auto-ranged path
    /// (`0x6e4b3a`), which `0x6d71e0`'s term takes (`autoRangedCombat` on and an auto-ranged spell
    /// known, `0x6e4a81`-`0x6e4a94`); its work is [`crate::spell::auto_combat::idle`].
    AutoCombat,
    /// `0x403340`, the client idle: the game time's tick (`0x40334a` -> `0x7e27f0`), then the
    /// zone update (`0x6d7bb0` at `0x403352`), on every tenth call (`0x6d7bb8`).
    Client,
    /// `0x52af40`, the UI idle: a pending `/reload` (`0x52b03e`), then, in a call that did not
    /// reload ([`UiIdleStep`]), the power regen's rune tick (`0x52b21a`; its predicted-power legs
    /// `0x728a5e`-`0x728a87` are #1693), the held chat lines (`0x52b224` -> `0x5098b0`), the quest
    /// watch timers (`0x52b229`), the dynamic macros
    /// (`0x52b22e` -> `0x566660`), the unique signals (`0x52b247` -> `0x614760`) and the idle
    /// logout, sit and AFK legs (`0x52b273`-`0x52b349`).
    Ui,
    /// `0x4c9910`, the zone sounds' idle: registered at 0.0 at the world entry (`0x4055e7` ->
    /// `0x4c9bd7`), unregistered at the game destroy (`0x406510` -> `0x4c9bf6`); its work is the
    /// zone audio scheduler, with the Lua music loop and the server's plays ahead of it.
    ZoneSounds,
    /// `0x4d2390`, the water sounds' idle: registered at 0.0 at the world entry (`0x4055e7` ->
    /// `0x4c9bd0`'s `0x4c9bdf` jump to `0x4d2740`, registered at `0x4d2747`), unregistered at the
    /// water shutdown (`0x4c9c16` -> `0x4d2750`, `0x4d276f`); its work is
    /// [`crate::sound::liquid_loop::drive_liquid_loop`].
    WaterSounds,
    /// `0x4dab40`, the glue screen's idle: registered at the glue init (`0x4dbb27`), at process
    /// start, so it runs behind every later 0.0 registration: the glue screens' polls, each event
    /// raised at its arm, then the world-entry leg, the owed login (`0x4db95a`) and the game init
    /// with the UI load (`0x4db8f5` -> `0x405540`), one per call.
    Glue,
    /// `0x4f8730`, the world frame's idle: registered at -1000.0 when the world frame is made
    /// (`0x4fae91`), with FrameXML, and unregistered when it goes (`0x4fa3b3`). With an active
    /// player (`0x4f874e`) it updates the mover's display (`0x6deb30` at `0x4f875a`): the
    /// auto-tracking test (`0x6deb71`), then the follow and Click to Move walk (`0x7317a0` at
    /// `0x6deb8c`).
    WorldFrame,
}

/// The UI idle's two steps inside [`IdleWork`]`(`[`IdleHandler::Ui`]`)`: a call that reloads
/// returns 1 after the reload (`0x52b052`-`0x52b05c`), so the rest runs only in a call that did
/// not, such as the re-registered entry's run behind the walk's marker.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum UiIdleStep {
    /// The pending `/reload` (`0x52affa`-`0x52b04d`); it sets [`UiIdleReloaded`].
    Reload,
    /// Everything after it (`0x52b05d` on).
    Rest,
}

/// Whether this call of the UI idle reloaded: written by its [`UiIdleStep::Reload`] leg each call.
#[derive(Resource, Default, Debug)]
pub(crate) struct UiIdleReloaded(pub(crate) bool);

/// A UI init in flight across frames. The reference's UI init (`0x52a980`) blocks its main loop
/// until it returns, repainting only the loading screen from inside it (`0x40a920`): no timer,
/// packet or idle handler runs meanwhile, so whatever arrives is handled after it, in wire order,
/// by the UI it built. Ours runs a slice a frame so the screen can repaint, and between slices the
/// event timers and the network poll stand ([`GameLoop::Timers`], [`GameLoop::Net`]); inside a
/// `/reload`, a call inside the UI idle (`0x52b03e`, `0x52b043`), the idle walk stands too, and
/// only the reload's own continuation runs in its slot ([`IdleStep::Held`]). The input is the
/// loading screen's to cut ([`crate::glue::loading_screen::CoverInput`]).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UiInitInFlight {
    /// The init is a `/reload`'s, which holds the idle walk too.
    pub(crate) reload: bool,
}

/// Run condition: no UI init holds the loop ([`UiInitInFlight`]).
pub(crate) fn loop_not_held(held: Option<Res<UiInitInFlight>>) -> bool {
    held.is_none()
}

/// Run condition: no `/reload` holds the idle walk ([`UiInitInFlight`]).
pub(crate) fn idle_not_held(held: Option<Res<UiInitInFlight>>) -> bool {
    !held.is_some_and(|h| h.reload)
}

/// Run condition: a `/reload` holds the idle walk, and its continuation runs instead.
pub(crate) fn idle_held(held: Option<Res<UiInitInFlight>>) -> bool {
    !idle_not_held(held)
}

/// The idle slot's order around [`run_idle`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum IdleStep {
    /// A held `/reload`'s next slice, ahead of the walk, which runs on the frame it ends.
    Held,
}

impl IdleHandler {
    /// Every handler benilla has a schedule for.
    pub(crate) const ALL: [IdleHandler; 9] = [
        IdleHandler::Console,
        IdleHandler::Movement,
        IdleHandler::AutoCombat,
        IdleHandler::Client,
        IdleHandler::Ui,
        IdleHandler::ZoneSounds,
        IdleHandler::WaterSounds,
        IdleHandler::Glue,
        IdleHandler::WorldFrame,
    ];

    /// The priority each registers with: the console's 7.0 (`0x766008` loads it for `0x76601d`),
    /// the movement's 2.0 (`0x4015be` loads it for `0x4015d3`),
    /// the world frame's -1000.0 (`0x4fae86` for `0x4fae91`), and a plain registration's 0.0
    /// (`0x47d770`, the glue's `0x47d3c0` with 0.0 at `0x4dbb17`, and the two sound idles at
    /// `0x4c9bd7` and `0x4d2747`).
    fn priority(self) -> f32 {
        match self {
            IdleHandler::Console => 7.0,
            IdleHandler::Movement => 2.0,
            IdleHandler::WorldFrame => -1000.0,
            IdleHandler::AutoCombat
            | IdleHandler::Client
            | IdleHandler::Ui
            | IdleHandler::ZoneSounds
            | IdleHandler::WaterSounds
            | IdleHandler::Glue => 0.0,
        }
    }
}

/// One handler's work, run by [`run_idle`] with the `World` lent.
#[derive(ScheduleLabel, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct IdleWork(pub(crate) IdleHandler);

/// One registration on the list.
#[derive(Debug, Clone, Copy)]
struct IdleEntry {
    handler: IdleHandler,
    priority: f32,
}

/// The idle's handler list as 12340 keeps it (`0x4804f0`): run in descending priority, a new entry
/// in front of the first one of equal or lower priority, so among equal priorities the last
/// registered runs first.
#[derive(Resource, Default, Debug)]
pub(crate) struct IdleList {
    entries: Vec<IdleEntry>,
    /// While [`run_idle`] walks the list, the walk's marker: it sits in front of
    /// `entries[marker]`, the next to run (`0x480ad0`).
    marker: Option<usize>,
}

impl IdleList {
    /// Register `handler` (`0x47d770` -> `0x4804f0`): in front of the first entry of equal or lower
    /// priority, past the walk's marker (`0x480579`).
    pub(crate) fn register(&mut self, handler: IdleHandler) {
        let priority = handler.priority();
        let at = self
            .entries
            .iter()
            .position(|e| e.priority <= priority)
            .unwrap_or(self.entries.len());
        self.entries.insert(at, IdleEntry { handler, priority });
        if let Some(m) = self.marker.as_mut() {
            if at < *m {
                *m += 1;
            }
        }
        debug!("idle list: {handler:?} registered, {:?}", self.order());
    }

    /// Unregister `handler` (`0x47d790` -> `0x480d30`): every entry of it, at once, walk or not.
    pub(crate) fn unregister(&mut self, handler: IdleHandler) {
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].handler == handler {
                self.entries.remove(i);
                if let Some(m) = self.marker.as_mut() {
                    if i < *m {
                        *m -= 1;
                    }
                }
            } else {
                i += 1;
            }
        }
        debug!("idle list: {handler:?} unregistered, {:?}", self.order());
    }

    /// The handlers in run order.
    pub(crate) fn order(&self) -> Vec<IdleHandler> {
        self.entries.iter().map(|e| e.handler).collect()
    }
}

/// Register `handler` on the world's idle list, if it has one.
pub(crate) fn register_idle(world: &mut World, handler: IdleHandler) {
    if let Some(mut list) = world.get_resource_mut::<IdleList>() {
        list.register(handler);
    }
}

/// Unregister `handler` from the world's idle list, if it has one.
pub(crate) fn unregister_idle(world: &mut World, handler: IdleHandler) {
    if let Some(mut list) = world.get_resource_mut::<IdleList>() {
        list.unregister(handler);
    }
}

/// The idle's dispatch (`0x47dbc0` -> `0x480ad0`): a marker walks the list, stepping past each
/// handler before it runs it with the `World` lent, so a handler removed ahead of the marker never
/// runs and one registered ahead of it runs this frame: the UI idle a `/reload` re-registers runs
/// again behind its first run.
pub(crate) fn run_idle(world: &mut World) {
    let Some(mut list) = world.get_resource_mut::<IdleList>() else {
        return;
    };
    list.marker = Some(0);
    loop {
        let mut list = world.resource_mut::<IdleList>();
        let m = list.marker.unwrap_or(usize::MAX);
        let Some(entry) = list.entries.get(m).copied() else {
            list.marker = None;
            break;
        };
        list.marker = Some(m + 1);
        let _ = world.try_run_schedule(IdleWork(entry.handler));
    }
}

/// A client timer (`0x403370`) on the event timers' queue, by its callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientTimer {
    /// `0x573670`, the ready check's 30 s close, armed for the initiator (`0x57486b`).
    ReadyCheck,
    /// `0x5cf870`, the duel countdown's next line, armed 1 s out by its own run (`0x5cf8e2`).
    DuelCountdown,
    /// `0x6dbe30`, the area-trigger check, armed 100 ms out by the game init (`0x6d2fe2`) and by
    /// its own run (`0x6dbe42`).
    AreaTrigger,
    /// `0x6b9340`, a slot's account-data save, armed 30 s out by each save (`0x6b94a1`); the
    /// earliest slot's stands for the slot timers.
    AccountData,
    /// `0x403b70`, the load of the map `SMSG_NEW_WORLD` named, armed on 0 ms by its handler
    /// (`0x403dcb`).
    NewWorldLoad,
}

impl ClientTimer {
    const ALL: [ClientTimer; 5] = [
        ClientTimer::ReadyCheck,
        ClientTimer::DuelCountdown,
        ClientTimer::AreaTrigger,
        ClientTimer::AccountData,
        ClientTimer::NewWorldLoad,
    ];

    /// When it comes due on the timer clock, `None` while it is not armed.
    fn due(self, world: &World) -> Option<f64> {
        match self {
            ClientTimer::ReadyCheck => world
                .get_non_send_resource::<benilla_ui::script::UiScript>()?
                .ready_check_timer_due(),
            ClientTimer::DuelCountdown => crate::windows::duel::countdown_due(world),
            ClientTimer::AreaTrigger => {
                crate::game_world::area_trigger::area_trigger_timer_due(world)
            }
            ClientTimer::AccountData => crate::host::account_data::save_timer_due(world),
            ClientTimer::NewWorldLoad => crate::net::new_world_load_due(world),
        }
    }

    /// Its callback, with the `World` lent around its raises.
    fn run(self, world: &mut World) {
        match self {
            ClientTimer::ReadyCheck => crate::windows::party::ready_check_timer(world),
            ClientTimer::DuelCountdown => crate::windows::duel::tick_countdown(world),
            ClientTimer::AreaTrigger => crate::game_world::area_trigger::check_area_triggers(world),
            ClientTimer::AccountData => crate::host::account_data::run_save_timer(world),
            ClientTimer::NewWorldLoad => crate::net::run_new_world_load(world),
        }
    }
}

/// The clock a client timer is armed and tested on (`0x86ae20`, the one `GetTime` reads at
/// `0x6081f4`): the VM's, which a world with no VM stands in for with the real time it is seeded
/// from.
pub(crate) fn timer_clock_now(world: &World) -> f64 {
    match world.get_non_send_resource::<benilla_ui::script::UiScript>() {
        Some(script) => script.get_time(),
        None => world
            .get_resource::<Time<bevy::time::Real>>()
            .map_or(0.0, |t| t.elapsed_secs_f64()),
    }
}

/// The queue's head (`0x481163`): the armed timer due first, the earlier in [`ClientTimer::ALL`]
/// on a tie.
fn earliest(timers: [(ClientTimer, Option<f64>); 5]) -> Option<(f64, ClientTimer)> {
    timers
        .into_iter()
        .filter_map(|(t, due)| due.map(|due| (due, t)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// The event timers' dispatch (`0x481100`): the clock is read once (`0x48113c`), then the queue's
/// head, its earliest timer (`0x481163`), runs while it is due at that read (`0x4811a4`-`0x4811ab`),
/// off the queue before its callback (`0x4811ce`). One a callback arms is due after the read.
pub(crate) fn run_timers(world: &mut World) {
    let now = timer_clock_now(world);
    loop {
        let head = earliest(ClientTimer::ALL.map(|t| (t, t.due(world))));
        let Some((due, timer)) = head.filter(|h| h.0 <= now) else {
            break;
        };
        timer.run(world);
        // A timer is off the queue once run: one whose callback left it armed as it was is done.
        if timer.due(world) == Some(due) {
            warn!("client timers: {timer:?} stayed due after its run");
            break;
        }
    }
}

/// Declares the loop's order and puts every set into its slot.
pub(crate) struct GameLoopPlugin;

impl Plugin for GameLoopPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<IdleList>()
            .init_resource::<UiIdleReloaded>();
        // The console's make and the glue init at process start (`0x766239`, `0x4041ef` ->
        // `0x4dbb27`), ahead of every other registration.
        {
            let mut list = app.world_mut().resource_mut::<IdleList>();
            list.register(IdleHandler::Console);
            list.register(IdleHandler::Glue);
        }
        for handler in IdleHandler::ALL {
            let mut schedule = Schedule::new(IdleWork(handler));
            // One handler's work after another, as 12340 runs it; the systems hold too little each
            // to pay for handing them to the pool.
            schedule.set_executor_kind(ExecutorKind::SingleThreaded);
            app.add_schedule(schedule);
        }
        // The in-world gate runs in the handlers that move our player as it does in `Update`.
        for handler in [IdleHandler::Movement, IdleHandler::WorldFrame] {
            app.configure_sets(
                IdleWork(handler),
                benilla_session::char_select::InWorldGated
                    .run_if(in_state(benilla_session::char_select::ClientState::InWorld)),
            );
        }
        let mut schedule = Schedule::new(WorldFrameWork);
        schedule.set_executor_kind(ExecutorKind::SingleThreaded);
        app.add_schedule(schedule);
        app.configure_sets(
            IdleWork(IdleHandler::Ui),
            (
                UiIdleStep::Reload,
                UiIdleStep::Rest.run_if(|reloaded: Res<UiIdleReloaded>| !reloaded.0),
            )
                .chain(),
        );
        // The loop, the one place its order is declared.
        app.configure_sets(
            Update,
            (
                GameLoop::Timers,
                GameLoop::Input,
                GameLoop::Net,
                GameLoop::Posted,
                GameLoop::Idle,
                GameLoop::Paint,
            )
                .chain(),
        );
        // A UI init in flight holds the timers and the poll, and a `/reload` the walk too.
        app.configure_sets(
            Update,
            (
                GameLoop::Timers.run_if(loop_not_held),
                GameLoop::Net.run_if(loop_not_held),
                IdleStep::Held.in_set(GameLoop::Idle).before(run_idle),
            ),
        );
        app.configure_sets(
            Update,
            (PaintStep::LayerUpdate, PaintStep::WorldUpdate)
                .chain()
                .in_set(GameLoop::Paint),
        );
        // The paint's tail, after every `Update` step, behind the idle's leftovers.
        app.configure_sets(
            PostUpdate,
            (
                RenderStep::Ahead,
                PostPaint::WorldUpdate,
                PostPaint::Scene,
                PostPaint::Render,
                PostPaint::Present,
            )
                .chain(),
        );
        // The scene's culls, shows and hides land ahead of the views' fill, which the render reads.
        app.configure_sets(
            PostUpdate,
            PostPaint::Scene.before(benilla_world::scene_draw::ViewFill),
        );
        app.configure_sets(
            PostUpdate,
            (
                RenderStep::World,
                RenderStep::UiBatches,
                RenderStep::UiRender,
                RenderStep::Layers,
                RenderStep::Read,
            )
                .chain()
                .in_set(PostPaint::Render),
        );
        // The model frames', booths' and minimap's views list what the steps above built.
        app.configure_sets(
            PostUpdate,
            benilla_world::scene_draw::LayerFill
                .in_set(PostPaint::Render)
                .after(RenderStep::Layers)
                .before(RenderStep::Read),
        );
        app.add_systems(
            Update,
            (
                run_timers.in_set(GameLoop::Timers),
                run_idle.in_set(GameLoop::Idle).run_if(idle_not_held),
            ),
        );
        map_sets(app);
        map_post_sets(app);
        // The asset events publish what the scene's keys and effects changed, after its step.
        app.configure_sets(
            PostUpdate,
            PostPaint::Scene.before(bevy::asset::AssetEventSystems),
        );
        app.edit_schedule(Update, |schedule| {
            schedule.add_build_pass(EngineAfterLoop);
        });
        app.edit_schedule(PostUpdate, |schedule| {
            schedule.add_build_pass(EngineAroundRender);
        });
    }

    fn finish(&self, app: &mut App) {
        // Once every asset type is registered.
        paint_tail_assets(app, &FlushAtPresent);
    }
}

/// Something added to an app per asset type.
pub(crate) trait PerAsset {
    fn add<A: bevy::asset::Asset>(&self, app: &mut App);
}

/// Every asset type the paint's tail writes, each handed to `each`: the textures, meshes and
/// materials of the render's draws, the sky's at the scene, and those the pipelines' warm touches.
pub(crate) fn paint_tail_assets(app: &mut App, each: &impl PerAsset) {
    use benilla_assets::materials::{LiquidMaterial, TerrainMaterial, WowModelMaterial};
    each.add::<Image>(app);
    each.add::<Mesh>(app);
    each.add::<StandardMaterial>(app);
    each.add::<WowModelMaterial>(app);
    each.add::<TerrainMaterial>(app);
    each.add::<LiquidMaterial>(app);
    each.add::<benilla_world::sky::SkyMaterial>(app);
    each.add::<benilla_world::clouds::CloudMaterial>(app);
    each.add::<benilla_world::sun::CelestialMaterial>(app);
    each.add::<benilla_world::sun::StarMaterial>(app);
    each.add::<crate::ui_host::pass::UiQuadMaterial>(app);
}

/// Bevy's asset flush again at the present ([`flush_after_render`]).
struct FlushAtPresent;

impl PerAsset for FlushAtPresent {
    fn add<A: bevy::asset::Asset>(&self, app: &mut App) {
        flush_after_render::<A>(app);
    }
}

/// Bevy's asset flush for `A` again at the present ([`PostPaint::Present`]), named
/// `flush_at_present<A>`: its first run sits ahead of the bounds pass the render reads, so a
/// change the render makes is queued after it; this one hands it to the draw this frame, as
/// 12340's paint (`0x4a8720`) draws what each layer set in it. A harness without `A` gets none.
pub(crate) fn flush_after_render<A: bevy::asset::Asset>(app: &mut App) {
    if app.world().contains_resource::<Assets<A>>() {
        let name = format!(
            "benilla_app::game_loop::flush_at_present<{}>",
            std::any::type_name::<A>()
        );
        app.add_systems(
            PostUpdate,
            IntoSystem::into_system(Assets::<A>::asset_events)
                .with_name(name)
                .run_if(Assets::<A>::asset_events_condition)
                .in_set(PresentFlush),
        );
    }
}

/// The present's asset flushes ([`flush_after_render`]), the last of the paint's tail.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PresentFlush;

/// Bevy's and its plugins' own `Update` systems (the window close, the terminal's exit, the
/// screenshots' trigger, the render's checks) are no 12340 work and sit in no slot; they run after
/// the loop, with `PostUpdate` as the paint's tail, so each takes what the frame's loop wrote and
/// none can land between two of its slots. Most are private to their crates, so the order is added
/// at build, from every loop system to each of them; a system declared against a loop node keeps
/// that order instead.
#[derive(Debug)]
struct EngineAfterLoop;

impl bevy::ecs::schedule::ScheduleBuildPass for EngineAfterLoop {
    type EdgeOptions = ();

    fn add_dependency(
        &mut self,
        _from: bevy::ecs::schedule::NodeId,
        _to: bevy::ecs::schedule::NodeId,
        _options: Option<&()>,
    ) {
    }

    fn collapse_set(
        &mut self,
        _set: bevy::ecs::schedule::SystemSetKey,
        _systems: &indexmap::IndexSet<
            bevy::ecs::schedule::SystemKey,
            bevy::platform::hash::FixedHasher,
        >,
        _flattening: &bevy::ecs::schedule::graph::DiGraph<bevy::ecs::schedule::NodeId>,
    ) -> impl Iterator<Item = (bevy::ecs::schedule::NodeId, bevy::ecs::schedule::NodeId)> {
        std::iter::empty()
    }

    fn build(
        &mut self,
        _world: &mut World,
        graph: &mut bevy::ecs::schedule::ScheduleGraph,
        flat: &mut bevy::ecs::schedule::graph::Dag<bevy::ecs::schedule::SystemKey>,
    ) -> Result<(), bevy::ecs::schedule::ScheduleBuildError> {
        use bevy::ecs::schedule::graph::Direction;
        use bevy::ecs::schedule::{ApplyDeferred, NodeId};
        use bevy::ecs::system::System;
        let slots: Vec<_> = [
            GameLoop::Timers,
            GameLoop::Input,
            GameLoop::Net,
            GameLoop::Posted,
            GameLoop::Idle,
            GameLoop::Paint,
        ]
        .into_iter()
        .filter_map(|slot| graph.system_sets.get_key(slot.intern()))
        .collect();
        // A node with every set above it, in the hierarchy.
        let hierarchy = graph.hierarchy().graph();
        let lineage = |node: NodeId| {
            let (mut found, mut stack) = (vec![node], vec![node]);
            while let Some(n) = stack.pop() {
                for parent in hierarchy.neighbors_directed(n, Direction::Incoming) {
                    if !found.contains(&parent) {
                        found.push(parent);
                        stack.push(parent);
                    }
                }
            }
            found
        };
        // A node is in the loop when a slot is among the sets above it.
        let in_loop = |node: NodeId| {
            lineage(node)
                .iter()
                .any(|n| matches!(n, NodeId::Set(key) if slots.contains(key)))
        };
        let dependency = graph.dependency().graph();
        let (mut inside, mut engine) = (Vec::new(), Vec::new());
        for (key, system, _) in graph.systems.iter() {
            // The build's own sync points sit between the loop's systems.
            if System::type_id(&**system) == std::any::TypeId::of::<ApplyDeferred>() {
                continue;
            }
            let node = NodeId::System(key);
            if in_loop(node) {
                inside.push(key);
                continue;
            }
            // A system ordered against a loop node is placed by that order, not as the engine's.
            let placed = lineage(node).into_iter().any(|n| {
                dependency
                    .neighbors_directed(n, Direction::Incoming)
                    .chain(dependency.neighbors_directed(n, Direction::Outgoing))
                    .any(in_loop)
            });
            if !placed {
                engine.push(key);
            }
        }
        let edges = flat.graph_mut();
        for &e in &engine {
            for &l in &inside {
                edges.add_edge(l, e);
            }
        }
        Ok(())
    }
}

/// Bevy's and its plugins' own `PostUpdate` systems against the render ([`PostPaint::Render`]),
/// and the present, for each pair whose access conflicts and that no declared order places: a pass
/// the render reads (an engine system some render system runs after: the asset
/// events, bounds, visibility) runs ahead of it, and so does a writer of an asset store the
/// present flushes (egui's textures); the rest (the materials' and meshes' change marks) after it
/// and the present's flush, so the draw prepares what the render wrote this frame.
#[derive(Debug)]
struct EngineAroundRender;

impl bevy::ecs::schedule::ScheduleBuildPass for EngineAroundRender {
    type EdgeOptions = ();

    fn add_dependency(
        &mut self,
        _from: bevy::ecs::schedule::NodeId,
        _to: bevy::ecs::schedule::NodeId,
        _options: Option<&()>,
    ) {
    }

    fn collapse_set(
        &mut self,
        _set: bevy::ecs::schedule::SystemSetKey,
        _systems: &indexmap::IndexSet<
            bevy::ecs::schedule::SystemKey,
            bevy::platform::hash::FixedHasher,
        >,
        _flattening: &bevy::ecs::schedule::graph::DiGraph<bevy::ecs::schedule::NodeId>,
    ) -> impl Iterator<Item = (bevy::ecs::schedule::NodeId, bevy::ecs::schedule::NodeId)> {
        std::iter::empty()
    }

    fn build(
        &mut self,
        world: &mut World,
        graph: &mut bevy::ecs::schedule::ScheduleGraph,
        flat: &mut bevy::ecs::schedule::graph::Dag<bevy::ecs::schedule::SystemKey>,
    ) -> Result<(), bevy::ecs::schedule::ScheduleBuildError> {
        use bevy::ecs::schedule::graph::Direction;
        use bevy::ecs::schedule::{ApplyDeferred, NodeId, SystemKey};
        use bevy::ecs::system::System;
        use std::collections::{HashMap, HashSet};
        let ours: Vec<_> = [
            RenderStep::Ahead.intern(),
            PostPaint::WorldUpdate.intern(),
            PostPaint::Scene.intern(),
            PostPaint::Render.intern(),
            PostPaint::Present.intern(),
        ]
        .into_iter()
        .filter_map(|slot| graph.system_sets.get_key(slot))
        .collect();
        let Some(render) = graph.system_sets.get_key(PostPaint::Render.intern()) else {
            return Ok(());
        };
        // The idle's leftovers at the tail's head and the present's flush at its end are ordered
        // as the render's own work is.
        let ahead = graph.system_sets.get_key(RenderStep::Ahead.intern());
        let present = graph.system_sets.get_key(PostPaint::Present.intern());
        let hierarchy = graph.hierarchy().graph();
        let above = |key: SystemKey| {
            let (mut found, mut stack) = (HashSet::new(), vec![NodeId::System(key)]);
            while let Some(n) = stack.pop() {
                for parent in hierarchy.neighbors_directed(n, Direction::Incoming) {
                    if let NodeId::Set(set) = parent {
                        found.insert(set);
                    }
                    stack.push(parent);
                }
            }
            found
        };
        let (mut renders, mut engine) = (Vec::new(), Vec::new());
        for (key, system, _) in graph.systems.iter() {
            if System::type_id(&**system) == std::any::TypeId::of::<ApplyDeferred>() {
                continue;
            }
            let sets = above(key);
            if sets.contains(&render)
                || ahead.is_some_and(|a| sets.contains(&a))
                || present.is_some_and(|p| sets.contains(&p))
            {
                renders.push(key);
            } else if !ours.iter().any(|s| sets.contains(s)) {
                engine.push(key);
            }
        }
        let conflict = |a: SystemKey, b: SystemKey| {
            let (Some(x), Some(y)) = (graph.systems.get(a), graph.systems.get(b)) else {
                return false;
            };
            x.system.is_exclusive() || y.system.is_exclusive() || !x.access.is_compatible(&y.access)
        };
        // Every node each system reaches, in the declared order.
        let reach = |from: SystemKey| {
            let edges = flat.graph();
            let (mut seen, mut stack) = (HashSet::new(), vec![from]);
            while let Some(n) = stack.pop() {
                for m in edges.neighbors_directed(n, Direction::Outgoing) {
                    if seen.insert(m) {
                        stack.push(m);
                    }
                }
            }
            seen
        };
        let render_reach: HashMap<SystemKey, HashSet<SystemKey>> =
            renders.iter().map(|&r| (r, reach(r))).collect();
        // Each present flush's asset store: an engine system that writes it runs ahead of the
        // flush, so its change reaches this frame's draw; one that reads the events, after.
        let flush = graph.system_sets.get_key(PresentFlush.intern());
        let stores: HashMap<SystemKey, Vec<bevy::ecs::component::ComponentId>> = renders
            .iter()
            .filter(|&&r| flush.is_some_and(|f| above(r).contains(&f)))
            .filter_map(|&r| {
                let access = graph.systems.get(r)?.access.combined_access();
                let ids = access
                    .resource_writes()
                    .filter(|&id| {
                        world.components().get_name(id).is_some_and(|n| {
                            n.to_string().starts_with("bevy_asset::assets::Assets<")
                        })
                    })
                    .collect();
                Some((r, ids))
            })
            .collect();
        let writes_store = |e: SystemKey, r: SystemKey| {
            let (Some(ids), Some(x)) = (stores.get(&r), graph.systems.get(e)) else {
                return false;
            };
            let access = x.access.combined_access();
            ids.iter().any(|&id| access.has_resource_write(id))
        };
        let mut add = Vec::new();
        for &e in &engine {
            let from_engine = reach(e);
            let read_by_render = renders.iter().any(|r| from_engine.contains(r));
            for &r in &renders {
                if from_engine.contains(&r) || render_reach[&r].contains(&e) || !conflict(e, r) {
                    continue;
                }
                add.push(if read_by_render || writes_store(e, r) {
                    (e, r)
                } else {
                    (r, e)
                });
            }
        }
        // Bevy's PostUpdate systems that conflict with the key handlers' exclusive steps run ahead
        // of them, so the scene's handlers see the engine's updates first.
        let handlers: Vec<SystemKey> = graph
            .systems
            .iter()
            .filter(|(_, system, _)| {
                let name = system.name().to_string();
                name.ends_with("::units::creature_anim::impact::route_swing_impacts")
                    || name.ends_with("::units::vehicle::passenger::answer_vehicle_keys")
                    || name.ends_with("::spell::swing_refusal::show_swing_refusal")
            })
            .map(|(key, _, _)| key)
            .collect();
        for handler in handlers {
            for suffix in [
                "bevy_sprite_render::texture_slice::computed_slices::compute_slices_on_asset_event",
                "bevy_light::directional_light::validate_shadow_map_size",
                "bevy_light::cluster::add_clusters",
            ] {
                let engine_key = graph
                    .systems
                    .iter()
                    .find(|(_, system, _)| system.name().to_string().ends_with(suffix))
                    .map(|(key, _, _)| key);
                if let Some(engine_key) = engine_key {
                    add.push((engine_key, handler));
                }
            }
        }
        let edges = flat.graph_mut();
        for (a, b) in add {
            edges.add_edge(a, b);
        }
        Ok(())
    }
}

/// A test app's paint tail, configured here as every slot is: the scene, then the render, with the
/// engine passes `scene` names inside the scene.
#[cfg(test)]
pub(crate) fn fixture_paint_tail(app: &mut App, scene: &[bevy::ecs::schedule::InternedSystemSet]) {
    app.configure_sets(PostUpdate, (PostPaint::Scene, PostPaint::Render).chain());
    for &set in scene {
        app.configure_sets(PostUpdate, set.in_set(PostPaint::Scene));
    }
}

/// `PostUpdate`'s sets into their steps: the world crate's world update and scene, then the
/// render ([`RenderStep`]): the world render's keys, sounds, foam and draws, with what reads
/// the frame's drawn set; the plates seated ahead of the UI's batches; the append lane and the
/// glue pane's scene where the batches render; the loading cover and the fade; the instruments
/// last.
pub(crate) fn map_post_sets(app: &mut App) {
    use benilla_world::water_fx;
    app.configure_sets(
        PostUpdate,
        (
            WorldWork::Update.in_set(PostPaint::WorldUpdate),
            // The world render sets its viewport (`0x681f60` at `0x4f905a`), then draws its scene
            // (`0x77eff0` at `0x4f909f`).
            (bevy::camera::CameraUpdateSystems, WorldWork::Scene)
                .chain()
                .in_set(PostPaint::Scene),
            // The scene render (`0x79a870`): the units' pre-animate in the sorted models
            // (`0x71fa90` at `0x73dadc`, from `0x793450` at `0x79ab2f`), the time advance
            // (`0x81c9c0` at `0x79ac08`) that steps the clocks and walks the keys, the units' key
            // handlers inside that walk, then the animate (`0x821a20` at `0x79ac13`) that poses
            // and samples the batch alpha off them and composes it.
            (
                crate::units::creature_anim::UnitPreAnimate
                    .after(benilla_world::schedule::SceneModels)
                    .before(bevy::app::AnimationSystems),
                crate::game_world::go_anim::AnimKeyFire
                    .after(benilla_world::rig_anim::advance_anim_clock),
                crate::units::creature_anim::UnitKeyHandlers
                    .before(benilla_world::rig_anim::step_anim_players),
            )
                .chain()
                .in_set(WorldWork::Scene),
            // A model's completion callback, queued behind its keys (`0x8323dc` after `0x8323bf`)
            // and called inside the advance (`0x832415`), so ahead of the animate. A unit's and a
            // GameObject's are called each at its model's place in the walk, on disjoint models;
            // a unit's combat key lends the whole World, so the GameObject's take theirs after
            // what the units' keys start.
            crate::game_world::go_anim::GoCompletion
                .after(crate::game_world::go_anim::AnimKeyFire)
                .after(crate::units::creature_anim::KeyRounds)
                .before(benilla_world::rig_anim::step_anim_players)
                .in_set(WorldWork::Scene),
            // The world render's readers of the keys, the sounds and shakes the scene's keys play,
            // then its draws (`0x823cb0` at `0x4f911d`).
            (
                WorldStage::Present.before(WorldWork::Render),
                water_fx::WaterFoamSet,
                WorldWork::Render,
                benilla_assets::TexPolicySet,
            )
                .in_set(RenderStep::World),
            // The panels' model frames after the world frame's world text and bubbles (`0x495461`).
            crate::ui_host::portrait::ModelFrames
                .after(crate::ui_host::pass::UiQuadAppend)
                .after(crate::units::chat_bubble::BubbleSet),
            crate::units::vplates::VPlateSet.in_set(RenderStep::UiBatches),
            (
                crate::ui_host::pass::UiQuadAppend,
                crate::units::chat_bubble::BubbleSet,
                crate::ui_host::portrait::GluePreviewFeed,
                crate::ui_host::portrait::GlueUnitsPublish,
            )
                .in_set(RenderStep::UiRender),
            // The layers over the UI's, by z: the loading screen's (9.0), the fading screen's (10.0).
            (
                crate::glue::loading_screen::LoadingCoverLayer,
                crate::game_world::cinematic::FadeLayer,
            )
                .chain()
                .in_set(RenderStep::Layers),
            Probe::Read.in_set(RenderStep::Read),
            // The present: the glyph sheet's cells and its first insert, then the asset flush
            // that hands what the render changed to this frame's draw.
            (crate::ui_host::text::GlyphSheetPublish, PresentFlush)
                .chain()
                .in_set(PostPaint::Present),
        ),
    );
}

/// Every set of `Update` into its slot. A set nested in another takes its parent's slot and is
/// listed with it; `InWorldGated` is a run condition across slots, not a place.
fn map_sets(app: &mut App) {
    use crate::ui_host::script::{UiDrain, UiFeed, UiInput, UiPress};
    use benilla_world::{lighting, liquid, skybox, view, weather};
    app.configure_sets(
        Update,
        (
            // The input pass: the UI's press, inside it each message's UI handlers, the world
            // frame's (its press `0x51fb00`) and its binding (`0x563150`), whose Stop runs the
            // release's action (`0x4f7880` at `0x5fa68d`), and the pointer's owner.
            (
                UiPress,
                crate::host::bindings::BindingSet,
                crate::ui_host::script::PointerArbiter,
                Probe::Act,
            )
                .in_set(GameLoop::Input),
            // The poll: the packet stream, then the session's edges and the handler stand-ins that
            // read what the packets wrote (`UnitFeed` is `UiFeed`'s own sub-phase).
            (
                NetStep::Present,
                NetStep::Runtime,
                NetStep::Packets,
                NetStep::Handlers,
                NetStep::Raise,
                NetStep::Startup,
            )
                .chain()
                .in_set(GameLoop::Net),
            WorldStage::Net.in_set(NetStep::Packets),
            (
                benilla_session::char_select::RealmEntrySet,
                // What follows the stream into entities: a map change announced and its far clip
                // validated (`0x781430`).
                WorldWork::Net,
            )
                .in_set(NetStep::Handlers),
            (crate::windows::action::ActionRanks, UiFeed).in_set(NetStep::Raise),
            // A map change is validated once the stream into entities named the map.
            WorldWork::Net.after(WorldStage::Net),
            // The layer update: the `OnUpdate` tick, the drains of what its calls asked, the target
            // clicks and selection writers. `CvarSync` is no 12340 step: it fires
            // the engine's own writes' callbacks, which 12340 runs inside the set (`0x7668ec`), until
            // each writer fires its own (#1707).
            (
                UiInput,
                UiDrain,
                crate::target::TargetUpdate,
                crate::host::cvars::CvarSync,
            )
                .in_set(PaintStep::LayerUpdate),
            (
                (
                    LayerDrain::Cursor,
                    LayerDrain::Cvars,
                    LayerDrain::Barber,
                    LayerDrain::Present,
                )
                    .chain()
                    .in_set(UiDrain),
                crate::windows::barber::BarberDrain.in_set(LayerDrain::Barber),
            ),
            // The world update, in `0x4fa5f0`'s call order ([`WorldStep`]).
            (
                WorldStep::Passengers,
                WorldStep::Camera,
                WorldStep::Listener,
                WorldStep::Objects,
                WorldStep::Lists,
                WorldStep::Stream,
                WorldStep::DayNight,
                WorldStep::Weather,
                WorldStep::World,
                WorldStep::Tail,
                WorldStep::Facing,
                WorldStep::StateTimers,
            )
                .chain()
                .in_set(PaintStep::WorldUpdate),
            // A minimized window's paint has no world update (`0x4a875f`), so these steps stop with
            // it. The others keep running hidden, where benilla's own work hangs on them: the
            // objects, lists, stream and scene build and stream in what the packets announce, which
            // 12340 does in its handlers and its next update's blocking load; and the passengers,
            // the camera and the weather take messages the handlers wrote, which a stopped step
            // would lose after two frames.
            (
                WorldStep::Listener,
                WorldStep::DayNight,
                WorldStep::Tail,
                WorldStep::Facing,
                WorldStep::StateTimers,
            )
                .distributive_run_if(crate::host::video::window_shown),
            // The camera's update (`0x607b00` at `0x4fa7bc`) seats it, then the world's lens and view
            // are set (`0x5fe880` at `0x4fa812`).
            (crate::player::CameraSeatSet, view::CameraPoseSet)
                .chain()
                .in_set(WorldStep::Camera),
            (
                crate::units::entities::EntityVisualsSet,
                crate::units::entities::DisplayBuildSet,
                crate::units::entities::DisplayEvictSet,
                crate::units::entities::MountReseatSet,
            )
                .in_set(WorldStep::Objects),
            (
                StreamStep::FrameTime,
                StreamStep::Interest,
                StreamStep::Locate,
            )
                .chain()
                .in_set(WorldStep::Stream),
            WorldStage::Stream.in_set(StreamStep::Interest),
            (
                benilla_world::wmo_portal::WmoPvsSet,
                benilla_world::terrain_stream::AreaAuthoritySet,
            )
                .chain()
                .in_set(StreamStep::Locate),
            (
                lighting::LightingResolveSet,
                lighting::LightingConsumeSet,
                skybox::SkyboxResolve,
            )
                .in_set(WorldStep::DayNight),
            weather::WeatherTick.in_set(WorldStep::Weather),
            // The viewer's liquid, decided at the scene render's head (`0x790920` at `0x79a888`), the
            // render scene benilla keeps in this step; the world update's readers take the last one.
            (
                liquid::SubmersionVerdict,
                benilla_world::model_render::ModelVisSet,
                WorldWork::Update,
            )
                .in_set(WorldStep::World),
        ),
    );
}

#[cfg(test)]
pub(crate) mod tests;
