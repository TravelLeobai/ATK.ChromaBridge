//! The D3D11 device the capture and aggregation share.
//!
//! One device, one immediate context. Windows Graphics Capture hands us textures
//! created by *our* device, so no cross-device copy is needed — but only if the
//! device was created with `BGRA_SUPPORT` and belongs to the adapter the display
//! is attached to, which is why the hardware adapter is tried first.

use super::GpuError;
use windows::core::Interface;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_DEBUG, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;

pub struct GpuDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// The WinRT projection of the same device, which WGC insists on.
    pub winrt_device: IDirect3DDevice,
}

impl GpuDevice {
    pub fn new() -> Result<Self, GpuError> {
        // 11.0 is enough for compute shaders and structured buffers. Asking for
        // 11.1 first keeps the newer feature level on hardware that has it
        // without failing outright on hardware that does not.
        // Real levels only: a zeroed entry makes D3D11CreateDevice return
        // E_INVALIDARG, which reads like a driver problem but is our fault.
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
        ];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let mut level = D3D_FEATURE_LEVEL_11_0;

        let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        if cfg!(debug_assertions) {
            // Only when the debug layer is actually installed; see the retry below.
            flags |= D3D11_CREATE_DEVICE_DEBUG;
        }

        // SAFETY: all out-parameters are valid and the adapter is the default.
        let created = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut level),
                Some(&mut context),
            )
        };

        let created = match created {
            Ok(()) => Ok(()),
            // The debug layer is a developer-machine luxury; drop it and retry
            // rather than refusing to capture at all.
            Err(_) if flags.0 & D3D11_CREATE_DEVICE_DEBUG.0 != 0 => unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    Some(&mut level),
                    Some(&mut context),
                )
            },
            Err(error) => Err(error),
        };

        created.map_err(|error| GpuError::Create(format!("D3D11CreateDevice: {error}")))?;

        let device = device.ok_or_else(|| GpuError::Create("no D3D11 device".into()))?;
        let context = context.ok_or_else(|| GpuError::Create("no immediate context".into()))?;

        let dxgi: IDXGIDevice = device
            .cast()
            .map_err(|error| GpuError::Create(format!("IDXGIDevice: {error}")))?;

        let winrt_device = create_winrt_device(&dxgi)?;

        tracing::info!(?level, "D3D11 device ready");
        Ok(Self {
            device,
            context,
            winrt_device,
        })
    }

    /// True when the device is gone and everything built on it must be rebuilt.
    ///
    /// Checked with the documented device-removed reason rather than by catching
    /// a failure somewhere downstream.
    pub fn is_lost(&self) -> bool {
        // SAFETY: reading a device property.
        let reason = unsafe { self.device.GetDeviceRemovedReason() };
        match reason {
            Ok(()) => false,
            Err(error) => {
                tracing::warn!(%error, "the D3D11 device was lost");
                true
            }
        }
    }
}

fn create_winrt_device(dxgi: &IDXGIDevice) -> Result<IDirect3DDevice, GpuError> {
    // SAFETY: `dxgi` is a live DXGI device owned by us.
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(dxgi) }.map_err(|error| {
        GpuError::Create(format!("CreateDirect3D11DeviceFromDXGIDevice: {error}"))
    })?;

    // The marshalling is done by WinRT itself: the returned IInspectable is the
    // same device projected into WinRT, so no pointer is reinterpreted by hand.
    inspectable.cast().map_err(|error: windows::core::Error| {
        GpuError::Create(format!("IDirect3DDevice: {error}"))
    })
}
