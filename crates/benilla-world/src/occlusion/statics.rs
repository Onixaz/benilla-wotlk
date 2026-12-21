//! The reference's static occlusion geometry, read from the player's own executable at runtime:
//! the 62 occluder volume entries (`0x00af0040`, walked by `0x007cd850`, 0x28 bytes each) and the
//! five world occluder segment lists (`0x00d2dc20`, walked by `0x007cc810`). The segment table is
//! built at startup by the initializer at `0x009cec90`, whose five constructor calls carry each
//! entry's map, depth constant address, vertex array and count as immediates.

use benilla_formats::ExeImage;
use bevy::prelude::Resource;

/// One occluder volume definition from `0x00af0040`: map id, flags (`0x1` disables clipping the
/// volume to the portal view at `0x007cd4e0`; `0x2` marks the flagged-only filter, unused by the
/// scene cull's call) and its polygon's vertices in WoW axes.
#[derive(Clone, Debug)]
pub struct VolumeDef {
    pub map_id: u32,
    pub flags: u32,
    pub verts: Vec<[f32; 3]>,
}

/// One world occluder definition (`0x007cc810`): the map, the depth its bottom extends below its
/// vertices, and its vertex pairs, each pair one occluder segment.
#[derive(Clone, Debug)]
pub struct WorldOccluderDef {
    pub map_id: u32,
    pub depth: f32,
    pub verts: Vec<[f32; 3]>,
}

/// The two static tables, read once when the world starts. `Default` is not yet loaded; the app's
/// startup system fills it from the install.
#[derive(Resource, Clone, Debug, Default)]
pub struct StaticOcclusion {
    loaded: bool,
    volumes: Vec<VolumeDef>,
    world_occluders: Vec<WorldOccluderDef>,
}

const VOLUME_TABLE_VA: u32 = 0x00af_0040;
/// The volume table's entry count (`0x3e` at `0x007cd8a4`) and stride.
const VOLUME_COUNT: usize = 0x3e;
const VOLUME_STRIDE: usize = 0x28;
/// Within one volume entry: map id, flags, vertex pointer and vertex count.
const VOLUME_MAP: usize = 0x00;
const VOLUME_FLAGS: usize = 0x04;
const VOLUME_VERTS: usize = 0x20;
const VOLUME_VERT_COUNT: usize = 0x24;

/// The world occluder table's five-entry initializer (`0x009cec90`): five 32-byte constructor calls.
const WORLD_INIT_VA: u32 = 0x009c_ec90;
const WORLD_COUNT: usize = 5;
const WORLD_RECORD: usize = 0x20;

/// A corrupt vertex count above this is refused rather than allocated.
const MAX_VERTS: u32 = 1 << 16;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes(s.try_into().expect("four bytes")))
}

fn f32_at(b: &[u8], at: usize) -> Option<f32> {
    u32_at(b, at).map(f32::from_bits)
}

fn read_verts(image: &ExeImage, va: u32, count: u32) -> Result<Vec<[f32; 3]>, String> {
    if count > MAX_VERTS {
        return Err(format!("occlusion table vertex count {count} out of range"));
    }
    let len = (count as usize)
        .checked_mul(12)
        .ok_or_else(|| "occlusion table vertex array size overflow".to_string())?;
    let bytes = image
        .read(va, len)
        .ok_or_else(|| format!("occlusion vertex array at {va:#x} ({count} vertices) unmapped"))?;
    Ok(bytes
        .as_chunks::<12>()
        .0
        .iter()
        .map(|v| {
            [
                f32_at(v, 0).unwrap_or(0.0),
                f32_at(v, 4).unwrap_or(0.0),
                f32_at(v, 8).unwrap_or(0.0),
            ]
        })
        .collect())
}

fn read_volumes(image: &ExeImage) -> Result<Vec<VolumeDef>, String> {
    let table = image
        .read(VOLUME_TABLE_VA, VOLUME_COUNT * VOLUME_STRIDE)
        .ok_or_else(|| format!("volume table at {VOLUME_TABLE_VA:#x} unmapped"))?;
    let mut volumes = Vec::with_capacity(VOLUME_COUNT);
    for e in table.as_chunks::<VOLUME_STRIDE>().0 {
        let map_id = u32_at(e, VOLUME_MAP).unwrap_or(0);
        let flags = u32_at(e, VOLUME_FLAGS).unwrap_or(0);
        let va = u32_at(e, VOLUME_VERTS).unwrap_or(0);
        let count = u32_at(e, VOLUME_VERT_COUNT).unwrap_or(0);
        let verts = read_verts(image, va, count)?;
        volumes.push(VolumeDef {
            map_id,
            flags,
            verts,
        });
    }
    Ok(volumes)
}

fn read_world_occluders(image: &ExeImage) -> Result<Vec<WorldOccluderDef>, String> {
    let code = image
        .read(WORLD_INIT_VA, WORLD_COUNT * WORLD_RECORD)
        .ok_or_else(|| format!("world occluder initializer at {WORLD_INIT_VA:#x} unmapped"))?;
    let mut out = Vec::with_capacity(WORLD_COUNT);
    for (i, rec) in code.as_chunks::<WORLD_RECORD>().0.iter().enumerate() {
        // fld dword ptr [abs32]; push imm8; push imm32; push ecx; fstp [esp]; push imm32;
        // mov ecx, imm32; call rel32.
        let shape = rec[0] == 0xd9
            && rec[1] == 0x05
            && rec[6] == 0x6a
            && rec[8] == 0x68
            && rec[13] == 0x51
            && rec[14] == 0xd9
            && rec[15] == 0x1c
            && rec[16] == 0x24
            && rec[17] == 0x68
            && rec[22] == 0xb9
            && rec[27] == 0xe8;
        if !shape {
            return Err(format!("world occluder initializer record {i} unexpected"));
        }
        let depth_va = u32_at(rec, 2).unwrap_or(0);
        let depth = image
            .read(depth_va, 4)
            .and_then(|b| f32_at(&b, 0))
            .ok_or_else(|| format!("world occluder depth at {depth_va:#x} unmapped"))?;
        let count = u32::from(rec[7]);
        let va = u32_at(rec, 9).unwrap_or(0);
        let map_id = u32_at(rec, 18).unwrap_or(0);
        let verts = read_verts(image, va, count)?;
        out.push(WorldOccluderDef {
            map_id,
            depth,
            verts,
        });
    }
    Ok(out)
}

impl StaticOcclusion {
    /// A loaded static table, such as a test's synthetic polygons.
    pub fn new(volumes: Vec<VolumeDef>, world_occluders: Vec<WorldOccluderDef>) -> Self {
        Self {
            loaded: true,
            volumes,
            world_occluders,
        }
    }

    /// Whether the table was filled (from the install or synthetically).
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// The occluder volume entries in table order (`0x00af0040`).
    pub fn volumes(&self) -> &[VolumeDef] {
        &self.volumes
    }

    /// The world occluder segment lists in table order (`0x00d2dc20`).
    pub fn world_occluders(&self) -> &[WorldOccluderDef] {
        &self.world_occluders
    }

    /// Reads both tables from the install's own reference executable, which the drop-in binary
    /// must leave beside it.
    pub fn from_install() -> Result<Self, String> {
        let path = benilla_formats::wow_exe().ok_or_else(|| {
            "no 3.3.5a reference executable in the install root (keep the original 3.3.5a \
             executable beside the drop-in binary): the occlusion tables live in it"
                .to_string()
        })?;
        let image = ExeImage::open(&path).map_err(|e| format!("{}: {e:#}", path.display()))?;
        Self::from_image(&image)
    }

    /// Reads both tables from `image` at their virtual addresses.
    pub fn from_image(image: &ExeImage) -> Result<Self, String> {
        Ok(Self {
            loaded: true,
            volumes: read_volumes(image)?,
            world_occluders: read_world_occluders(image)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install_static() -> Option<StaticOcclusion> {
        let _data = benilla_formats::wow_data_or_skip!(None);
        let _exe = benilla_formats::wow_exe_or_skip!(None);
        Some(StaticOcclusion::from_install().expect("the install's occlusion tables read"))
    }

    /// The two tables read from the player's executable: every volume entry has a polygon and the
    /// five world occluder lists have even vertex counts.
    #[test]
    fn the_install_tables_read_volume_and_world_occluders() {
        let Some(statics) = install_static() else {
            return;
        };
        assert_eq!(statics.volumes().len(), VOLUME_COUNT);
        assert!(statics
            .volumes()
            .iter()
            .all(|v| v.verts.len() >= 3 && v.verts.iter().flatten().all(|c| c.is_finite())));
        assert_eq!(statics.world_occluders().len(), WORLD_COUNT);
        assert!(statics.world_occluders().iter().all(|w| {
            w.verts.len() >= 2
                && w.verts.len() % 2 == 0
                && w.verts.iter().flatten().all(|c| c.is_finite())
                && w.depth.is_finite()
        }));
    }
}
