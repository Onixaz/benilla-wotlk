//! The retained pass's shared texture-array pool. A texture keeps one (class, layer) slot, deduped
//! across cells and regions, and its layer copy is encoded once. A full class opens a sibling
//! rather than growing, so no bind group goes stale. A layer no cached region uses is handed to
//! the next texture of its (size, format, mips), as 12340 hands a released surface to the next
//! texture of its size (`0x4b70a0` keeps it, `0x4b6760` reuses it). The pool resets with the map.

use bevy::asset::AssetId;
use bevy::image::Image;
use bevy::platform::collections::HashMap;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};

/// Pooled textures of one (size, format, mips) key in one fixed-capacity `texture_2d_array`.
struct GxPoolClass {
    size: Extent3d,
    format: TextureFormat,
    mips: u32,
    array: Texture,
    view: TextureView,
    capacity: u32,
    /// Layers assigned so far (≤ capacity).
    members: u32,
    /// Queued (source, layer) copies, encoded once by [`GxTexturePool::drain_pending`].
    pending: Vec<(Texture, u32)>,
    /// Per layer, how many cached regions' items use it.
    refs: Vec<u32>,
    /// Per layer, the texture it holds (`None` for the white layer).
    owner: Vec<Option<AssetId<Image>>>,
    /// Layers whose count fell to zero, most recent last; an entry is stale once its count rose
    /// again. A free layer keeps its texture (a revisit reuses it) until a new one needs the room.
    free: Vec<u32>,
    /// Per layer, whether it sits on `free`, so a layer is listed once.
    in_free: Vec<bool>,
}

impl GxPoolClass {
    /// Append a fresh layer (the caller checked `members < capacity`).
    fn push_layer(&mut self, refs: u32) -> u32 {
        let layer = self.members;
        self.members += 1;
        self.refs.push(refs);
        self.owner.push(None);
        self.in_free.push(false);
        layer
    }
}

/// A key's first capacity; each sibling opens at four times the largest, up to the layer limit
/// and [`POOL_CAP_BYTES`].
const POOL_BASE_CAPACITY: u32 = 8;

/// The most one sibling array may take, in bytes. A key's siblings grow 8, 32, 128, 512, 2048
/// layers and the pool lives until the map changes, so uncapped, one new sibling of 1024x1024 art
/// would take gigabytes at once, mostly unused.
const POOL_CAP_BYTES: u64 = 256 * 1024 * 1024;

/// One layer's bytes: BC at block rate else 4 B/texel, ×4/3 with mips.
fn layer_bytes(key: (Extent3d, TextureFormat, u32)) -> u64 {
    let texels = u64::from(key.0.width) * u64::from(key.0.height);
    let base = match key.1 {
        TextureFormat::Bc1RgbaUnorm | TextureFormat::Bc1RgbaUnormSrgb => texels / 2,
        TextureFormat::Bc2RgbaUnorm
        | TextureFormat::Bc2RgbaUnormSrgb
        | TextureFormat::Bc3RgbaUnorm
        | TextureFormat::Bc3RgbaUnormSrgb => texels,
        _ => texels * 4,
    };
    (if key.2 > 1 { base * 4 / 3 } else { base }).max(1)
}

/// The render-world pool: a texture id keeps its (class, layer) while a cached region holds it,
/// and after, until a new texture needs the layer or the map clears.
#[derive(bevy::prelude::Resource, Default)]
pub(super) struct GxTexturePool {
    classes: Vec<GxPoolClass>,
    assigned: HashMap<AssetId<Image>, (u16, u16)>,
}

impl GxTexturePool {
    /// The pool slot for `id`, assigning one (and queueing its layer copy) on first sight. Each
    /// call holds the slot once; the caller gives it back with [`Self::release`].
    pub(super) fn assign(
        &mut self,
        id: AssetId<Image>,
        texture: &Texture,
        render_device: &RenderDevice,
    ) -> (u16, u16) {
        if let Some(&slot) = self.assigned.get(&id) {
            let class = &mut self.classes[usize::from(slot.0)];
            class.refs[usize::from(slot.1)] += 1;
            return slot;
        }
        let sz = texture.size();
        let size = Extent3d {
            width: sz.width,
            height: sz.height,
            depth_or_array_layers: 1,
        };
        let key = (size, texture.format(), texture.mip_level_count());
        // Spare room in an open array first, then a layer no cached region uses any more
        // (evicting its old texture), and only then a new sibling: a texture the asset cache
        // dropped comes back under a new id, so a layer never given back is a layer lost until
        // the map changes.
        let spare = self
            .classes
            .iter()
            .any(|c| (c.size, c.format, c.mips) == key && c.members < c.capacity);
        let reused = if spare { None } else { self.pop_free(key) };
        let (ci, layer) = match reused {
            Some(slot) => slot,
            None => {
                let ci = self.class_with_room(key, render_device);
                (ci, self.classes[ci].push_layer(0))
            }
        };
        let class = &mut self.classes[ci];
        let li = layer as usize;
        if let Some(old) = class.owner[li].replace(id) {
            self.assigned.remove(&old);
        }
        class.refs[li] += 1;
        class.pending.push((texture.clone(), layer));
        let slot = (
            u16::try_from(ci).expect("gx pool under u16 classes"),
            u16::try_from(layer).expect("layer under u16 (device limit is 2048)"),
        );
        self.assigned.insert(id, slot);
        slot
    }

    /// Give back one hold on `slot` taken by [`Self::assign`]; at zero the layer becomes reusable.
    pub(super) fn release(&mut self, slot: (u16, u16)) {
        let Some(class) = self.classes.get_mut(usize::from(slot.0)) else {
            return;
        };
        let li = usize::from(slot.1);
        let Some(refs) = class.refs.get_mut(li) else {
            return;
        };
        *refs = refs.saturating_sub(1);
        if *refs == 0 && !class.in_free[li] {
            class.in_free[li] = true;
            class.free.push(u32::from(slot.1));
        }
    }

    /// A free layer of `key` (count still zero), taken off its class's free list.
    fn pop_free(&mut self, key: (Extent3d, TextureFormat, u32)) -> Option<(usize, u32)> {
        for (ci, c) in self.classes.iter_mut().enumerate() {
            if (c.size, c.format, c.mips) != key {
                continue;
            }
            while let Some(layer) = c.free.pop() {
                let li = layer as usize;
                c.in_free[li] = false;
                if c.refs[li] == 0 {
                    return Some((ci, layer));
                }
            }
        }
        None
    }

    /// Layers in use and layers free (count zero), across all classes, for `WOW_GX_PERF`.
    pub(super) fn layer_census(&self) -> (u64, u64) {
        let mut used = 0;
        let mut free = 0;
        for c in &self.classes {
            for &r in &c.refs {
                if r == 0 {
                    free += 1;
                } else {
                    used += 1;
                }
            }
        }
        (used, free)
    }

    /// The 1×1 white class untextured items bind: never sampled, but the bind group needs a view.
    pub(super) fn white(
        &mut self,
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
    ) -> u16 {
        let key = (
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureFormat::Rgba8UnormSrgb,
            1,
        );
        if let Some(ci) = self
            .classes
            .iter()
            .position(|c| (c.size, c.format, c.mips) == key)
        {
            return u16::try_from(ci).unwrap();
        }
        let ci = self.class_with_room(key, render_device);
        let class = &mut self.classes[ci];
        // layer 0: white, written directly (no GpuImage source); held for good, never reused.
        class.push_layer(1);
        render_queue.write_texture(
            class.array.as_image_copy(),
            &[255, 255, 255, 255],
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            key.0,
        );
        u16::try_from(ci).unwrap()
    }

    /// The array view a bind group binds for `class`.
    pub(super) fn view(&self, class: u16) -> &TextureView {
        &self.classes[usize::from(class)].view
    }

    pub(super) fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// A key's class with a free layer, opening a new sibling when every one is full.
    fn class_with_room(
        &mut self,
        key: (Extent3d, TextureFormat, u32),
        render_device: &RenderDevice,
    ) -> usize {
        let max_layers = render_device.limits().max_texture_array_layers;
        if let Some(ci) = self
            .classes
            .iter()
            .position(|c| (c.size, c.format, c.mips) == key && c.members < c.capacity)
        {
            return ci;
        }
        let capacity = self
            .classes
            .iter()
            .filter(|c| (c.size, c.format, c.mips) == key)
            .map(|c| c.capacity)
            .max()
            .map_or(POOL_BASE_CAPACITY, |c| c.saturating_mul(4))
            .min(max_layers);
        // No sibling larger than the byte cap (always at least one layer).
        let per_layer = layer_bytes(key);
        let fits = u32::try_from((POOL_CAP_BYTES / per_layer).max(1)).unwrap_or(u32::MAX);
        let capacity = capacity.min(fits).max(1);
        // `GX_VRAM`: the array at capacity.
        if super::gx_perf_enabled() {
            let bytes = per_layer * u64::from(capacity);
            super::GX_VRAM.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        }
        let array = render_device.create_texture(&TextureDescriptor {
            label: Some("static_gx_pool_array"),
            size: Extent3d {
                width: key.0.width,
                height: key.0.height,
                depth_or_array_layers: capacity,
            },
            mip_level_count: key.2,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: key.1,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = array.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        self.classes.push(GxPoolClass {
            size: key.0,
            format: key.1,
            mips: key.2,
            array,
            view,
            capacity,
            members: 0,
            pending: Vec::new(),
            refs: Vec::new(),
            owner: Vec::new(),
            free: Vec::new(),
            in_free: Vec::new(),
        });
        self.classes.len() - 1
    }

    /// Encode and submit every queued layer copy, emptying the queue; submissions are ordered, so
    /// the copies land before the frame's render-graph submit.
    pub(super) fn drain_pending(
        &mut self,
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
    ) {
        if self.classes.iter().all(|c| c.pending.is_empty()) {
            return;
        }
        let mut encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("static_gx_pool_copies"),
        });
        for class in &mut self.classes {
            for (src, layer) in class.pending.drain(..) {
                let (block_w, block_h) = class.format.block_dimensions();
                for mip in 0..class.mips.min(src.mip_level_count()) {
                    let mut dst = class.array.as_image_copy();
                    dst.mip_level = mip;
                    dst.origin.z = layer;
                    let mut s = src.as_image_copy();
                    s.mip_level = mip;
                    encoder.copy_texture_to_texture(
                        s,
                        dst,
                        // Rounded up to whole blocks: wgpu-core's `validate_texture_copy_range`
                        // rejects a partial block even for a whole mip, and a BLP chain ends at
                        // 2x2, under one BC block. Uncompressed blocks are 1x1.
                        Extent3d {
                            width: (class.size.width >> mip).max(1).div_ceil(block_w) * block_w,
                            height: (class.size.height >> mip).max(1).div_ceil(block_h) * block_h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        }
        render_queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> RenderDevice {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        RenderDevice::from(device)
    }

    fn texture(device: &RenderDevice, side: u32) -> Texture {
        device.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    }

    fn id(n: u128) -> AssetId<Image> {
        AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(n),
        }
    }

    #[test]
    fn a_reloaded_texture_takes_a_released_layer_not_a_new_sibling() {
        let device = device();
        let tex = texture(&device, 64);
        let mut pool = GxTexturePool::default();
        // Fill the first class, then let one region go.
        let slots: Vec<_> = (0..POOL_BASE_CAPACITY)
            .map(|n| pool.assign(id(n.into()), &tex, &device))
            .collect();
        assert_eq!(pool.classes.len(), 1);
        pool.release(slots[3]);
        // The same art back under a new id, many times over: it keeps landing on freed layers.
        for n in 100..200 {
            let slot = pool.assign(id(n), &tex, &device);
            assert_eq!(slot, slots[3]);
            pool.release(slot);
        }
        assert_eq!(pool.classes.len(), 1, "no sibling opened");
        assert_eq!(pool.layer_census(), (7, 1));
    }

    #[test]
    fn a_layer_is_held_while_any_region_uses_it_and_kept_for_a_revisit() {
        let device = device();
        let tex = texture(&device, 64);
        let mut pool = GxTexturePool::default();
        let a = pool.assign(id(1), &tex, &device);
        assert_eq!(pool.assign(id(1), &tex, &device), a, "deduped by id");
        pool.release(a);
        assert_eq!(pool.layer_census(), (1, 0), "one region still holds it");
        pool.release(a);
        assert_eq!(pool.layer_census(), (0, 1));
        // A revisit under the same id finds its layer again, with no new copy queued.
        let pending = pool.classes[0].pending.len();
        assert_eq!(pool.assign(id(1), &tex, &device), a);
        assert_eq!(pool.classes[0].pending.len(), pending);
        assert_eq!(pool.layer_census(), (1, 0));
    }

    #[test]
    fn spare_room_is_used_before_a_freed_layer_and_eviction_forgets_the_old_id() {
        let device = device();
        let tex = texture(&device, 64);
        let mut pool = GxTexturePool::default();
        let a = pool.assign(id(1), &tex, &device);
        pool.release(a);
        let b = pool.assign(id(2), &tex, &device);
        assert_ne!(b, a, "the class had spare room, so A's layer stays A's");
        for n in 3..=u128::from(POOL_BASE_CAPACITY) {
            pool.assign(id(n), &tex, &device);
        }
        // Full: the next new texture evicts A, and A comes back as a new copy elsewhere.
        assert_eq!(pool.assign(id(50), &tex, &device), a);
        assert_ne!(pool.assign(id(1), &tex, &device), a);
        assert_eq!(pool.classes.len(), 2);
    }

    #[test]
    fn a_sibling_never_exceeds_the_byte_cap() {
        let device = device();
        // 1024² RGBA8, no mips: 4 MiB a layer, so the cap holds 64.
        let tex = texture(&device, 1024);
        let mut pool = GxTexturePool::default();
        for n in 0..300 {
            pool.assign(id(n), &tex, &device);
        }
        let caps: Vec<u32> = pool.classes.iter().map(|c| c.capacity).collect();
        assert_eq!(&caps[..4], &[8, 32, 64, 64]);
        assert!(caps
            .iter()
            .all(|&c| u64::from(c) * (4 << 20) <= POOL_CAP_BYTES));
    }
}
