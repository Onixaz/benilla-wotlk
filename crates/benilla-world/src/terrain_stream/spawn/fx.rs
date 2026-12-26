//! A placed model's point lights, particle emitters and ribbon trails, baked at its placement.

use benilla_assets::coords::wow_to_bevy;
use benilla_assets::{ModelEmitter, ModelLight};
use bevy::prelude::*;

use crate::lighting::WorldPointLight;
use crate::particles;

/// Unit intensity in the `PointLight` convention, which the packer's `/(4π)` undoes to exactly
/// `diffuse_color × diffuse_intensity`; `wow_model.wgsl` applies the falloff `1/(0.7d + 0.03d²)`.
const POINT_LIGHT_INTENSITY: f32 = 4.0 * std::f32::consts::PI;
/// The radius (yd) around its chunk's centre in which clutter takes a lamp, not a cutoff (a GL light
/// has none; att(48 yd) ≈ 0.01). A model goes by 12340's cells instead (`lamp_in_cells`) and terrain
/// by its own reach, both in the shaders.
const POINT_LIGHT_RANGE: f32 = 48.0;

/// The [`WorldPointLight`] for an authored M2 light, `color` its linear RGB. As in the reference it
/// lights terrain, M2s and WMO walls, diffuse only: a model takes its four nearest, a terrain chunk
/// its three.
pub fn point_light(color: [f32; 3], intensity_scale: f32) -> WorldPointLight {
    WorldPointLight {
        color,
        intensity: POINT_LIGHT_INTENSITY * intensity_scale.max(0.0),
        range: POINT_LIGHT_RANGE,
    }
}

fn spawn_point_light(
    commands: &mut Commands,
    world: Vec3,
    color: [f32; 3],
    intensity_scale: f32,
    out: &mut Vec<Entity>,
) {
    let e = commands.spawn((
        point_light(color, intensity_scale),
        Transform::from_translation(world),
    ));
    out.push(e.id());
}

/// Spawns a light for each M2 point light (`type == 1`) that some sequence shows, at its rest
/// position, since a placed prop never animates its light bone; `owner` is the placement's
/// [`emitter_fade`], which admits the light to the scene while the model is drawn
/// ([`crate::lighting::LightOwner`]). An animated light samples slot 0 on its spawn clock, where
/// 12340 reads the light bone's armed variation (`0x82b0a6`): the placement's lights outlive its
/// anim host, which sleeps with the entity phase.
pub(super) fn spawn_lights_for(
    commands: &mut Commands,
    lights: &[ModelLight],
    transform: Transform,
    owner: &particles::EmitterFade,
    root: Option<Entity>,
    out: &mut Vec<Entity>,
) {
    for (index, light) in lights.iter().enumerate() {
        if !light.spawns() {
            continue; // directional lights feed the ambient; a light no sequence shows is dark
        }
        let l = &light.def;
        let world = transform.transform_point(wow_to_bevy(l.position));
        spawn_point_light(commands, world, l.diffuse_color, l.diffuse_intensity, out);
        let Some(&e) = out.last() else {
            continue;
        };
        commands.entity(e).insert((
            crate::lighting::LightOwner::placed(owner.clone(), root),
            crate::lighting::ModelLightIndex(index as u16),
        ));
        if let Some(anim) = &light.anim {
            commands
                .entity(e)
                .insert(crate::doodad_anim::LightAnimClock::new(anim.clone(), None));
        }
    }
}

/// A placed model's one draw-set gate, shared by its mesh, emitters, ribbons, lights and anim host.
/// `fade` is `(radius, size, model-space centre)`; `None` or empty `groups` means no room gate.
pub fn emitter_fade(
    transform: Transform,
    fade: (f32, f32, Vec3),
    instance: Option<Entity>,
    groups: Option<&std::sync::Arc<[u16]>>,
) -> particles::EmitterFade {
    let room = instance.zip(groups.filter(|g| !g.is_empty()));
    particles::EmitterFade {
        instance,
        room: room.map(|(instance, groups)| crate::wmo_portal::WmoGroupVis {
            instance,
            groups: groups.clone(),
        }),
        size: fade.1,
        ..particles::EmitterFade::sphere(fade.0, transform.transform_point(fade.2))
    }
}

/// Spawns a model's emitters into `out`. With an anim `host` each rides its bone's anchor, which
/// holds a bone that never animates at its rest pivot, so riding is exact for every emitter.
pub(super) fn spawn_emitters_for(
    commands: &mut Commands,
    emitters: &[ModelEmitter],
    transform: Transform,
    sort_group: u64,
    host: Option<&super::assemble::PlacementHost>,
    fade: &particles::EmitterFade,
    out: &mut Vec<Entity>,
) {
    let arm = host.and_then(|h| h.arm);
    for em in emitters {
        let owner = host
            .and_then(|h| h.anchor(em.def.bone))
            .map(|a| (a, em.bone_pivot));
        if let Some(e) = particles::spawn_emitter(
            commands,
            em,
            transform,
            particles::EmitterFrames {
                owner,
                anchor: None, // anchor at the placement: an animated bone never drags the cloud
                // An animated doodad's rig goes only when its placement unloads, the model's end,
                // so the pool is freed rather than left draining at the old spot.
                on_owner_loss: particles::OwnerLoss::Free,
                sort_group: Some(sort_group),
                // The placement's anim or cull root: the scene animate list decides its tick.
                link_root: host.map(|h| h.root),
                ..default()
            },
            // A placed doodad re-rolls its variation every play window, so its emitters read the
            // slot and clip time off the host's live player, as the reference's animate kernel does
            // for every model.
            match arm {
                Some(root) => particles::EmitClock::Host(root),
                None => particles::EmitClock::Pinned,
            },
        ) {
            commands.entity(e).insert(fade.clone());
            out.push(e);
        }
    }
}

/// Spawns a model's ribbon trails, each riding its host bone's anchor or, on a static placement,
/// `fallback_owner`; a trail despawns with its owner, so none joins a despawn list.
pub(super) fn spawn_ribbons_for(
    commands: &mut Commands,
    ribbons: &[benilla_assets::ModelRibbon],
    transform: Transform,
    sort_group: u64,
    host: Option<&super::assemble::PlacementHost>,
    fallback_owner: Option<Entity>,
    fade: &particles::EmitterFade,
) {
    let arm = host.and_then(|h| h.arm);
    for rb in ribbons {
        let (owner, use_pivot) = match host.and_then(|h| h.anchor(rb.def.bone)) {
            Some(a) => (a, true),
            None => match fallback_owner {
                Some(e) => (e, false),
                None => continue, // nothing to ride (an entity-less placement)
            },
        };
        // The `+0xc0` enable gate reads the live sequence, as the emitters do; an unanimated
        // placement has no clock and rests in `Stand`.
        let trail = crate::ribbons::spawn_ribbon_linked(
            commands,
            rb,
            owner,
            use_pivot,
            transform.scale.max_element(),
            arm.map_or(
                crate::ribbons::RibbonSeq::Fixed(0),
                crate::ribbons::RibbonSeq::Host,
            ),
            // A placed model's alpha is its distance fade alone, inserted below as on its emitters.
            None,
            true,
            host.map(|h| h.root),
            Some((
                sort_group,
                crate::model_render::SortOrigin::Fixed(transform.translation),
            )),
        );
        if let Some(e) = trail {
            commands.entity(e).insert(fade.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// A placed model's trails carry its fade, as its emitters do.
    #[test]
    fn a_placed_models_trail_carries_its_fade() {
        let mut world = World::new();
        let owner = world.spawn_empty().id();
        let ribbon = benilla_assets::ModelRibbon {
            def: crate::testing::plain_ribbon_def(),
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
        };
        let center = Vec3::new(1.0, 2.0, 3.0);
        world
            .run_system_once(move |mut commands: Commands| {
                spawn_ribbons_for(
                    &mut commands,
                    std::slice::from_ref(&ribbon),
                    Transform::IDENTITY,
                    1,
                    None,
                    Some(owner),
                    &particles::EmitterFade::sphere(1.0, center),
                );
            })
            .unwrap();
        let mut trails =
            world.query_filtered::<&particles::EmitterFade, With<crate::ribbons::RibbonTrail>>();
        assert_eq!(trails.single(&world).unwrap().center, center);
    }
}
