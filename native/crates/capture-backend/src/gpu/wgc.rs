//! Windows Graphics Capture, driven from a worker thread.
//!
//! `CreateFreeThreaded` is the important detail: it builds a frame pool that does
//! not need a UI thread or a dispatcher, which is what lets the bridge sample the
//! screen while the WinUI app is closed.
//!
//! Frames stay on the GPU. We copy the captured surface into a texture we own
//! (with `SHADER_RESOURCE`) and hand that straight to the compute pass; nothing
//! full-resolution ever comes back to the CPU.

use super::device::GpuDevice;
use super::GpuError;
use windows::core::{Interface, HSTRING};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::RoGetActivationFactory;

const ITEM_CLASS: &str = "Windows.Graphics.Capture.GraphicsCaptureItem";

/// A live capture of one monitor.
pub struct CaptureSession {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// Our own SRV-capable copy of the surface the pool hands out.
    target: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    hdr: bool,
}

impl CaptureSession {
    pub fn new(gpu: &GpuDevice, monitor: HMONITOR, hdr: bool) -> Result<Self, GpuError> {
        let interop: IGraphicsCaptureItemInterop = {
            // SAFETY: activating a well-known WinRT class by name.
            unsafe { RoGetActivationFactory(&HSTRING::from(ITEM_CLASS)) }.map_err(|error| {
                GpuError::Create(format!("GraphicsCaptureItem factory: {error}"))
            })?
        };

        // SAFETY: the monitor handle comes from EnumDisplayMonitors and is valid.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor) }
            .map_err(|error| GpuError::Create(format!("CreateForMonitor: {error}")))?;

        let size = item
            .Size()
            .map_err(|error| GpuError::Create(format!("capture item size: {error}")))?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(GpuError::Create(format!(
                "the capture item reports an empty size ({}x{})",
                size.Width, size.Height
            )));
        }

        // FP16 is what WGC delivers for HDR content; BGRA8 for everything else.
        // Asking for FP16 on an SDR display would make every frame look dim,
        // because the values would be linear rather than sRGB.
        let pixel_format = if hdr {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &gpu.winrt_device,
            pixel_format,
            // Two buffers is enough: we copy out immediately after acquiring.
            2,
            size,
        )
        .map_err(|error| GpuError::Create(format!("CreateFreeThreaded: {error}")))?;

        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|error| GpuError::Create(format!("CreateCaptureSession: {error}")))?;

        // The cursor is not part of the desktop's colour and would bias regions
        // that happen to sit under it.
        let _ = session.SetIsCursorCaptureEnabled(false);
        session
            .StartCapture()
            .map_err(|error| GpuError::Create(format!("StartCapture: {error}")))?;

        Ok(Self {
            item,
            pool,
            session,
            target: None,
            width: size.Width as u32,
            height: size.Height as u32,
            format: if hdr {
                DXGI_FORMAT_R16G16B16A16_FLOAT
            } else {
                DXGI_FORMAT_B8G8R8A8_UNORM
            },
            hdr,
        })
    }

    /// Grab the newest frame, if the pool has one, and copy it into our texture.
    ///
    /// Returns the texture and its size, or `None` when no new frame has arrived
    /// since the last call — which is normal when the screen is static, because
    /// WGC only produces a frame when something changed.
    pub fn next(
        &mut self,
        gpu: &GpuDevice,
    ) -> Result<Option<(ID3D11Texture2D, u32, u32)>, GpuError> {
        let frame = match self.pool.TryGetNextFrame() {
            Ok(frame) => frame,
            // No frame is not an error; the desktop has not changed.
            Err(_) => return Ok(None),
        };

        let surface = frame
            .Surface()
            .map_err(|error| GpuError::Create(format!("frame surface: {error}")))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|error| GpuError::Create(format!("IDirect3DDxgiInterfaceAccess: {error}")))?;
        // SAFETY: WinRT exposes the DXGI interface through this documented accessor.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|error| GpuError::Create(format!("frame texture: {error}")))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: reading the descriptor of a live texture.
        unsafe { texture.GetDesc(&mut desc) };

        if desc.Width != self.width || desc.Height != self.height {
            // The display was resized; the pool is now the wrong size.
            return Err(GpuError::Resized(desc.Width, desc.Height));
        }

        self.ensure_target(gpu, &desc)?;
        let target = self
            .target
            .as_ref()
            .ok_or_else(|| GpuError::Create("no capture target texture".into()))?;

        // SAFETY: same device, same size, same format.
        unsafe { gpu.context.CopyResource(target, &texture) };

        Ok(Some((target.clone(), self.width, self.height)))
    }

    fn ensure_target(
        &mut self,
        gpu: &GpuDevice,
        source: &D3D11_TEXTURE2D_DESC,
    ) -> Result<(), GpuError> {
        let compatible = self
            .target
            .as_ref()
            .map(|existing| {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: reading a live texture.
                unsafe { existing.GetDesc(&mut desc) };
                desc.Width == source.Width
                    && desc.Height == source.Height
                    && desc.Format == source.Format
            })
            .unwrap_or(false);

        if compatible {
            return Ok(());
        }

        let desc = D3D11_TEXTURE2D_DESC {
            Width: source.Width,
            Height: source.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: source.Format,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            // DEFAULT + SHADER_RESOURCE is the whole point: a GPU-resident texture
            // we can bind as an SRV and that never touches system memory.
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };

        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: descriptor is fully initialised.
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(|error| GpuError::Create(format!("capture target texture: {error}")))?;
        let texture =
            texture.ok_or_else(|| GpuError::Create("no capture target texture".into()))?;

        self.target = Some(texture);
        self.width = source.Width;
        self.height = source.Height;
        self.format = source.Format;
        Ok(())
    }

    /// Recreate the pool after the display resolution changed.
    pub fn resize(&mut self, gpu: &GpuDevice) -> Result<(), GpuError> {
        let size = self
            .item
            .Size()
            .map_err(|error| GpuError::Create(format!("capture item size: {error}")))?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(GpuError::Create("the capture item became empty".into()));
        }

        let pixel_format = if self.hdr {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };

        let _ = self.session.Close();
        self.pool
            .Recreate(&gpu.winrt_device, pixel_format, 2, size)
            .map_err(|error| GpuError::Create(format!("frame pool Recreate: {error}")))?;

        self.width = size.Width as u32;
        self.height = size.Height as u32;
        self.target = None;
        tracing::info!(
            width = self.width,
            height = self.height,
            "capture recreated after a resize"
        );
        Ok(())
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        // Both calls are best-effort: the objects are about to be released anyway.
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
