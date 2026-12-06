use crate::TextureId;
use wgpu::util::DeviceExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenFilter {
    pub mode: i32,
    pub color: i32,
    pub level: i32,
    pub shift: i32,
    pub mask: Option<TextureId>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FilterUniform {
    viewport: [f32; 4],
    color: [i32; 4],
    settings: [i32; 4],
}

pub(super) struct ScreenFilterPass {
    format: wgpu::TextureFormat,
    views: Option<((u32, u32), [wgpu::TextureView; 2])>,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

impl ScreenFilterPass {
    pub(super) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> Self {
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ethornell-screen-filter-bindings"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ethornell-screen-filter-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("screen_filter.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ethornell-screen-filter-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ethornell-screen-filter-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { format, views: None, layout, pipeline }
    }

    pub(super) fn ensure_views(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        if self.views.as_ref().is_none_or(|(allocated, _)| *allocated != size) {
            self.views = Some((size, Self::create_views(device, self.format, size)));
        }
    }

    pub(super) fn views(&self) -> &[wgpu::TextureView; 2] {
        &self.views.as_ref().expect("screen filter targets allocated").1
    }

    pub(super) fn release_views(&mut self) {
        self.views = None;
    }

    fn create_views(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        (width, height): (u32, u32),
    ) -> [wgpu::TextureView; 2] {
        std::array::from_fn(|_| device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ethornell-screen-filter-frame"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        }).create_view(&wgpu::TextureViewDescriptor::default()))
    }

    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        viewport: [f32; 4],
        filter: Option<(ScreenFilter, Option<&wgpu::TextureView>)>,
    ) {
        let (color, settings, mask) = filter.map_or(
            ([0; 4], [-1, 0, 0, 0], source),
            |(effect, mask)| (
                [(effect.color >> 16) & 255, (effect.color >> 8) & 255, effect.color & 255, 0],
                [effect.mode, effect.level, effect.shift, i32::from(mask.is_some())],
                mask.unwrap_or(source),
            ),
        );
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ethornell-screen-filter-parameters"),
            contents: bytemuck::bytes_of(&FilterUniform { viewport, color, settings }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let inputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ethornell-screen-filter-inputs"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(mask) },
                wgpu::BindGroupEntry { binding: 2, resource: uniform.as_entire_binding() },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ethornell-screen-filter"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &inputs, &[]);
        pass.draw(0..3, 0..1);
    }
}
