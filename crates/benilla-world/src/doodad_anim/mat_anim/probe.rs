//! `WOW_MATANIM_PROBE=<secs>`: once, `secs` after boot, log one line per [`AnimMatPart`] with what
//! decides whether it moves on screen: registered or not, its loop's four quarter-phase samples,
//! its live table row, and its draw verdict. It samples the loop itself, so it works in a
//! deterministic capture. A trailing `(unmarked)` block lists the registry entries no marked part
//! accounts for: the spell-effect lane, and any leak.

use super::*;

/// When the probe fires, in seconds after boot.
#[derive(Resource)]
struct ProbeAt(f32);

/// Registers the probe when its switch is set, or for a census of `every` instrument.
pub(crate) fn plugin(app: &mut App, every: bool) {
    let Some(at) = crate::instruments::secs("WOW_MATANIM_PROBE", 20.0, every) else {
        return;
    };
    app.insert_resource(ProbeAt(at)).add_systems(
        PostUpdate,
        // After the tick, so the `row` column is this frame's write.
        matanim_probe
            .after(tick_anim_materials)
            .in_set(crate::schedule::WorldWork::Render),
    );
}

impl UvAnimEntry {
    /// The loop this entry samples now, resolved as [`Self::delta`] does.
    fn resolved(&self, playing: Option<(usize, f32)>) -> Option<&benilla_formats::UvAnim> {
        match &self.anim {
            UvLoop::Shared(a) => a.as_deref(),
            UvLoop::PerSeq { seqs, .. } => seqs.seq(playing.map(|(seq, _)| seq)),
            UvLoop::Instance { seqs, single, .. } => seqs
                .as_ref()
                .and_then(|s| s.seq(playing.map(|(seq, _)| seq)))
                .or(single.as_deref()),
        }
    }

    /// A phase sweep's `now`: the effect lane counts from attach, the others on the scene clock.
    fn phase_now(&self, t: f32) -> f32 {
        match &self.anim {
            UvLoop::Instance { attached_at, .. } => attached_at + t,
            UvLoop::Shared(_) | UvLoop::PerSeq { .. } => t,
        }
    }
}

/// The probe's one report.
fn matanim_probe(
    time: Res<Time>,
    uv_reg: Res<UvAnimMaterials>,
    tint_reg: Res<TintAnimMaterials>,
    table: Res<crate::mat_anim_table::MatAnimTable>,
    materials: Res<Assets<benilla_assets::materials::WowModelMaterial>>,
    twins: Res<crate::model_render::FarSideTwins>,
    hosts: SeqHosts,
    parts: Query<ProbeReadout, With<AnimMatPart>>,
    at: Res<ProbeAt>,
    mut fired: Local<bool>,
) {
    // Not while the world is empty: a capture holds the clock at 0 while the scene builds.
    if *fired
        || time.elapsed_secs() < at.0
        || (parts.iter().next().is_none() && uv_reg.0.is_empty() && tint_reg.0.is_empty())
    {
        return;
    }
    *fired = true;
    let now = time.elapsed_secs();
    let gseq_now = f64::from(now);
    let mut rows: Vec<String> = Vec::new();
    let uv_row = |e: &UvAnimEntry| {
        let playing = host_seq(&hosts, e.host(), now);
        // A per-placement entry has a loop per slot, so it prints its play head, not a period.
        let (lane, period) = match &e.anim {
            UvLoop::Shared(a) => {
                // `None`: a rotate- or scale-only transform, whose translation row stays at zero.
                let p = a.as_ref().map_or(0.0, |a| a.period);
                (format!("shared period {p:.3}s"), p)
            }
            UvLoop::PerSeq { .. } => (format!("per-seq playing {playing:?}"), 0.0),
            // The effect lane has a resolved loop, so it sweeps its own clip from attach.
            UvLoop::Instance { attached_at, .. } => (
                format!(
                    "per-instance age {:.3}s playing {playing:?}",
                    now - attached_at
                ),
                e.resolved(playing).map_or(0.0, |l| l.period),
            ),
        };
        // Four quarter-phase samples of the loop. The phase moves the clock the entry reads:
        // `now` on the shared lane, the play head on a hosted one, which ignores `now`.
        let phases: Vec<String> = (0u8..4)
            .map(|i| {
                let t = period * f32::from(i) / 4.0;
                let head = playing.map(|(seq, _)| (seq, t));
                let d = e.delta(e.phase_now(t), f64::from(t), head);
                format!("({:+.4},{:+.4})", d[0], d[1])
            })
            .collect();
        let live = e.delta(now, gseq_now, playing);
        let affine = e.affine(now, gseq_now, playing).map_or(String::new(), |(slot, want)| {
            let row = table.row(slot);
            format!(
                " · affine slot {slot} row ({:+.4},{:+.4},{:+.4},{:+.4}) live ({:+.4},{:+.4},{:+.4},{:+.4})",
                row[0], row[1], row[2], row[3], want[0], want[1], want[2], want[3],
            )
        });
        format!(
            "uv slot {} seed ({:+.4},{:+.4}) row ({:+.4},{:+.4}) live ({:+.4},{:+.4}){affine} {lane} loop {}",
            e.slot,
            e.seed[0],
            e.seed[1],
            table.row(e.slot)[0],
            table.row(e.slot)[1],
            live[0],
            live[1],
            phases.join(" "),
        )
    };
    let mut visited: std::collections::HashSet<
        AssetId<benilla_assets::materials::WowModelMaterial>,
    > = std::collections::HashSet::new();
    for (mat, vis, vv, obj) in &parts {
        // A far part carries its twin's id; the registry is keyed by the near one.
        let far = twins.near_of(mat.id());
        let id = far.unwrap_or(mat.id());
        let label = obj.map_or_else(|| "-".to_string(), |o| format!("{}#{}", o.label, o.id));
        // Through the parked half, or an undrawn material's slots read zero; `parked` says which.
        let parked = !materials.contains(id);
        let slots =
            crate::model_render::lazy::with_material(&materials, id, |m| m.extension.anim_slots)
                .unwrap_or_default();
        visited.insert(id);
        let uv = uv_reg.0.get(&id).map(&uv_row);
        let tint = tint_reg.0.get(&id).map(|e| {
            format!(
                "tint slot {} row ({:+.4},{:+.4},{:+.4})",
                e.slot,
                table.row(e.slot)[0],
                table.row(e.slot)[1],
                table.row(e.slot)[2],
            )
        });
        let channels = match (uv, tint) {
            (None, None) => "UNREGISTERED".to_string(),
            (a, b) => [a, b].into_iter().flatten().collect::<Vec<_>>().join(" · "),
        };
        rows.push(format!(
            "matanim  {label}  mat {id}{}{}  anim_slots ({}, {}, {})  vis {vis:?} drawn {}  {channels}",
            if far.is_some() { " FAR" } else { "" },
            if parked { " PARKED" } else { "" },
            slots.x as u32,
            slots.y as u32,
            slots.z as u32,
            u8::from(vv.is_some_and(|v| v.get())),
        ));
    }
    // Entries no marked part accounts for: the effect lane, which carries no marker, and any leak.
    for (id, e) in &uv_reg.0 {
        if visited.contains(id) {
            continue;
        }
        rows.push(format!("matanim  (unmarked)  mat {id}  {}", uv_row(e)));
    }
    rows.sort();
    bevy::log::info!(
        "matanim probe at {now:.2}s — {} animated part(s), {} uv / {} tint registry entries",
        rows.len(),
        uv_reg.0.len(),
        tint_reg.0.len(),
    );
    for r in rows {
        bevy::log::info!("{r}");
    }
}

/// One animated part as [`matanim_probe`] reads it: its material, both halves of its draw
/// verdict, and the placement that names it.
type ProbeReadout = (
    &'static MeshMaterial3d<benilla_assets::materials::WowModelMaterial>,
    &'static Visibility,
    Option<&'static bevy::camera::visibility::ViewVisibility>,
    Option<&'static crate::interact::WorldObject>,
);
