use std::borrow::Cow;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};

use crate::limit::{FRAGMENT, VERTEX};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The picture is drawn in squares. Each is a job of its own, small enough that even the slowest
/// shader allowed does not hold the GPU, and with it the screen, for long.
const TILE: u32 = 128;
/// A square that takes this long means that the GPU or its driver hangs.
const TILE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) const TOO_SLOW: &str = "the shader takes too long to draw";

pub(crate) struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

/// Without a browser, the futures of wgpu are ready at once.
fn wait<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Or why there is none.
pub(crate) fn open() -> std::result::Result<Gpu, String> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(desc);
    let adapter = match wait(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) {
        Ok(adapter) => adapter,
        Err(_) => return Err("this machine has no GPU to draw shaders with".into()),
    };
    let desc = wgpu::DeviceDescriptor {
        label: Some("ponte-shader"),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        ..Default::default()
    };
    match wait(adapter.request_device(&desc)) {
        Ok((device, queue)) => {
            // By default these end the program. `draw` reports them with an error scope.
            device.on_uncaptured_error(Arc::new(|_| {}));
            Ok(Gpu { device, queue })
        }
        Err(e) => Err(format!("the GPU cannot be used: {e}")),
    }
}

impl Gpu {
    /// Sets `has_begun` when the first square is there, and with it the compiled shader. Fails with
    /// [`PonteError::Unsupported`] if this connection to the GPU cannot be used again.
    pub(crate) fn draw(
        &self,
        module: wgpu::naga::Module,
        size: (f32, f32),
        pixels: (u32, u32),
        until: Instant,
        has_begun: &AtomicBool,
    ) -> Result<Vec<u8>> {
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let drawn = self.draw_unchecked(module, size, pixels, until, has_begun);
        let errors = [wait(validation.pop()), wait(internal.pop()), wait(memory.pop())];
        match errors.into_iter().flatten().next() {
            Some(e) => Err(PonteError::Render(format!("the GPU refused the shader: {e}"))),
            None => drawn,
        }
    }

    fn draw_unchecked(
        &self,
        module: wgpu::naga::Module,
        size: (f32, f32),
        (width, height): (u32, u32),
        until: Instant,
        has_begun: &AtomicBool,
    ) -> Result<Vec<u8>> {
        let device = &self.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Naga(Cow::Owned(module)),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(VERTEX),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(FRAGMENT),
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });

        let frame = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let values = [size.0, size.1, width as f32, height as f32].map(f32::to_ne_bytes);
        self.queue.write_buffer(&frame, 0, values.as_flattened());
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: frame.as_entire_binding() }],
        });

        let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        for y in (0..height).step_by(TILE as usize) {
            for x in (0..width).step_by(TILE as usize) {
                if Instant::now() >= until {
                    return Err(PonteError::LimitExceeded(TOO_SLOW.into()));
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if (x, y) == (0, 0) {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bindings, &[]);
                pass.set_scissor_rect(x, y, TILE.min(width - x), TILE.min(height - y));
                pass.draw(0..3, 0..1);
                drop(pass);
                self.finish(encoder)?;
                has_begun.store(true, Ordering::Relaxed);
            }
        }

        let row = width * 4;
        let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: None },
            },
            extent,
        );
        encoder.map_buffer_on_submit(&buffer, wgpu::MapMode::Read, .., |_| {});
        self.finish(encoder)?;
        let unread = |e| PonteError::Render(format!("the picture of the shader cannot be read: {e}"));
        let mapped = buffer.slice(..).get_mapped_range().map_err(unread)?;
        let mut rgba = Vec::with_capacity(row as usize * height as usize);
        for line in mapped.chunks(padded as usize) {
            rgba.extend_from_slice(&line[..row as usize]);
        }
        if rgba.as_chunks::<4>().0.iter().any(|p| p[0] == 255 && p[3] == 0) {
            return Err(PonteError::LimitExceeded("the loops of the shader do too much work for a pixel".into()));
        }
        Ok(rgba)
    }

    fn finish(&self, encoder: wgpu::CommandEncoder) -> Result<()> {
        let index = self.queue.submit([encoder.finish()]);
        let poll = wgpu::PollType::Wait { submission_index: Some(index), timeout: Some(TILE_TIMEOUT) };
        match self.device.poll(poll) {
            Ok(_) => Ok(()),
            Err(_) => Err(PonteError::Unsupported("the GPU stopped answering".into())),
        }
    }
}
