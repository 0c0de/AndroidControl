//! wgpu rendering: NV12 frame planes uploaded as-is, colour conversion
//! (BT.601 limited-range YUV -> RGB), optional luma sharpening and the
//! letterbox transform all done in the fragment shader on the GPU.
//! Frame latency: surface configured with desired_maximum_frame_latency=1
//! and Fifo present (no extra queueing beyond vsync).

use ac_video::{DecodedFrame, PixelFormat};
use std::sync::Arc;
use winit::window::Window;

const SHADER: &str = r#"
struct VsOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f };
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    var p = array<vec2f,3>(vec2f(-1.0,-1.0), vec2f(3.0,-1.0), vec2f(-1.0,3.0));
    var o: VsOut;
    o.pos = vec4f(p[i], 0.0, 1.0);
    o.uv = p[i] * 0.5 + vec2f(0.5);
    o.uv.y = 1.0 - o.uv.y;
    return o;
}
@group(0) @binding(0) var tex_y: texture_2d<f32>;
@group(0) @binding(1) var tex_uv: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
// Letterbox transform: xy = UV offset of the visible image, zw = UV size
// of the visible image. Computed CPU-side (letterbox_transform) with the
// exact same math as the input coordinate mapping, so what the user sees
// (aspect-correct, centered, with bars) is what clicks map to.
@group(0) @binding(3) var<uniform> transform: vec4f;
// x = frame width, y = frame height, z = sharpen amount (0 = off)
@group(0) @binding(4) var<uniform> params: vec4f;
// x = brightness (-0.5..0.5), y = contrast (0.5..1.5), z = saturation (0..2),
// w = gamma exponent (0.4..2.2, 1 = identity)
@group(0) @binding(5) var<uniform> color_params: vec4f;

fn luma_at(uv: vec2f) -> f32 {
    return textureSampleLevel(tex_y, samp, uv, 0.0).r;
}

// sRGB-encoded -> linear. The swapchain surface is *UnormSrgb, so the GPU
// applies linear->sRGB on write; without this step the picture gets
// gamma-brightened a second time (grey blacks, washed-out colours).
fn to_linear(c: vec3f) -> vec3f {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3f(2.4));
    return select(hi, lo, all(c <= vec3f(0.04045)));
}

@fragment fn fs_main(in: VsOut) -> @location(0) vec4f {
    let t = (in.uv - transform.xy) / transform.zw;
    if (t.x < 0.0 || t.x > 1.0 || t.y < 0.0 || t.y > 1.0) {
        return vec4f(0.02, 0.02, 0.03, 1.0);
    }
    var y = luma_at(t);
    if (params.z > 0.001) {
        let tx = 1.0 / params.x;
        let ty = 1.0 / params.y;
        let avg = (luma_at(t + vec2f(tx, 0.0)) + luma_at(t - vec2f(tx, 0.0))
                 + luma_at(t + vec2f(0.0, ty)) + luma_at(t - vec2f(0.0, ty))) * 0.25;
        y = y + (y - avg) * params.z;
    }
    let uv = textureSample(tex_uv, samp, t).rg - vec2f(0.5);
    // BT.601 limited range -> RGB (in gamma-encoded space)
    let yy = max(y - (16.0 / 255.0), 0.0) * 1.164;
    let r = yy + 1.596 * uv.y;
    let g = yy - 0.392 * uv.x - 0.813 * uv.y;
    let b = yy + 2.017 * uv.x;
    var rgb = vec3f(r, g, b);
    // Live colour grading (encoded domain): saturation, contrast, brightness, gamma
    let luma = dot(rgb, vec3f(0.299, 0.587, 0.114));
    rgb = mix(vec3f(luma), rgb, color_params.z);
    rgb = (rgb - vec3f(0.5)) * color_params.y + vec3f(0.5);
    rgb = rgb + vec3f(color_params.x);
    rgb = pow(clamp(rgb, vec3f(0.0), vec3f(1.0)), vec3f(color_params.w));
    return vec4f(to_linear(clamp(rgb, vec3f(0.0), vec3f(1.0))), 1.0);
}
"#;

/// Letterbox transform for a frame of fw×fh presented on a surface of
/// sw×sh: returns (uv_offset, uv_size) of the visible (aspect-correct,
/// centered) image region. Mirrors the math in ac_input::window_to_device
/// so clicks land where the image is actually drawn.
pub fn letterbox_transform(fw: u32, fh: u32, sw: u32, sh: u32) -> ([f32; 2], [f32; 2]) {
    if fw == 0 || fh == 0 || sw == 0 || sh == 0 {
        return ([0.0, 0.0], [1.0, 1.0]);
    }
    let fa = fw as f32 / fh as f32;
    let sa = sw as f32 / sh as f32;
    if sa > fa {
        // surface wider than frame: bars left/right
        let shown_x = fa / sa;
        ([(1.0 - shown_x) / 2.0, 0.0], [shown_x, 1.0])
    } else {
        // surface taller than frame: bars top/bottom
        let shown_y = sa / fa;
        ([0.0, (1.0 - shown_y) / 2.0], [1.0, shown_y])
    }
}

/// CPU fallback conversion RGBA -> tightly packed NV12 (BT.601 limited).
fn rgba_to_nv12(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            let (r, g, b) = (
                rgba[o] as f32 / 255.0,
                rgba[o + 1] as f32 / 255.0,
                rgba[o + 2] as f32 / 255.0,
            );
            let yy = 0.299 * r + 0.587 * g + 0.114 * b;
            out[y * w + x] = (16.0 + yy * 219.0).clamp(0.0, 255.0) as u8;
            if x % 2 == 0 && y % 2 == 0 {
                let u = -0.168736 * r - 0.331264 * g + 0.5 * b;
                let v = 0.5 * r - 0.418688 * g - 0.081312 * b;
                let i = w * h + (y / 2) * w + x;
                out[i] = (128.0 + u * 224.0).clamp(0.0, 255.0) as u8;
                out[i + 1] = (128.0 + v * 224.0).clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

pub struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    transform_uniform: wgpu::Buffer,
    params_uniform: wgpu::Buffer,
    color_uniform: wgpu::Buffer,
    sharpen: f32,
    /// [brightness, contrast, saturation, gamma]
    color: [f32; 4],
    frame_tex: Option<(u32, u32, wgpu::Texture, wgpu::Texture, wgpu::BindGroup)>,
}

impl Gpu {
    pub fn new(window: Arc<Window>) -> Result<Self, String> {
        pollster::block_on(Self::new_async(window))
    }

    pub fn set_sharpen(&mut self, amount: f32) {
        self.sharpen = amount.clamp(0.0, 2.0);
    }

    /// Live colour grading: brightness [-0.5, 0.5], contrast [0.5, 1.5],
    /// saturation [0, 2], gamma exponent [0.4, 2.2] (1 = identity).
    pub fn set_color(&mut self, brightness: f32, contrast: f32, saturation: f32, gamma: f32) {
        self.color = [
            brightness.clamp(-0.5, 0.5),
            contrast.clamp(0.5, 1.5),
            saturation.clamp(0.0, 2.0),
            gamma.clamp(0.4, 2.2),
        ];
    }

    async fn new_async(window: Arc<Window>) -> Result<Self, String> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            flags: wgpu::InstanceFlags::default(),
            ..Default::default()
        });
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("create_surface: {e:?}"))?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .ok_or("no GPU adapter found")?;
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("ac-device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    memory_hints: wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await
            .map_err(|e| format!("request_device: {e:?}"))?;
        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
                )
            })
            .copied()
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ac-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniform_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(16),
            },
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ac-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(3),
                uniform_entry(4),
                uniform_entry(5),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ac-pipeline-layout"),
            bind_group_layouts: &[&bind_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ac-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let make_uniform = |label: &'static str| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let transform_uniform = make_uniform("ac-letterbox");
        let params_uniform = make_uniform("ac-params");
        let color_uniform = make_uniform("ac-color");
        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_layout,
            sampler,
            transform_uniform,
            params_uniform,
            color_uniform,
            sharpen: 0.35,
            color: [0.0, 1.0, 1.0, 1.0],
            frame_tex: None,
        })
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.device, &self.config);
    }

    /// Upload a decoded frame (if any) and draw. Returns Ok(true) if a
    /// frame was presented from the new image.
    pub fn draw(&mut self, frame: Option<&DecodedFrame>) -> Result<bool, String> {
        if let Some(f) = frame {
            self.ensure_textures(f.width, f.height);
            let nv12: std::borrow::Cow<'_, [u8]> = match f.format {
                PixelFormat::Nv12 => std::borrow::Cow::Borrowed(&f.data),
                PixelFormat::Rgba => {
                    std::borrow::Cow::Owned(rgba_to_nv12(&f.data, f.width, f.height))
                }
            };
            if let Some((tw, th, y_tex, uv_tex, _)) = &self.frame_tex {
                let (tw, th) = (*tw, *th);
                let write_plane = |tex: &wgpu::Texture,
                                   data: &[u8],
                                   texel_w: u32,
                                   rows: u32,
                                   bytes_per_row: u32| {
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        data,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(bytes_per_row),
                            rows_per_image: Some(rows),
                        },
                        wgpu::Extent3d {
                            width: texel_w,
                            height: rows,
                            depth_or_array_layers: 1,
                        },
                    );
                };
                let y_len = (tw * th) as usize;
                if nv12.len() >= y_len + (tw * th / 2) as usize {
                    write_plane(y_tex, &nv12[..y_len], tw, th, tw);
                    write_plane(uv_tex, &nv12[y_len..], tw / 2, th / 2, tw);
                }
            }
        }
        let frame_out = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(false);
            }
            Err(e) => return Err(format!("surface: {e:?}")),
        };
        // Letterbox transform + sharpen params (updated every draw so window
        // resizes and frame switches stay correct).
        let (tfw, tfh) = match &self.frame_tex {
            Some((tw, th, _, _, _)) => (*tw, *th),
            None => (self.config.width, self.config.height),
        };
        let (off, shown) = letterbox_transform(tfw, tfh, self.config.width, self.config.height);
        let mut ubytes = [0u8; 16];
        for (i, v) in [off[0], off[1], shown[0], shown[1]].iter().enumerate() {
            ubytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        self.queue.write_buffer(&self.transform_uniform, 0, &ubytes);
        let mut pbytes = [0u8; 16];
        for (i, v) in [tfw as f32, tfh as f32, self.sharpen, 0.0]
            .iter()
            .enumerate()
        {
            pbytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        self.queue.write_buffer(&self.params_uniform, 0, &pbytes);
        let mut cbytes = [0u8; 16];
        for (i, v) in self.color.iter().enumerate() {
            cbytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        self.queue.write_buffer(&self.color_uniform, 0, &cbytes);

        let view = frame_out
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ac-encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ac-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.02,
                            g: 0.02,
                            b: 0.03,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if let Some((_, _, _, _, bind)) = &self.frame_tex {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        frame_out.present();
        Ok(frame.is_some())
    }

    fn ensure_textures(&mut self, fw: u32, fh: u32) {
        let need = match &self.frame_tex {
            Some((w, h, _, _, _)) => *w != fw || *h != fh,
            None => true,
        };
        if !need || fw == 0 || fh == 0 {
            return;
        }
        let make_tex = |label: &'static str, w: u32, h: u32, format: wgpu::TextureFormat| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let y_tex = make_tex("ac-y", fw, fh, wgpu::TextureFormat::R8Unorm);
        let uv_tex = make_tex("ac-uv", fw / 2, fh / 2, wgpu::TextureFormat::Rg8Unorm);
        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let uv_view = uv_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ac-bind"),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&uv_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.transform_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.params_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.color_uniform.as_entire_binding(),
                },
            ],
        });
        self.frame_tex = Some((fw, fh, y_tex, uv_tex, bind));
    }
}

#[cfg(test)]
mod tests {
    use super::letterbox_transform;

    #[test]
    fn exact_aspect_fills_surface() {
        let (off, shown) = letterbox_transform(490, 1080, 490, 1080);
        assert_eq!(off, [0.0, 0.0]);
        assert_eq!(shown, [1.0, 1.0]);
    }

    #[test]
    fn portrait_frame_on_wider_surface_pillarboxes() {
        let (off, shown) = letterbox_transform(490, 1080, 400, 800);
        assert!((shown[0] - 0.9074).abs() < 0.001, "shown={shown:?}");
        assert!((off[0] - 0.0463).abs() < 0.001);
        assert_eq!((off[1], shown[1]), (0.0, 1.0));
    }

    #[test]
    fn landscape_frame_on_portrait_surface_letterboxes() {
        let (off, shown) = letterbox_transform(1280, 720, 400, 800);
        assert!((shown[1] - 0.28125).abs() < 0.001);
        assert!((off[1] - 0.359375).abs() < 0.001);
        assert_eq!((off[0], shown[0]), (0.0, 1.0));
    }

    #[test]
    fn matches_input_mapping_geometry() {
        for (fw, fh, sw, sh) in [
            (490u32, 1080u32, 400u32, 800u32),
            (1080, 490, 800, 400),
            (1920, 1080, 1600, 900),
            (720, 1280, 500, 1000),
        ] {
            let (off, shown) = letterbox_transform(fw, fh, sw, sh);
            let scale = (sw as f64 / fw as f64).min(sh as f64 / fh as f64);
            let exp_shown = [fw as f64 * scale / sw as f64, fh as f64 * scale / sh as f64];
            let exp_off = [(1.0 - exp_shown[0]) / 2.0, (1.0 - exp_shown[1]) / 2.0];
            assert!(
                (off[0] as f64 - exp_off[0]).abs() < 1e-6,
                "off x {fw}x{fh}@{sw}x{sh}"
            );
            assert!(
                (off[1] as f64 - exp_off[1]).abs() < 1e-6,
                "off y {fw}x{fh}@{sw}x{sh}"
            );
            assert!((shown[0] as f64 - exp_shown[0]).abs() < 1e-6);
            assert!((shown[1] as f64 - exp_shown[1]).abs() < 1e-6);
        }
    }
}
