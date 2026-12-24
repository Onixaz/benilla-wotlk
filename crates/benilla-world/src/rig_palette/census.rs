//! `WOW_RIG_CENSUS=<secs>` (unparseable: 5): a periodic line of who holds the palette's slots, by
//! lane, with a bones-per-slot histogram, denials, and the prop-probe table's occupancy: probes and
//! rigs split the same 30 `MeshTag` payload bits, so a re-split must read both.

use super::*;

/// The census interval, in seconds.
#[derive(Resource)]
struct RigCensusEvery(f32);

/// Registers the printer when its switch is set, or for a census of `every` instrument.
pub(crate) fn plugin(app: &mut App, every: bool) {
    let Some(secs) = crate::instruments::secs("WOW_RIG_CENSUS", 5.0, every) else {
        return;
    };
    app.insert_resource(RigCensusEvery(secs)).add_systems(
        PostUpdate,
        // It reads the frame's palettes and the probe table published for them.
        census_rig_palettes
            .in_set(crate::schedule::WorldWork::Render)
            .after(publish_rig_palettes)
            .after(crate::lighting::publish_prop_probes),
    );
}

/// The `[rig-census]` printer.
#[allow(clippy::type_complexity)] // one census's full lane classification
fn census_rig_palettes(
    time: Res<Time<bevy::time::Real>>,
    rigs: Query<(
        &RigSkin,
        Option<&crate::doodad_anim::DoodadAnimHost>,
        Has<crate::world_unit::WorldUnit>,
        Has<crate::rig_rider::RigRider>,
    )>,
    // Rigid riders, which hold a row of their wearer's slot and no slot of their own.
    riders: Query<&crate::rig_rider::RigRider>,
    probes: Res<crate::lighting::PropProbes>,
    mut palettes: ResMut<RigPalettes>,
    every: Res<RigCensusEvery>,
    mut next: Local<f32>,
) {
    let now = time.elapsed_secs();
    if now < *next {
        return;
    }
    *next = now + every.0;
    // Lanes, `(slots, bones)` each: doodad hosts split by their draw gate, units, attached models
    // on a slot of their own, everything else.
    let (mut doodad, mut doodad_parked, mut unit, mut rider, mut other) = (
        (0u32, 0u32),
        (0u32, 0u32),
        (0u32, 0u32),
        (0u32, 0u32),
        (0u32, 0u32),
    );
    let mut hist = [0u32; 6]; // bones/slot: ≤2, 3–4, 5–8, 9–16, 17–32, 33+
    for (rig, host, is_unit, is_rider) in &rigs {
        let b = rig.bones();
        let lane = match (host, is_unit, is_rider) {
            (Some(h), ..) if h.drawn => &mut doodad,
            (Some(_), ..) => &mut doodad_parked,
            (None, true, _) => &mut unit,
            (None, false, true) => &mut rider,
            (None, false, false) => &mut other,
        };
        lane.0 += 1;
        lane.1 += b;
        hist[match b {
            0..=2 => 0,
            3..=4 => 1,
            5..=8 => 2,
            9..=16 => 3,
            17..=32 => 4,
            _ => 5,
        }] += 1;
    }
    let rigid = riders.iter().filter(|r| r.row.is_some()).count();
    let denied = std::mem::take(&mut palettes.denied);
    let (s, b, ps, pb) = palettes.occupancy();
    let (p_live, p_peak) = probes.occupancy();
    eprintln!(
        "[rig-census] slots={s}/{} bones={b}/{MAX_PALETTE_BONES} peak={ps}/{pb} | \
         doodad={}({}) parked={}({}) unit={}({}) rider={}({}) rigid={rigid} other={}({}) | \
         bones/slot ≤2:{} 3-4:{} 5-8:{} 9-16:{} 17-32:{} 33+:{} | \
         denied +{denied} | probes {p_live}/{p_peak} of {}",
        MAX_RIG_SLOTS - 1,
        doodad.0,
        doodad.1,
        doodad_parked.0,
        doodad_parked.1,
        unit.0,
        unit.1,
        rider.0,
        rider.1,
        other.0,
        other.1,
        hist[0],
        hist[1],
        hist[2],
        hist[3],
        hist[4],
        hist[5],
        crate::lighting::MAX_PROP_PROBES,
    );
}
