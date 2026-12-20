use crate::sources::{Source, SourceError, SourceOutput, SourceStatus};
use lighting_engine::{DualLedMode, Rgb8, SpatialMapping};
use parking_lot::Mutex;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

type Report = [u8; 210];
type Latest = Mutex<Option<(Instant, Result<Report, String>)>>;

fn decode(b: &Report) -> Result<SourceOutput, String> {
    if &b[..5] != b"\x08ATK1" || b[5] != 63 || b[6] > 1 || b[7] > 1 || b[8] != 0 {
        return Err("固件格式不匹配，需要 ATK1 / 63 灯".into());
    }
    let get = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let detail = format!(
        "63 灯 · 帧 {} · 更新 {} · 拒绝 {}",
        get(9),
        get(13),
        get(17)
    );
    if b[7] != 0 {
        return Err(format!("自主模式，等待动态照明 · {detail}"));
    }
    if b[6] == 0 {
        return Err(format!("等待完整帧 · {detail}"));
    }
    let per_key: Vec<_> = b[21..]
        .chunks_exact(3)
        .map(|v| Rgb8::from_array([v[0], v[1], v[2]]))
        .collect();
    Ok(SourceOutput {
        bands: Some(per_key.iter().map(|&v| (v, v)).collect()),
        per_key,
        detail,
    })
}

#[cfg(windows)]
fn connect() -> Result<atk_hid::win::HidDevice, String> {
    use atk_hid::win::{enumerate, HidDevice};
    let devices = enumerate().map_err(|e| e.to_string())?;
    let mut found = devices.iter().filter(|d| {
        (d.vendor_id, d.product_id, d.usage_page, d.usage) == (0xcafe, 0xa763, 0xff42, 1)
            && d.product.as_deref() == Some("ATK Chroma USB Bridge")
    });
    let d = found.next().ok_or("未连接 RP2040-Zero，等待 ATK1 固件")?;
    if found.next().is_some() {
        return Err("检测到多块 USB 灯阵，请只连接一块".into());
    }
    if d.feature_report_len != 210 {
        return Err("USB Feature 长度不匹配".into());
    }
    HidDevice::open(d).map_err(|e| e.to_string())
}

pub struct UsbLamp {
    latest: Arc<Latest>,
    status: SourceStatus,
}

impl UsbLamp {
    pub fn new() -> Self {
        let latest = Arc::new(Mutex::new(None));
        #[cfg(windows)]
        {
            let weak = Arc::downgrade(&latest);
            // Blocking HID reads stay off the lighting loop. A stale read stops output.
            std::thread::spawn(move || {
                let mut device = None;
                while weak.strong_count() != 0 {
                    let result = (|| {
                        if device.is_none() {
                            device = Some(connect()?)
                        }
                        let mut b = [0; 210];
                        b[0] = 8;
                        device
                            .as_mut()
                            .unwrap()
                            .read_feature(&mut b)
                            .map_err(|e| format!("USB 读取失败：{e}"))?;
                        Ok(b)
                    })();
                    let delay = if result.is_err() {
                        device = None;
                        2000
                    } else {
                        30
                    };
                    if let Some(slot) = weak.upgrade() {
                        *slot.lock() = Some((Instant::now(), result));
                    } else {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(delay));
                }
            });
        }
        Self {
            latest,
            status: SourceStatus {
                name: "RP2040-Zero USB".into(),
                kind: "usb-lamp-array".into(),
                available: false,
                simulated: false,
                reason: Some("等待 USB 快照".into()),
                detail: String::new(),
                sample_ms: 0.,
                samples: 0,
                errors: 0,
            },
        }
    }
}
impl Source for UsbLamp {
    fn name(&self) -> &str {
        &self.status.name
    }
    fn status(&self) -> SourceStatus {
        self.status.clone()
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn sample(
        &mut self,
        model: &device_models::DeviceModel,
        _: &SpatialMapping,
        _: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        let start = Instant::now();
        self.status.samples += 1;
        let result = match self.latest.lock().as_ref() {
            _ if model.keys.len() != 63 => Err("需要 63 键设备模型".into()),
            None => Err("等待 USB 快照".into()),
            Some((_, Err(e))) => Err(e.clone()),
            Some((at, Ok(_)))
                if now.saturating_duration_since(*at) > Duration::from_millis(250) =>
            {
                Err("USB 快照超时，已暂停输出".into())
            }
            Some((_, Ok(b))) => decode(b),
        };
        self.status.sample_ms = start.elapsed().as_secs_f32() * 1000.;
        self.status.available = result.is_ok();
        self.status.detail = result
            .as_ref()
            .map(|o| o.detail.clone())
            .unwrap_or_default();
        self.status.reason = result.as_ref().err().cloned();
        if result.is_err() {
            self.status.errors += 1
        }
        result.map_err(SourceError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_contract() {
        let mut b = [0; 210];
        b[..7].copy_from_slice(b"\x08ATK1\x3f\x01");
        b[9] = 42;
        for i in 0..63 {
            b[21 + 3 * i..24 + 3 * i].copy_from_slice(&[i as u8, 24, 49]);
        }
        let o = decode(&b).unwrap();
        assert!(o.detail.contains("42"));
        for (i, (a, c)) in o.bands.unwrap().into_iter().enumerate() {
            assert_eq!(a, Rgb8::from_array([i as u8, 24, 49]));
            assert_eq!(a, c);
        }
        for (idx, bad) in [(0, 7), (1, 0), (5, 62), (6, 0), (7, 1), (8, 1)] {
            let mut wrong = b;
            wrong[idx] = bad;
            assert!(decode(&wrong).is_err());
        }
        // Unchanged sequence (42) still decodes cleanly for static colour holds.
        assert_eq!(decode(&b).unwrap().per_key[1], Rgb8::from_array([1, 24, 49]));
    }
}
