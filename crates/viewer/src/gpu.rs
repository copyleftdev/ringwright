//! Draws a model: shaded faces, edges over them, and axes in the corner.

use crate::camera::Camera;
use crate::model::{self, Model, Plane, CORNER_FLOATS, SEGMENT_FLOATS, V3};
use wgpu::util::DeviceExt;

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Samples taken for each pixel, so edges are smooth.
const SAMPLES: u32 = 4;
/// The matte grey behind a body, as the light it gives off.
const GROUND: [f32; 4] = [0.138, 0.138, 0.138, 1.0];
/// Floats in the values shared by a frame; `Frame` in the shader.
const FRAME_FLOATS: usize = 32;
/// Most views drawn in one frame.
pub const PANES_MAX: usize = 4;
/// Side of the corner axes, in pixels before scaling.
const COMPASS_PIXELS: f32 = 84.0;
/// Largest picture drawn off screen, on a side.
pub const IMAGE_SIDE_MAX: u32 = 4096;

/// The three axes from the origin: X red, Y green, Z blue.
const AXES: [f32; 3 * SEGMENT_FLOATS] = [
    0.0, 0.0, 0.0, 0.8, 0.0, 0.0, 0.90, 0.22, 0.20, 1.0, //
    0.0, 0.0, 0.0, 0.0, 0.8, 0.0, 0.25, 0.75, 0.30, 1.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, 0.8, 0.25, 0.50, 0.95, 1.0,
];

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

/// A graphics card to draw with: one that can show `surface`, when given.
pub async fn open(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<(wgpu::Adapter, Gpu), String> {
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: surface,
        force_fallback_adapter: false,
    };
    let adapter = instance
        .request_adapter(&options)
        .await
        .ok_or_else(|| "no graphics adapter is available".to_string())?;
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor::default(), None)
        .await
        .map_err(|e| format!("the graphics adapter gave no device: {e}"))?;
    Ok((adapter, Gpu { device, queue }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Faces,
    Edges,
    Overlay,
}

fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    kind: Kind,
) -> wgpu::RenderPipeline {
    let corner = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32];
    let segment = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4];
    let float = wgpu::BufferAddress::try_from(size_of::<f32>()).unwrap_or(4);
    let buffer = match kind {
        Kind::Faces => wgpu::VertexBufferLayout {
            array_stride: float * wgpu::BufferAddress::try_from(CORNER_FLOATS).unwrap_or(7),
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &corner,
        },
        Kind::Edges | Kind::Overlay => wgpu::VertexBufferLayout {
            array_stride: float * wgpu::BufferAddress::try_from(SEGMENT_FLOATS).unwrap_or(10),
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &segment,
        },
    };
    let (vertex, fragment) = match kind {
        Kind::Faces => ("face_vertex", "face_fragment"),
        Kind::Edges | Kind::Overlay => ("edge_vertex", "edge_fragment"),
    };
    // Faces sit a little back, so an edge lying on a face is not half hidden.
    let bias = match kind {
        Kind::Faces => wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
        Kind::Edges | Kind::Overlay => wgpu::DepthBiasState::default(),
    };
    let overlay = kind == Kind::Overlay;
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            buffers: &[buffer],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: !overlay,
            depth_compare: if overlay {
                wgpu::CompareFunction::Always
            } else {
                wgpu::CompareFunction::LessEqual
            },
            stencil: wgpu::StencilState::default(),
            bias,
        }),
        multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            targets: &[Some(format.into())],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        multiview: None,
        cache: None,
    })
}

/// The values a frame shares, and the group that hands them to the shader.
struct Frame {
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

impl Frame {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Frame {
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&[0f32; FRAME_FLOATS]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
        });
        Frame { buffer, bind }
    }

    /// `size` is the drawing's width and height in pixels, the width of an
    /// edge, and the number of the picked face or a negative number. `flat`
    /// draws faces in the ground colour.
    fn write(&self, queue: &wgpu::Queue, views: &crate::camera::Views, size: [f32; 4], flat: bool) {
        let mut values = [0f32; FRAME_FLOATS];
        values[..16].copy_from_slice(&views.view_proj);
        values[16..20].copy_from_slice(&views.eye);
        values[20..23].copy_from_slice(&views.light);
        values[23] = if flat { 1.0 } else { 0.0 };
        values[24..28].copy_from_slice(&size);
        values[28..32].copy_from_slice(&GROUND);
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&values));
    }
}

/// Where a frame is drawn before it is resolved to what is shown.
struct Targets {
    size: (u32, u32),
    colour: wgpu::TextureView,
    depth: wgpu::TextureView,
}

impl Targets {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32)) -> Targets {
        let make = |format| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: SAMPLES,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        Targets { size, colour: make(format), depth: make(DEPTH) }
    }
}

/// How the faces of a body are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shade {
    /// Lit faces.
    Shaded,
    /// Edges only, with the faces hiding what is behind them.
    Hidden,
    /// Edges only, all of them.
    Wire,
}

impl Shade {
    pub fn name(self) -> &'static str {
        match self {
            Shade::Shaded => "Shaded",
            Shade::Hidden => "Hidden Line",
            Shade::Wire => "Wireframe",
        }
    }
}

/// One view of the body, in its own part of the frame.
pub struct Pane<'a> {
    pub camera: &'a Camera,
    /// Left, top, width and height, in pixels.
    pub rect: [u32; 4],
    pub shade: Shade,
    /// Edges over shaded faces; the other ways of drawing always have them.
    pub edges: bool,
    pub grid: Option<Plane>,
    /// The face drawn as picked.
    pub picked: Option<usize>,
}

/// How one frame is to be drawn.
pub struct Shot<'a> {
    pub size: (u32, u32),
    /// Pixels on screen for each pixel asked for.
    pub scale: f32,
    pub panes: &'a [Pane<'a>],
}

type Vertices = Option<(wgpu::Buffer, u32)>;

pub struct Renderer {
    format: wgpu::TextureFormat,
    faces: wgpu::RenderPipeline,
    edges: wgpu::RenderPipeline,
    /// Segments drawn whatever is in front of them, hiding nothing.
    overlay: wgpu::RenderPipeline,
    /// For each pane, the values for its body and for its corner axes.
    frames: Vec<(Frame, Frame)>,
    axes: wgpu::Buffer,
    corners: Vertices,
    segments: Vertices,
    /// One grid for each of `Plane::ALL`.
    grids: [Vertices; 3],
    center: V3,
    radius: f32,
    targets: Option<Targets>,
}

fn vertices(device: &wgpu::Device, floats: &[f32], each: usize) -> Vertices {
    let count = u32::try_from(floats.len() / each).ok().filter(|n| *n > 0)?;
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(floats),
        usage: wgpu::BufferUsages::VERTEX,
    });
    Some((buffer, count))
}

/// A pane's rectangle, cut to what lies inside a frame of `size`.
fn inside(rect: [u32; 4], size: (u32, u32)) -> [u32; 4] {
    let (x, y) = (rect[0].min(size.0), rect[1].min(size.1));
    [x, y, rect[2].min(size.0 - x), rect[3].min(size.1 - y)]
}

impl Renderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Renderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let group = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&group],
            push_constant_ranges: &[],
        });
        let make = |kind| pipeline(device, &layout, &shader, format, kind);
        let frame = || Frame::new(device, &group);
        Renderer {
            format,
            faces: make(Kind::Faces),
            edges: make(Kind::Edges),
            overlay: make(Kind::Overlay),
            frames: (0..PANES_MAX).map(|_| (frame(), frame())).collect(),
            axes: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&AXES),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            corners: None,
            segments: None,
            grids: [None, None, None],
            center: [0.0; 3],
            radius: 1.0,
            targets: None,
        }
    }

    /// Hands a model to the graphics card, replacing the one before it.
    pub fn set_model(&mut self, device: &wgpu::Device, model: &Model) {
        self.corners = vertices(device, &model.corners, CORNER_FLOATS);
        self.segments = vertices(device, &model.segments, SEGMENT_FLOATS);
        (self.center, self.radius) = (model.center, model.radius);
        self.grids = Plane::ALL.map(|plane| {
            let lines = model::grid(plane, model.center, model.radius);
            vertices(device, &lines, SEGMENT_FLOATS)
        });
    }

    /// Side of a pane's corner axes, in pixels.
    fn compass_side(rect: [u32; 4], scale: f32) -> f32 {
        (COMPASS_PIXELS * scale).min(rect[2] as f32).min(rect[3] as f32)
    }

    fn write_frames(&self, queue: &wgpu::Queue, shot: &Shot) {
        for (pane, (body, compass)) in shot.panes.iter().zip(&self.frames) {
            let rect = inside(pane.rect, shot.size);
            if rect[2] == 0 || rect[3] == 0 {
                continue;
            }
            let (w, h) = (rect[2] as f32, rect[3] as f32);
            // The grid reaches past the body, and depth must hold all of it.
            let views = pane.camera.views(w / h, self.center, self.radius * 2.5);
            let flat = pane.shade == Shade::Hidden;
            let picked = pane.picked.map_or(-1.0, |face| face as f32);
            body.write(queue, &views, [w, h, 1.25 * shot.scale, picked], flat);
            let side = Self::compass_side(rect, shot.scale);
            let turned = pane.camera.compass();
            compass.write(queue, &turned, [side, side, 2.0 * shot.scale, -1.0], false);
        }
    }

    /// Draws one frame into `target`, which is `shot.size` pixels.
    pub fn draw(&mut self, gpu: &Gpu, target: &wgpu::TextureView, shot: &Shot) {
        assert!(shot.size.0 > 0 && shot.size.1 > 0, "a frame has pixels");
        assert!(shot.panes.len() <= PANES_MAX, "a frame has at most {PANES_MAX} panes");
        if self.targets.as_ref().is_none_or(|t| t.size != shot.size) {
            self.targets = Some(Targets::new(&gpu.device, self.format, shot.size));
        }
        let Some(targets) = &self.targets else {
            return;
        };
        self.write_frames(&gpu.queue, shot);
        let ground = GROUND.map(f64::from);
        let clear = wgpu::Color { r: ground[0], g: ground[1], b: ground[2], a: 1.0 };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.colour,
                    resolve_target: Some(target),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            for (pane, frames) in shot.panes.iter().zip(&self.frames) {
                let rect = inside(pane.rect, shot.size);
                if rect[2] > 0 && rect[3] > 0 {
                    self.draw_pane(&mut pass, pane, rect, frames, shot.scale);
                }
            }
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn draw_pane(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pane: &Pane,
        rect: [u32; 4],
        frames: &(Frame, Frame),
        scale: f32,
    ) {
        let [x, y, w, h] = rect.map(|v| v as f32);
        pass.set_scissor_rect(rect[0], rect[1], rect[2], rect[3]);
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
        pass.set_bind_group(0, &frames.0.bind, &[]);
        let grid = pane.grid.and_then(|plane| {
            let at = Plane::ALL.iter().position(|p| *p == plane)?;
            self.grids[at].as_ref()
        });
        let segments = |pass: &mut wgpu::RenderPass<'_>, pipeline, lines: &(wgpu::Buffer, u32)| {
            pass.set_pipeline(pipeline);
            pass.set_vertex_buffer(0, lines.0.slice(..));
            pass.draw(0..6, 0..lines.1);
        };
        // Seen square on, the grid is a backdrop. Seen at an angle it is a
        // floor, which the body can stand in front of or reach below.
        if let Some(lines) = grid.filter(|_| pane.camera.parallel) {
            segments(pass, &self.overlay, lines);
        }
        if let Some((buffer, count)) = self.corners.as_ref().filter(|_| pane.shade != Shade::Wire) {
            pass.set_pipeline(&self.faces);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..*count, 0..1);
        }
        if let Some(lines) = grid.filter(|_| !pane.camera.parallel) {
            segments(pass, &self.edges, lines);
        }
        let edges = pane.edges || pane.shade != Shade::Shaded;
        if let Some(lines) = self.segments.as_ref().filter(|_| edges) {
            segments(pass, &self.edges, lines);
        }
        let side = Self::compass_side(rect, scale);
        pass.set_viewport(x, y + h - side, side, side, 0.0, 1.0);
        pass.set_bind_group(0, &frames.1.bind, &[]);
        pass.set_pipeline(&self.overlay);
        pass.set_vertex_buffer(0, self.axes.slice(..));
        pass.draw(0..6, 0..3);
    }
}

/// Rows of a texture copied to a buffer start on this many bytes.
const ROW_ALIGN: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

/// Draws the model with no window and returns the picture: `shot.size`
/// pixels, four bytes each, red green blue alpha, top row first.
pub fn picture(model: &Model, shot: &Shot) -> Result<Vec<u8>, String> {
    let (w, h) = shot.size;
    if w == 0 || h == 0 || w > IMAGE_SIDE_MAX || h > IMAGE_SIDE_MAX {
        return Err(format!("a picture is 1 to {IMAGE_SIDE_MAX} pixels on a side, not {w}x{h}"));
    }
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let (_, gpu) = pollster::block_on(open(&instance, None))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let extent = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut renderer = Renderer::new(&gpu.device, format);
    renderer.set_model(&gpu.device, model);
    renderer.draw(&gpu, &texture.create_view(&Default::default()), shot);
    let row = (w * 4).div_ceil(ROW_ALIGN) * ROW_ALIGN;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        extent,
    );
    gpu.queue.submit([encoder.finish()]);
    read_rows(&gpu, &buffer, row, shot.size)
}

/// Copies the pixels out of a buffer whose rows are padded to `row` bytes.
fn read_rows(
    gpu: &Gpu,
    buffer: &wgpu::Buffer,
    row: u32,
    size: (u32, u32),
) -> Result<Vec<u8>, String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        // The receiver is waiting below; if it is gone there is no one to tell.
        drop(sender.send(result));
    });
    gpu.device.poll(wgpu::Maintain::Wait);
    receiver
        .recv()
        .map_err(|_| "the picture was never read back".to_string())?
        .map_err(|e| format!("the picture could not be read back: {e}"))?;
    let data = buffer.slice(..).get_mapped_range();
    let row = usize::try_from(row).map_err(|e| e.to_string())?;
    let used = usize::try_from(size.0).map_err(|e| e.to_string())? * 4;
    let mut pixels = Vec::with_capacity(used * data.len() / row.max(1));
    for line in data.chunks_exact(row) {
        pixels.extend_from_slice(&line[..used]);
    }
    Ok(pixels)
}
