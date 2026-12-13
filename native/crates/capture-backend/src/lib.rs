//! Monitor enumeration and the sampling contract.
//!
//! The contract is deliberately small: give me normalised rectangles, give me
//! their average colours. Everything expensive (one full-screen copy, a compute
//! pass, a 126-float read-back) happens behind it. Everything cheap (mapping
//! those colours onto keys) happens in front of it.

use lighting_engine::{Rgb8, SampleRegion};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("screen capture is not available: {0}")]
    Unavailable(String),
    #[error("no monitor at index {0}")]
    NoSuchMonitor(usize),
    #[error("capture lost: {0}")]
    Lost(String),
    #[error("gpu: {0}")]
    Gpu(String),
    #[error("the sampler is simulated and was asked for something it cannot do")]
    SimulatedOnly,
}

/// One attached display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    /// Desktop coordinates of the top-left corner.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Effective DPI scale, 1.0 = 96 dpi.
    pub scale: f32,
    pub primary: bool,
    /// The surface is wider than 8 bits per channel.
    pub hdr: bool,
}

impl MonitorInfo {
    pub fn label(&self) -> String {
        format!(
            "{} — {}x{} @ {:.0}%{} ({}, {})",
            self.name,
            self.width,
            self.height,
            self.scale * 100.0,
            if self.hdr { " HDR" } else { "" },
            self.x,
            self.y
        )
    }
}

/// What a sampler can do right now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SamplerStatus {
    pub available: bool,
    pub simulated: bool,
    pub backend: String,
    pub monitors: Vec<MonitorInfo>,
    /// Why it is unavailable, when it is.
    pub reason: Option<String>,
    /// Measured cost of the last sample, milliseconds.
    pub last_sample_ms: f32,
    /// Samples taken since start.
    pub samples: u64,
}

/// Sample colours from somewhere.
///
/// Implementations must not allocate per call beyond a single reusable buffer,
/// and must not read the whole surface back to the CPU.
pub trait Sampler: Send {
    /// Average colour of each region, in region order.
    ///
    /// Regions are normalised to the *selected monitor*, so a region survives a
    /// resolution change without the caller doing anything.
    fn sample(&mut self, regions: &[SampleRegion]) -> Result<Vec<Rgb8>, CaptureError>;

    fn status(&mut self) -> SamplerStatus;

    fn select_monitor(&mut self, index: usize) -> Result<(), CaptureError>;

    /// True when the colours are generated rather than observed.
    fn is_simulated(&self) -> bool;
}

/// A sampler that reports itself as unavailable.
///
/// Used when the GPU path cannot start. Distinct from [`MockSampler`] on
/// purpose: a missing capture device is a fact, and quietly substituting a
/// generated picture for a real screen would be a lie the user cannot see.
pub struct UnavailableSampler {
    reason: String,
    monitors: Vec<MonitorInfo>,
}

impl UnavailableSampler {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            monitors: Vec::new(),
        }
    }
}

impl Sampler for UnavailableSampler {
    fn sample(&mut self, _regions: &[SampleRegion]) -> Result<Vec<Rgb8>, CaptureError> {
        Err(CaptureError::Unavailable(self.reason.clone()))
    }

    fn status(&mut self) -> SamplerStatus {
        SamplerStatus {
            available: false,
            simulated: false,
            backend: "none".into(),
            monitors: self.monitors.clone(),
            reason: Some(self.reason.clone()),
            last_sample_ms: 0.0,
            samples: 0,
        }
    }

    fn select_monitor(&mut self, index: usize) -> Result<(), CaptureError> {
        Err(CaptureError::NoSuchMonitor(index))
    }

    fn is_simulated(&self) -> bool {
        false
    }
}

/// Open the best sampler this machine can offer.
///
/// Order: the real GPU sampler, then the simulator. The simulator is only used
/// when the real one cannot start, and it always says it is simulated — the
/// screen page shows the backend name verbatim.
pub fn open_default_sampler(monitor: usize) -> Box<dyn Sampler> {
    #[cfg(all(windows, feature = "gpu"))]
    {
        match gpu::GpuSampler::new(monitor) {
            Ok(sampler) => return Box::new(sampler),
            Err(error) => {
                tracing::warn!(%error, "GPU sampler unavailable, falling back to the simulator");
            }
        }
    }
    #[cfg(not(all(windows, feature = "gpu")))]
    {
        let _ = monitor;
    }
    Box::new(MockSampler::new())
}

/// Enumerate displays without starting a capture session.
pub fn monitors() -> Vec<MonitorInfo> {
    #[cfg(all(windows, feature = "gpu"))]
    {
        if let Ok(list) = gpu::enumerate_monitors() {
            if !list.is_empty() {
                return list;
            }
        }
    }
    MockSampler::new().status().monitors
}

/// The real capture path, if this build has one.
pub fn open_gpu_sampler(monitor: usize) -> Result<Box<dyn Sampler>, CaptureError> {
    #[cfg(all(windows, feature = "gpu"))]
    {
        Ok(Box::new(gpu::GpuSampler::new(monitor)?))
    }
    #[cfg(not(all(windows, feature = "gpu")))]
    {
        let _ = monitor;
        Err(CaptureError::Unavailable(
            "this build was compiled without the GPU capture feature".into(),
        ))
    }
}

#[cfg(all(windows, feature = "gpu"))]
mod gpu {
    use super::*;

    pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, CaptureError> {
        Err(CaptureError::Unavailable("not implemented yet".into()))
    }

    pub struct GpuSampler;

    impl GpuSampler {
        pub fn new(_monitor: usize) -> Result<Self, CaptureError> {
            Err(CaptureError::Unavailable("not implemented yet".into()))
        }
    }

    impl Sampler for GpuSampler {
        fn sample(&mut self, _regions: &[SampleRegion]) -> Result<Vec<Rgb8>, CaptureError> {
            Err(CaptureError::Unavailable("not implemented yet".into()))
        }

        fn status(&mut self) -> SamplerStatus {
            SamplerStatus {
                available: false,
                simulated: false,
                backend: "Windows Graphics Capture + D3D11".into(),
                monitors: Vec::new(),
                reason: Some("not implemented yet".into()),
                last_sample_ms: 0.0,
                samples: 0,
            }
        }

        fn select_monitor(&mut self, _index: usize) -> Result<(), CaptureError> {
            Err(CaptureError::Unavailable("not implemented yet".into()))
        }

        fn is_simulated(&self) -> bool {
            false
        }
    }
}

/// A sampler that animates, for machines with no capture permission, no
/// monitor, or for development without looking at a screen.
///
/// It is not a placeholder: it produces the same shape of data the real one
/// does, so the pipeline, the mapper and the preview are all exercised.
pub struct MockSampler {
    monitors: Vec<MonitorInfo>,
    selected: usize,
    tick: u32,
    samples: u64,
    last_sample_ms: f32,
}

impl Default for MockSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl MockSampler {
    pub fn new() -> Self {
        Self {
            monitors: vec![MonitorInfo {
                index: 0,
                name: "Simulated display".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale: 1.0,
                primary: true,
                hdr: false,
            }],
            selected: 0,
            tick: 0,
            samples: 0,
            last_sample_ms: 0.0,
        }
    }

    /// A deterministic field: a hue sweep across x, a vertical brightness ramp,
    /// and a slow drift so the preview visibly moves.
    fn field(x: f32, y: f32, tick: u32) -> Rgb8 {
        let phase = (tick as f32 * 0.02) % 1.0;
        let hue = (x + phase) % 1.0;
        let (r, g, b) = hue_to_rgb(hue);
        let shade = 0.35 + 0.65 * (1.0 - y);
        Rgb8::new(
            (r as f32 * shade) as u8,
            (g as f32 * shade) as u8,
            (b as f32 * shade) as u8,
        )
    }
}

fn hue_to_rgb(hue: f32) -> (u8, u8, u8) {
    let h = (hue.rem_euclid(1.0)) * 6.0;
    let sector = h.floor() as i32;
    let fraction = h - sector as f32;
    let q = (1.0 - fraction) * 255.0;
    let t = fraction * 255.0;
    match sector.rem_euclid(6) {
        0 => (255, t as u8, 0),
        1 => (q as u8, 255, 0),
        2 => (0, 255, t as u8),
        3 => (0, q as u8, 255),
        4 => (t as u8, 0, 255),
        _ => (255, 0, q as u8),
    }
}

impl Sampler for MockSampler {
    fn sample(&mut self, regions: &[SampleRegion]) -> Result<Vec<Rgb8>, CaptureError> {
        let started = std::time::Instant::now();
        self.tick = self.tick.wrapping_add(1);
        self.samples += 1;

        let colors = regions
            .iter()
            .map(|region| {
                let (u, v) = region.centre();
                MockSampler::field(u, v, self.tick)
            })
            .collect();

        self.last_sample_ms = started.elapsed().as_secs_f32() * 1e3;
        Ok(colors)
    }

    fn status(&mut self) -> SamplerStatus {
        SamplerStatus {
            available: true,
            simulated: true,
            backend: "simulated screen".into(),
            monitors: self.monitors.clone(),
            reason: None,
            last_sample_ms: self.last_sample_ms,
            samples: self.samples,
        }
    }

    fn select_monitor(&mut self, index: usize) -> Result<(), CaptureError> {
        if index < self.monitors.len() {
            self.selected = index;
            Ok(())
        } else {
            Err(CaptureError::NoSuchMonitor(index))
        }
    }

    fn is_simulated(&self) -> bool {
        true
    }
}

/// Split a wide region into horizontal bands, one per row of the board.
///
/// Used by the screen-bands dual-LED mode and by the "vertical split" preview.
pub fn vertical_bands(region: SampleRegion, count: usize) -> Vec<SampleRegion> {
    let count = count.max(1);
    (0..count)
        .map(|index| {
            let height = region.h / count as f32;
            SampleRegion::new(region.x, region.y + height * index as f32, region.w, height)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_sampler_returns_one_colour_per_region() {
        let mut sampler = MockSampler::new();
        let regions = vec![SampleRegion::FULL; 5];
        let colors = sampler.sample(&regions).unwrap();
        assert_eq!(colors.len(), 5);
    }

    #[test]
    fn mock_sampler_moves_between_frames() {
        let mut sampler = MockSampler::new();
        let region = [SampleRegion::new(0.0, 0.5, 0.1, 0.1)];
        let first = sampler.sample(&region).unwrap()[0];
        for _ in 0..10 {
            sampler.sample(&region).unwrap();
        }
        let later = sampler.sample(&region).unwrap()[0];
        assert_ne!(first, later, "the simulated field must animate");
    }

    #[test]
    fn selecting_a_missing_monitor_is_an_error() {
        let mut sampler = MockSampler::new();
        assert!(sampler.select_monitor(9).is_err());
        assert!(sampler.select_monitor(0).is_ok());
    }

    #[test]
    fn vertical_bands_cover_the_region_without_gaps() {
        let region = SampleRegion::new(0.1, 0.2, 0.4, 0.5);
        let bands = vertical_bands(region, 5);
        assert_eq!(bands.len(), 5);
        assert!((bands[0].y - 0.2).abs() < 1e-6);
        let last = bands.last().unwrap();
        assert!((last.y + last.h - 0.7).abs() < 1e-5);
        for pair in bands.windows(2) {
            assert!((pair[0].y + pair[0].h - pair[1].y).abs() < 1e-6);
        }
    }

    #[test]
    fn hue_sweep_stays_in_range() {
        for step in 0..100 {
            let (r, g, b) = hue_to_rgb(step as f32 / 100.0);
            assert!(r == 255 || g == 255 || b == 255 || r == 0 || g == 0 || b == 0);
        }
    }
}
