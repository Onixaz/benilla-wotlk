//! The shipped shader against a depth buffer with walls in it, on this machine's GPU; skipped
//! where there is none.

use super::*;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;

/// A wall's rect on the screen, in pixels: `x, y, width, height`.
type Wall = [u32; 4];

/// Writes depth 0.5 over the scissor rect.
const WALL: &str = "
@vertex fn at(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i % 2u) * 4.0 - 1.0, f32(i / 2u) * 4.0 - 1.0, 0.5, 1.0);
}";

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
    let adapter =
        bevy::tasks::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let Ok(adapter) = adapter else {
        eprintln!("skipped: no GPU adapter");
        return None;
    };
    // An adapter without compute has no device at the default limits.
    let Ok((device, queue)) =
        bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        eprintln!("skipped: no GPU device with compute");
        return None;
    };
    Some(Gpu { device, queue })
}

impl Gpu {
    /// The sun's share over a depth buffer of `samples` with `walls` drawn in it, the camera at
    /// the origin looking along `-z`.
    fn share(&self, sun: Vec3, walls: &[Wall], samples: u32) -> f32 {
        let device = &self.device;
        let module = |source: &str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.to_owned().into()),
            })
        };
        let depth = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: WIDTH,
                    height: HEIGHT,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let wall = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module(WALL),
                entry_point: Some("at"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Always,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: None,
            multiview: None,
            cache: None,
        });

        let projection = Mat4::perspective_infinite_reverse_rh(
            0.9,
            WIDTH as f32 / HEIGHT as f32,
            crate::view::NEAR_CLIP,
        );
        let probe = GlareProbe([
            Some(Disc {
                dir: sun.normalize(),
                half: 0.0417,
            }),
            None,
        ]);
        let viewport = Vec4::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);
        let uniform = Uniform::new(&probe, projection, viewport);

        let buffer = |size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: size as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        use wgpu::BufferUsages as Use;
        let input = buffer(size_of::<Uniform>(), Use::UNIFORM | Use::COPY_DST);
        let shares = buffer(16, Use::STORAGE | Use::COPY_SRC | Use::COPY_DST);
        let read = buffer(16, Use::MAP_READ | Use::COPY_DST);
        self.queue
            .write_buffer(&input, 0, bytemuck::bytes_of(&uniform));
        // The moon's last answer, which a frame that does not ask about it keeps.
        self.queue
            .write_buffer(&shares, 0, bytemuck::bytes_of(&[0.75f32, 0.25, 0.0, 0.0]));

        let shader = module(include_str!("../shaders/glare_share.wgsl"));
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some(if samples > 1 { "multi" } else { "single" }),
            compilation_options: Default::default(),
            cache: None,
        });
        let binds = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: input.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: shares.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&depth),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&wall);
            for &[x, y, w, h] in walls {
                pass.set_scissor_rect(x, y, w, h);
                pass.draw(0..3, 0..1);
            }
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &binds, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&shares, 0, &read, 0, 16);
        self.queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the pass");
        let bytes = read.slice(..).get_mapped_range();
        let answer: [f32; 4] = bytemuck::pod_read_unaligned(&bytes[..16]);
        assert_eq!(answer[1], 0.25, "the body not asked about, {samples}x");
        answer[0]
    }
}

/// A sun straight ahead, mid-screen.
const AHEAD: Vec3 = Vec3::NEG_Z;

/// Walls all over the screen but for a hole 100 pixels square in the middle.
const DOORWAY: [Wall; 4] = [
    [0, 0, WIDTH, 130],
    [0, 230, WIDTH, 130],
    [0, 130, 270, 100],
    [370, 130, 270, 100],
];

#[test]
fn the_share_is_what_no_wall_covers() {
    let Some(gpu) = gpu() else { return };
    for samples in [1, 4] {
        let share = |sun, walls: &[Wall]| gpu.share(sun, walls, samples);
        assert_eq!(share(AHEAD, &[]), 1.0, "open sky, {samples}x");
        assert_eq!(
            share(AHEAD, &[[200, 50, 240, 310]]),
            0.0,
            "a building in front, {samples}x"
        );
        assert_eq!(
            share(AHEAD, &DOORWAY),
            1.0,
            "a room with the sun in its doorway, {samples}x"
        );
        assert_eq!(
            share(AHEAD, &[[0, 0, 320, HEIGHT]]),
            0.5,
            "a wall's edge across the disc, {samples}x"
        );
        assert_eq!(share(Vec3::Z, &[]), 0.0, "behind the camera, {samples}x");
        assert_eq!(
            share(Vec3::new(5.0, 0.0, -1.0), &[]),
            0.0,
            "off the screen, {samples}x"
        );
    }
}
