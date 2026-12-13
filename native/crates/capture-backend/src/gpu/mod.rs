//! The real screen sampler: Windows Graphics Capture feeding a D3D11 compute
//! pass that returns one colour per region.
//!
//! Versions: this crate depends on exactly one `windows` version, the same one
//! the rest of the workspace uses. `windows-capture` was considered and dropped
//! — it pins `windows ^0.62`, which would have forced either a second copy of the
//! COM bindings or unsafe pointer traffic between two ABI-incompatible
//! `ID3D11Texture2D` types. Driving WGC directly removes the question.

mod compute;
mod device;
mod wgc;

use self::compute::ColorAggregator;
use self::device::GpuDevice;
use self::wgc::CaptureSession;
use super::{CaptureError, MonitorInfo, Sampler, SamplerStatus};
use lighting_engine::{Rgb8, SampleRegion};
use std::time::Instant;
use windows::core::Interface;
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("gpu: {0}")]
    Create(String),
    #[error("shader: {0}")]
    Shader(String),
    #[error("the display was resized to {0}x{1}")]
    Resized(u32, u32),
}

/// A monitor plus the handle WGC needs.
#[derive(Clone)]
struct MonitorHandle {
    info: MonitorInfo,
    handle: HMONITOR,
}

/// WinRT needs COM on the calling thread before any activation factory is
/// requested. The worker thread that owns the sampler never calls anything else
/// that would do it, so it happens here.
///
/// Idempotent: an already-initialised thread returns an error we ignore, which is
/// the documented way to say "already done".
fn ensure_winrt() {
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    // SAFETY: no arguments, no out-parameters.
    let result = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if let Err(error) = result {
        // RPC_E_CHANGED_MODE means the thread is already in a single-threaded
        // apartment; WinRT still works, it is just marshalled differently.
        tracing::debug!(%error, "RoInitialize did not take the multi-threaded path");
    }
}

pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, CaptureError> {
    Ok(enumerate_with_handles()?
        .into_iter()
        .map(|entry| entry.info)
        .collect())
}

fn enumerate_with_handles() -> Result<Vec<MonitorHandle>, CaptureError> {
    let mut collected: Vec<MonitorHandle> = Vec::new();
    let pointer = &mut collected as *mut Vec<MonitorHandle>;

    // SAFETY: the callback only pushes into the vector whose pointer we pass; that
    // vector outlives the call because EnumDisplayMonitors is synchronous.
    let ok: BOOL = unsafe {
        EnumDisplayMonitors(None, None, Some(monitor_callback), LPARAM(pointer as isize))
    };

    if !ok.as_bool() && collected.is_empty() {
        return Err(CaptureError::Unavailable(
            "EnumDisplayMonitors returned nothing".into(),
        ));
    }

    let hdr_flags = hdr_monitors().unwrap_or_default();
    for (index, entry) in collected.iter_mut().enumerate() {
        entry.info.index = index;
        entry.info.hdr = hdr_flags
            .iter()
            .find(|(handle, _)| handle == &(entry.handle.0 as isize))
            .map(|(_, hdr)| *hdr)
            .unwrap_or(false);
    }

    collected.sort_by_key(|entry| (!entry.info.primary, entry.info.index));
    for (index, entry) in collected.iter_mut().enumerate() {
        entry.info.index = index;
    }
    Ok(collected)
}

unsafe extern "system" fn monitor_callback(
    monitor: HMONITOR,
    _device: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a valid MONITORINFOEXW with its size set.
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut _ as *mut _) }.as_bool() {
        return BOOL(1);
    }

    let rect = info.monitorInfo.rcMonitor;
    let name_end = info
        .szDevice
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(info.szDevice.len());
    let name = String::from_utf16_lossy(&info.szDevice[..name_end]);

    let scale = device_scale(monitor);

    let entry = MonitorHandle {
        info: MonitorInfo {
            index: 0,
            name,
            x: rect.left,
            y: rect.top,
            width: (rect.right - rect.left).max(0) as u32,
            height: (rect.bottom - rect.top).max(0) as u32,
            scale,
            primary: info.monitorInfo.dwFlags & 1 != 0,
            hdr: false,
        },
        handle: monitor,
    };

    // SAFETY: the pointer came from enumerate_with_handles and is still alive.
    let target = unsafe { &mut *(data.0 as *mut Vec<MonitorHandle>) };
    target.push(entry);
    BOOL(1)
}

fn device_scale(monitor: HMONITOR) -> f32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    // SAFETY: valid out-pointers; failure leaves the defaults in place.
    let result = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if result.is_ok() && dpi_x > 0 {
        dpi_x as f32 / 96.0
    } else {
        1.0
    }
}

/// Which monitors are running HDR, keyed by the raw `HMONITOR` value.
fn hdr_monitors() -> Result<Vec<(isize, bool)>, ()> {
    // SAFETY: standard DXGI factory creation.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|_| ())?;
    let mut result = Vec::new();

    for adapter_index in 0.. {
        // SAFETY: index-based enumeration stops with an error at the end.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
            break;
        };
        for output_index in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                break;
            };
            // SAFETY: GetDesc returns the descriptor by value.
            let Ok(desc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            let handle = desc.Monitor.0 as isize;
            let hdr = output
                .cast::<IDXGIOutput6>()
                .map(|output6| {
                    // SAFETY: IDXGIOutput6::GetDesc1 on a Windows 10+ system
                    // returns the descriptor by value.
                    unsafe { output6.GetDesc1() }
                        .map(|desc1| desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            result.push((handle, hdr));
        }
    }
    Ok(result)
}

/// The GPU sampler.
pub struct GpuSampler {
    gpu: GpuDevice,
    aggregator: ColorAggregator,
    session: Option<CaptureSession>,
    monitors: Vec<MonitorHandle>,
    selected: usize,
    last: Vec<Rgb8>,
    /// The texture from the most recent frame, kept so a layout change can be
    /// aggregated without waiting for the screen to change something.
    last_texture: Option<(
        windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        u32,
        u32,
    )>,
    layout_dirty: bool,
    samples: u64,
    last_sample_ms: f32,
    dropped: u64,
}

impl GpuSampler {
    pub fn new(monitor: usize) -> Result<Self, CaptureError> {
        ensure_winrt();
        let monitors = enumerate_with_handles()?;
        if monitors.is_empty() {
            return Err(CaptureError::Unavailable(
                "this machine reports no displays".into(),
            ));
        }
        let selected = if monitor < monitors.len() { monitor } else { 0 };

        let gpu = GpuDevice::new().map_err(|error| CaptureError::Unavailable(error.to_string()))?;
        let aggregator = ColorAggregator::new(&gpu)
            .map_err(|error| CaptureError::Unavailable(error.to_string()))?;

        let mut sampler = Self {
            gpu,
            aggregator,
            session: None,
            monitors,
            selected,
            last: Vec::new(),
            last_texture: None,
            layout_dirty: false,
            samples: 0,
            last_sample_ms: 0.0,
            dropped: 0,
        };
        sampler.open_session()?;
        Ok(sampler)
    }

    fn open_session(&mut self) -> Result<(), CaptureError> {
        let entry = self
            .monitors
            .get(self.selected)
            .ok_or(CaptureError::NoSuchMonitor(self.selected))?;
        let session = CaptureSession::new(&self.gpu, entry.handle, entry.info.hdr)
            .map_err(|error| CaptureError::Unavailable(error.to_string()))?;
        tracing::info!(
            monitor = %entry.info.name,
            width = entry.info.width,
            height = entry.info.height,
            hdr = entry.info.hdr,
            "screen capture started"
        );
        self.session = Some(session);
        self.last_texture = None;
        self.layout_dirty = true;
        Ok(())
    }

    /// Rebuild everything after a device loss.
    fn recover(&mut self) -> Result<(), CaptureError> {
        tracing::warn!("recovering the GPU capture stack");
        self.session = None;
        self.last_texture = None;
        self.gpu =
            GpuDevice::new().map_err(|error| CaptureError::Unavailable(error.to_string()))?;
        self.aggregator = ColorAggregator::new(&self.gpu)
            .map_err(|error| CaptureError::Unavailable(error.to_string()))?;
        self.open_session()
    }

    fn monitor_info(&self) -> Option<&MonitorInfo> {
        self.monitors.get(self.selected).map(|entry| &entry.info)
    }

    /// Turn normalised regions into pixel rectangles on the capture surface.
    fn pixel_rects(
        &self,
        regions: &[SampleRegion],
        width: u32,
        height: u32,
    ) -> Vec<(u32, u32, u32, u32)> {
        regions
            .iter()
            .map(|region| {
                let x0 = (region.x.clamp(0.0, 1.0) * width as f32).floor() as u32;
                let y0 = (region.y.clamp(0.0, 1.0) * height as f32).floor() as u32;
                let x1 = ((region.x + region.w).clamp(0.0, 1.0) * width as f32).ceil() as u32;
                let y1 = ((region.y + region.h).clamp(0.0, 1.0) * height as f32).ceil() as u32;
                // A zero-width rect would divide by zero in the shader.
                (
                    x0.min(width.saturating_sub(1)),
                    y0.min(height.saturating_sub(1)),
                    x1.clamp(x0 + 1, width),
                    y1.clamp(y0 + 1, height),
                )
            })
            .collect()
    }
}

// SAFETY: the sampler owns its D3D11 device, immediate context and capture
// session outright, and it is created on, used by and dropped from the worker
// thread alone.  exists so the boxed trait object can be moved
// into that worker; no reference is ever shared across threads, and D3D11
// devices are documented as free-threaded while the immediate context is used
// by exactly one thread at a time.
unsafe impl Send for GpuSampler {}

impl Sampler for GpuSampler {
    fn sample(&mut self, regions: &[SampleRegion]) -> Result<Vec<Rgb8>, CaptureError> {
        let started = Instant::now();
        self.samples += 1;

        if self.gpu.is_lost() {
            self.recover()?;
        }

        if regions.len() != self.last.len() {
            self.last = vec![Rgb8::new(0, 0, 0); regions.len()];
            self.layout_dirty = true;
        }

        // 1. Take a frame if there is one.
        if let Some(session) = self.session.as_mut() {
            match session.next(&self.gpu) {
                Ok(Some((texture, width, height))) => {
                    self.last_texture = Some((texture, width, height));
                    self.layout_dirty = true;
                }
                Ok(None) => {}
                Err(GpuError::Resized(..)) => {
                    session
                        .resize(&self.gpu)
                        .map_err(|error| CaptureError::Lost(error.to_string()))?;
                }
                Err(error) => {
                    tracing::warn!(%error, "capture frame failed");
                    self.dropped += 1;
                }
            }
        }

        // 2. Dispatch the aggregation for this frame (or re-run it after a layout change).
        if self.layout_dirty {
            if let Some((texture, width, height)) = self.last_texture.clone() {
                let rects = self.pixel_rects(regions, width, height);
                let hdr = self.monitor_info().map(|info| info.hdr).unwrap_or(false);
                match self
                    .aggregator
                    .dispatch(&self.gpu, &texture, width, height, &rects, hdr)
                {
                    Ok(()) => self.layout_dirty = false,
                    Err(error) => {
                        tracing::warn!(%error, "compute dispatch failed");
                        self.dropped += 1;
                    }
                }
            }
        }

        // 3. Collect whatever finished, without waiting.
        match self.aggregator.take_colors(&self.gpu) {
            Ok(Some(colors)) => {
                for (index, color) in self.last.iter_mut().enumerate() {
                    let base = index * 4;
                    if base + 2 < colors.len() {
                        *color = Rgb8::new(
                            encode(colors[base]),
                            encode(colors[base + 1]),
                            encode(colors[base + 2]),
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "colour read-back failed");
                self.dropped += 1;
            }
        }

        self.last_sample_ms = started.elapsed().as_secs_f32() * 1e3;
        Ok(self.last.clone())
    }

    fn status(&mut self) -> SamplerStatus {
        let available = self.session.is_some();
        SamplerStatus {
            available,
            simulated: false,
            backend: "Windows Graphics Capture + D3D11 compute".into(),
            monitors: self
                .monitors
                .iter()
                .map(|entry| entry.info.clone())
                .collect(),
            reason: if available {
                None
            } else {
                Some("the capture session is not running".into())
            },
            last_sample_ms: self.last_sample_ms,
            samples: self.samples,
        }
    }

    fn select_monitor(&mut self, index: usize) -> Result<(), CaptureError> {
        if index >= self.monitors.len() {
            return Err(CaptureError::NoSuchMonitor(index));
        }
        if index == self.selected && self.session.is_some() {
            return Ok(());
        }
        self.selected = index;
        self.open_session()
    }

    fn is_simulated(&self) -> bool {
        false
    }
}

fn encode(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}
