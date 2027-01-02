//! The sound engine on no device, played and pumped as the game does, for the tests of what plays.

use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;

use benilla_assets::WorldAssets;
use benilla_formats::{Chain, SoundAdvancedCatalog, SoundAdvancedRow, SoundKit, SoundKitCatalog};

use benilla_protocol::{EntityKind, SessionEvent};
use benilla_world::model_fade::DespawnFade;

use benilla_session::net::{Guid, GuidIndex, NetEntity, ObjectStore};

use super::kit::{play_kit_ext, pump_channels, KitRef, PlayExtras, SoundCategory, SoundKits};
use super::mixer::Mixer;
use super::{AudioListener, SoundConfig, SoundOutput};

/// A kit of one file heard within `cutoff`.
pub(super) fn kit(id: u32, cutoff: f32) -> SoundKit {
    SoundKit {
        id,
        sound_type: 1,
        name: format!("Kit{id}"),
        files: vec![(format!("{id}.wav"), 1)],
        volume: 1.0,
        flags: 0,
        min_distance: 1000.0,
        distance_cutoff: cutoff,
        eax_def: 0,
        advanced_id: 0,
    }
}

pub(super) struct Rig {
    pub(super) world: World,
}

impl Rig {
    pub(super) fn new() -> Self {
        Self::with([], [])
    }

    /// The rig over `kits` and `rows`, each file one second of silence.
    pub(super) fn with(
        kits: impl IntoIterator<Item = SoundKit>,
        rows: impl IntoIterator<Item = SoundAdvancedRow>,
    ) -> Self {
        Self::over(
            SoundKitCatalog::from_rows(kits),
            SoundAdvancedCatalog::from_rows(rows),
        )
    }

    pub(super) fn over(kits: SoundKitCatalog, rows: SoundAdvancedCatalog) -> Self {
        Self::in_world(World::new(), kits, rows)
    }

    /// The rig in a client's world, whose handlers take packets.
    pub(super) fn in_client(
        kits: impl IntoIterator<Item = SoundKit>,
        rows: impl IntoIterator<Item = SoundAdvancedRow>,
    ) -> Self {
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let mut world = std::mem::take(app.world_mut());
        world.insert_resource(SoundConfig::default());
        Self::in_world(
            world,
            SoundKitCatalog::from_rows(kits),
            SoundAdvancedCatalog::from_rows(rows),
        )
    }

    fn in_world(mut world: World, kits: SoundKitCatalog, rows: SoundAdvancedCatalog) -> Self {
        super::rig_over(&mut world, Chain::empty_for_tests(), kits, rows);
        world.resource_mut::<SoundKits>().fill_cache(1.0);
        world.init_resource::<Time<Real>>();
        world.non_send_resource_mut::<SoundOutput>().mixer = Some(Mixer::without_device());
        Self { world }
    }

    pub(super) fn out(&mut self) -> &mut SoundOutput {
        self.world
            .non_send_resource_mut::<SoundOutput>()
            .into_inner()
    }

    pub(super) fn listen_at(&mut self, pos: Vec3) {
        self.world.resource_mut::<AudioListener>().pos = pos;
    }

    /// Play `kit` as its caller does; whether it took.
    pub(super) fn play(&mut self, kit: u32, pos: Option<Vec3>, extras: PlayExtras) -> bool {
        self.world
            .run_system_once(
                move |mut kits: ResMut<SoundKits>,
                      assets: Res<WorldAssets>,
                      mut out: NonSendMut<SoundOutput>,
                      config: Res<SoundConfig>,
                      listener: Res<AudioListener>| {
                    play_kit_ext(
                        &mut kits,
                        &assets,
                        &mut out,
                        &config,
                        listener.pos,
                        KitRef::Id(kit),
                        pos,
                        SoundCategory::Sfx,
                        extras,
                    )
                    .expect("the kit plays")
                },
            )
            .expect("the play")
    }

    /// One frame of the pump, `secs` long, and the device's work for it.
    pub(super) fn frame(&mut self, secs: f32) {
        self.world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_secs_f32(secs));
        self.world.run_system_once(pump_channels).expect("the pump");
        let mixer = self.out().mixer.as_mut();
        mixer.expect("the mixer").render(secs);
    }

    /// An object of `kind`, listed under `guid` as a create leaves it.
    pub(super) fn object(&mut self, guid: u64, kind: EntityKind, display: Option<u32>) -> Entity {
        let health = (benilla_protocol::field::FIELD_UNIT_HEALTH, 100);
        let net = NetEntity {
            kind,
            display_id: display,
            scale: 1.0,
        };
        let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[health]));
        let object = (Guid(guid), net, store, Transform::default());
        let entity = self.world.spawn(object).id();
        let mut index = self.world.resource_mut::<GuidIndex>();
        index.0.insert(guid, entity);
        entity
    }

    /// Take the packet that ends `entity`'s object, whose model then fades on it.
    pub(super) fn end_object(&mut self, entity: Entity, packet: SessionEvent) {
        crate::net::handlers::dispatch(&mut self.world, vec![packet]);
        let fading = self.world.get::<DespawnFade>(entity);
        assert!(fading.is_some(), "its model fades");
        assert!(self.world.get::<NetEntity>(entity).is_some());
    }

    /// `n` frames of `secs`.
    pub(super) fn frames(&mut self, n: usize, secs: f32) {
        for _ in 0..n {
            self.frame(secs);
        }
    }
}
