//! Aggregates the average colour of many small rectangles on the GPU.
//!
//! One compute dispatch does the whole job: each thread group owns one region,
//! reads a bounded number of pixels from the captured texture, accumulates in
//! **linear light**, and writes a single `float4` to a structured buffer. The
//! CPU only ever sees `regions * 16` bytes.
//!
//! Two things matter for the frame loop:
//!
//! * the read-back is *pipelined* — there are [`SLOTS`] output buffers, so the
//!   dispatch for this frame never has to wait for the map of the previous one;
//! * the map is non-blocking. If the GPU has not finished, this frame simply
//!   produces nothing and the caller keeps its last colours.

use super::device::GpuDevice;
use super::GpuError;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_BUFFEREX;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11ComputeShader, ID3D11Resource, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11UnorderedAccessView, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_UNORDERED_ACCESS, D3D11_BUFFEREX_SRV, D3D11_BUFFER_DESC, D3D11_BUFFER_UAV,
    D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
    D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_UAV_DIMENSION_BUFFER,
    D3D11_UNORDERED_ACCESS_VIEW_DESC, D3D11_UNORDERED_ACCESS_VIEW_DESC_0, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;

/// How many read-back slots the pipeline keeps in flight.
///
/// Three is the smallest number that lets frame *n* dispatch while frame *n-1*
/// is still being copied and frame *n-2* is being mapped.
pub const SLOTS: usize = 3;

/// Source pixels read per region. Beyond this the shader strides.
///
/// 4096 is far more than a 200x120 region needs and far less than a 4K one
/// would cost, so a sliver and a quarter-screen region cost the same.
const MAX_SAMPLES: u32 = 4096;

const SHADER_SOURCE: &str = include_str!("region.hlsl");

/// Byte size of one `float4` result.
const CELL_BYTES: usize = 16;

/// The bytes per region rect: four `u32`.
const RECT_BYTES: usize = 16;

pub struct ColorAggregator {
    shader: ID3D11ComputeShader,
    /// One entry per region: `(x0, y0, x1, y1)` in source pixels.
    rects: ID3D11Buffer,
    rects_srv: ID3D11ShaderResourceView,
    params: ID3D11Buffer,
    /// Rotating destinations; index `frame % SLOTS`.
    outputs: Vec<ID3D11Buffer>,
    output_uavs: Vec<ID3D11UnorderedAccessView>,
    staging: Vec<ID3D11Buffer>,
    region_count: usize,
    /// Regions currently described by `rects`, to skip the upload when unchanged.
    rect_shape: Vec<(u32, u32, u32, u32)>,
    write_cursor: usize,
    read_cursor: usize,
    pending: usize,
    /// Scratch reused by every read-back so the frame loop never allocates.
    scratch: Vec<f32>,
}

impl ColorAggregator {
    pub fn new(device: &GpuDevice) -> Result<Self, GpuError> {
        let shader = compile(device)?;
        let params = create_buffer(
            device,
            &D3D11_BUFFER_DESC {
                ByteWidth: 32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            },
        )?;

        // Real buffers are installed by `resize` before the first dispatch; these
        // placeholders exist so the struct is always fully formed.
        let rects = create_buffer(
            device,
            &placeholder_desc(RECT_BYTES, D3D11_BIND_SHADER_RESOURCE),
        )?;
        let rects_srv = create_srv_for_buffer(device, &rects, 1)?;

        let mut aggregator = Self {
            shader,
            rects,
            rects_srv,
            params,
            outputs: Vec::new(),
            output_uavs: Vec::new(),
            staging: Vec::new(),
            region_count: 0,
            rect_shape: Vec::new(),
            write_cursor: 0,
            read_cursor: 0,
            pending: 0,
            scratch: Vec::new(),
        };
        aggregator.resize(device, 160)?;
        Ok(aggregator)
    }

    /// Grow the per-region buffers. Regions are what the UI asks for, so this
    /// runs when the layout changes, not per frame.
    pub fn resize(&mut self, device: &GpuDevice, regions: usize) -> Result<(), GpuError> {
        let regions = regions.max(1);
        if regions == self.region_count && !self.outputs.is_empty() {
            return Ok(());
        }

        let byte_width = (regions * CELL_BYTES) as u32;

        let rect_desc = D3D11_BUFFER_DESC {
            ByteWidth: (regions * RECT_BYTES) as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: RECT_BYTES as u32,
            ..Default::default()
        };
        let rects = create_buffer(device, &rect_desc)?;
        let rects_srv = create_srv_for_buffer(device, &rects, regions)?;

        let out_desc = D3D11_BUFFER_DESC {
            ByteWidth: byte_width,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: CELL_BYTES as u32,
            ..Default::default()
        };
        let staging_desc = D3D11_BUFFER_DESC {
            ByteWidth: byte_width,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: CELL_BYTES as u32,
        };
        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
            Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D11_BUFFER_UAV {
                    FirstElement: 0,
                    NumElements: regions as u32,
                    ..Default::default()
                },
            },
        };

        let mut outputs = Vec::with_capacity(SLOTS);
        let mut output_uavs = Vec::with_capacity(SLOTS);
        let mut staging = Vec::with_capacity(SLOTS);
        for slot in 0..SLOTS {
            let output = create_buffer(device, &out_desc)?;
            let mut uav: Option<ID3D11UnorderedAccessView> = None;
            // SAFETY: `output` was created with the structured-UAV flag.
            unsafe {
                device
                    .device
                    .CreateUnorderedAccessView(&output, Some(&uav_desc), Some(&mut uav))
            }
            .map_err(|error| GpuError::Create(format!("output UAV {slot}: {error}")))?;
            let uav = uav.ok_or_else(|| GpuError::Create(format!("output UAV {slot} was null")))?;
            let stage = create_buffer(device, &staging_desc)?;

            outputs.push(output);
            output_uavs.push(uav);
            staging.push(stage);
        }

        self.rects = rects;
        self.rects_srv = rects_srv;
        self.outputs = outputs;
        self.output_uavs = output_uavs;
        self.staging = staging;
        self.region_count = regions;
        self.rect_shape.clear();
        self.scratch = vec![0.0; regions * 4];
        self.write_cursor = 0;
        self.read_cursor = 0;
        self.pending = 0;
        Ok(())
    }

    /// Upload the region rectangles if they changed.
    fn ensure_rects(
        &mut self,
        device: &GpuDevice,
        rects: &[(u32, u32, u32, u32)],
    ) -> Result<(), GpuError> {
        if self.rect_shape == rects && !rects.is_empty() {
            return Ok(());
        }
        if rects.len() > self.region_count {
            self.resize(device, rects.len())?;
        }

        let mut packed = Vec::with_capacity(rects.len() * 4);
        for rect in rects {
            packed.extend_from_slice(&[rect.0, rect.1, rect.2, rect.3]);
        }

        // SAFETY: `packed` outlives the call, and the buffer holds at least
        // `rects.len() * RECT_BYTES` bytes because resize() guaranteed it.
        unsafe {
            device.context.UpdateSubresource(
                &self.rects,
                0,
                None,
                packed.as_ptr() as *const _,
                0,
                0,
            )
        };

        self.rect_shape = rects.to_vec();
        Ok(())
    }

    /// Dispatch one aggregation pass and queue its read-back.
    ///
    /// Returns immediately; the colours come out of [`Self::take_colors`] one or
    /// more frames later.
    pub fn dispatch(
        &mut self,
        device: &GpuDevice,
        source: &ID3D11Texture2D,
        width: u32,
        height: u32,
        rects: &[(u32, u32, u32, u32)],
        hdr: bool,
    ) -> Result<(), GpuError> {
        if rects.is_empty() {
            return Ok(());
        }
        self.ensure_rects(device, rects)?;

        // Eight u32s: region count, source size, HDR flag, sample cap, padding.
        let params: [u32; 8] = [
            rects.len() as u32,
            width,
            height,
            u32::from(hdr),
            MAX_SAMPLES,
            0,
            0,
            0,
        ];
        // SAFETY: 32 bytes of parameter data into a 32-byte constant buffer.
        unsafe {
            device.context.UpdateSubresource(
                &self.params,
                0,
                None,
                params.as_ptr() as *const _,
                0,
                0,
            )
        };

        let mut srv: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: `source` is a texture with the SHADER_RESOURCE bind flag.
        unsafe {
            device
                .device
                .CreateShaderResourceView(source, None, Some(&mut srv))
        }
        .map_err(|error| GpuError::Create(format!("source SRV: {error}")))?;
        let srv = srv.ok_or_else(|| GpuError::Create("source SRV was null".into()))?;

        let slot = self.write_cursor % SLOTS;
        let context = &device.context;

        let source_views = [Some(srv), Some(self.rects_srv.clone())];
        let params = [Some(self.params.clone())];
        let targets = [Some(self.output_uavs[slot].clone())];

        // SAFETY: every object referenced below outlives the dispatch; the arrays
        // live until the end of the block.
        unsafe {
            context.CSSetShader(&self.shader, None);
            context.CSSetShaderResources(0, Some(&source_views));
            context.CSSetConstantBuffers(0, Some(&params));
            context.CSSetUnorderedAccessViews(0, 1, Some(targets.as_ptr()), None);
            context.Dispatch(rects.len() as u32, 1, 1);
            // Unbind so the next frame's map cannot see a stale UAV binding.
            let none_views: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            context.CSSetUnorderedAccessViews(0, 1, Some(none_views.as_ptr()), None);
            let none_srv: [Option<ID3D11ShaderResourceView>; 2] = [None, None];
            context.CSSetShaderResources(0, Some(&none_srv));
            context.CopyResource(&self.staging[slot], &self.outputs[slot]);
        }

        self.write_cursor = self.write_cursor.wrapping_add(1);
        self.pending = (self.pending + 1).min(SLOTS);
        Ok(())
    }

    /// Collect the colours queued by an earlier dispatch.
    ///
    /// Returns `None` while the GPU is still working, which is the normal case
    /// immediately after [`Self::dispatch`]. The map is non-blocking: a stalled
    /// frame is skipped, never waited on.
    pub fn take_colors(&mut self, device: &GpuDevice) -> Result<Option<&[f32]>, GpuError> {
        if self.pending == 0 {
            return Ok(None);
        }

        let slot = self.read_cursor % SLOTS;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: `slot` staging buffer exists; DO_NOT_WAIT keeps this non-blocking.
        let result = unsafe {
            device.context.Map(
                &self.staging[slot],
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            )
        };

        if result.is_err() || mapped.pData.is_null() {
            // Not ready yet. Leave the cursor alone and try again next frame.
            return Ok(None);
        }

        let floats = self.region_count * 4;
        // SAFETY: a successfully mapped staging buffer exposes
        // `region_count * 16` bytes, read as float4.
        unsafe {
            let source = std::slice::from_raw_parts(mapped.pData as *const f32, floats);
            self.scratch[..floats].copy_from_slice(source);
            device.context.Unmap(&self.staging[slot], 0);
        }

        self.read_cursor = self.read_cursor.wrapping_add(1);
        self.pending = self.pending.saturating_sub(1);
        Ok(Some(&self.scratch[..floats]))
    }
}

fn placeholder_desc(
    stride: usize,
    bind: windows::Win32::Graphics::Direct3D11::D3D11_BIND_FLAG,
) -> D3D11_BUFFER_DESC {
    D3D11_BUFFER_DESC {
        ByteWidth: stride as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
        StructureByteStride: stride as u32,
        ..Default::default()
    }
}

fn create_buffer(device: &GpuDevice, desc: &D3D11_BUFFER_DESC) -> Result<ID3D11Buffer, GpuError> {
    let mut out: Option<ID3D11Buffer> = None;
    // SAFETY: the descriptor is fully initialised by the caller.
    unsafe { device.device.CreateBuffer(desc, None, Some(&mut out)) }
        .map_err(|error| GpuError::Create(format!("CreateBuffer: {error}")))?;
    out.ok_or_else(|| GpuError::Create("CreateBuffer produced no buffer".into()))
}

fn create_srv_for_buffer(
    device: &GpuDevice,
    buffer: &ID3D11Buffer,
    elements: usize,
) -> Result<ID3D11ShaderResourceView, GpuError> {
    let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D11_SRV_DIMENSION_BUFFEREX,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            BufferEx: D3D11_BUFFEREX_SRV {
                FirstElement: 0,
                NumElements: elements.max(1) as u32,
                ..Default::default()
            },
        },
    };
    let resource: ID3D11Resource = buffer
        .cast()
        .map_err(|error| GpuError::Create(format!("ID3D11Resource: {error}")))?;
    let mut out: Option<ID3D11ShaderResourceView> = None;
    // SAFETY: the descriptor describes this buffer's structured layout.
    unsafe {
        device
            .device
            .CreateShaderResourceView(&resource, Some(&srv_desc), Some(&mut out))
    }
    .map_err(|error| GpuError::Create(format!("CreateShaderResourceView: {error}")))?;
    out.ok_or_else(|| GpuError::Create("CreateShaderResourceView produced no view".into()))
}

fn compile(device: &GpuDevice) -> Result<ID3D11ComputeShader, GpuError> {
    let entry = windows::core::PCSTR(c"main".as_ptr() as *const u8);
    let target = windows::core::PCSTR(c"cs_5_0".as_ptr() as *const u8);
    let mut code: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    let mut errors: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;

    // SAFETY: the source slice matches its length; both blobs are local.
    let result = unsafe {
        D3DCompile(
            SHADER_SOURCE.as_ptr() as *const _,
            SHADER_SOURCE.len(),
            windows::core::PCSTR(c"region.hlsl".as_ptr() as *const u8),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };

    if let Err(error) = result {
        let message = errors
            .map(|blob| {
                // SAFETY: D3DCompile filled the blob with its diagnostic text.
                unsafe {
                    String::from_utf8_lossy(std::slice::from_raw_parts(
                        blob.GetBufferPointer() as *const u8,
                        blob.GetBufferSize(),
                    ))
                    .into_owned()
                }
            })
            .unwrap_or_else(|| error.to_string());
        return Err(GpuError::Shader(message));
    }

    let code = code.ok_or_else(|| GpuError::Shader("the compiler produced no bytecode".into()))?;
    let mut shader: Option<ID3D11ComputeShader> = None;
    // SAFETY: the blob holds valid DXBC; the out-pointer is valid.
    unsafe {
        device.device.CreateComputeShader(
            std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()),
            None,
            Some(&mut shader),
        )
    }
    .map_err(|error| GpuError::Create(format!("compute shader: {error}")))?;

    // The shader is FP32 end to end; there is no half-precision path to fall
    // back to, so the averages cannot silently lose precision on any driver.
    shader.ok_or_else(|| GpuError::Create("CreateComputeShader produced no shader".into()))
}
