//! ATK.ChromaBridge foreground UI, rewritten with rust-reactor (`windows-reactor`).
//!
//! Layout and behaviour follow the C# WinUI app: a `NavigationView` with the
//! seven pages plus Settings, the tray panel, and the same pipe client, state
//! derivations and local confirmations. The host (`atkbridge-host`) still owns
//! the lighting loop and the tray icon; tray clicks arrive through two session
//! events (`tray.rs`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod client;
mod settings;
mod shell;
mod state;
mod tray;
mod winclose;

use bridge_core::ipc::Request;
use client::DeviceRow;
use serde_json::{json, Value};
use state::{LogRow, Tone, UiState, UNKNOWN};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use windows_reactor::*;

static EVENTS: OnceLock<tray::Events> = OnceLock::new();
static LOGS_WANTED: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Application root
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StartScreen {
    Main,
    Flyout,
}

#[derive(Clone, PartialEq, Debug)]
enum AppMessage {
    ShowMain,
    ShowFlyout,
    Exit,
}

struct BridgeApp;

impl Application for BridgeApp {
    type Input = StartScreen;
    type Message = AppMessage;

    fn create(input: &StartScreen, context: &ApplicationContext<Self>) -> Self {
        match input {
            StartScreen::Main => context.show_window("main"),
            StartScreen::Flyout => context.show_window("flyout"),
        }
        Self
    }

    fn update(&mut self, message: AppMessage, context: &ApplicationContext<Self>) {
        match message {
            AppMessage::ShowMain => context.show_window("main"),
            AppMessage::ShowFlyout => context.show_window("flyout"),
            AppMessage::Exit => context.exit(),
        }
    }

    fn view(&self, _: &StartScreen, context: &ApplicationViewContext<Self>) -> ApplicationView {
        let app: Callback<AppMessage> = context.callback(|message| message);
        ApplicationView::new()
            .window::<MainWindow>("main", MainInput { app: app.clone() })
            .window::<TrayPanel>("flyout", TrayInput { app })
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn now_hms() -> String {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }
    let mut time = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    // SAFETY: SYSTEMTIME is a plain out-struct.
    unsafe { GetLocalTime(&mut time) };
    format!("{:02}:{:02}:{:02}", time.hour, time.minute, time.second)
}

fn row(label: &str, value: &str) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(24.0)
        .children((
            TextBlock::new().text(label).opacity(0.6).width(170.0),
            TextBlock::new().text(value),
        ))
        .into()
}

fn card_body(title: &str, body: impl Into<View>) -> View {
    Border::new()
        .corner_radius(8.0)
        .padding(16.0)
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .content(
            StackPanel::new().spacing(8.0).children((
                TextBlock::new().text(title).font_size(18.0),
                body.into(),
            )),
        )
        .into()
}

fn page_title(title: &str) -> View {
    TextBlock::new().text(title).font_size(28.0).into()
}

fn tone_color(tone: Tone) -> Color {
    match tone {
        Tone::Ok => Color::rgb(0x6c, 0xc0, 0x4a),
        Tone::Warn => Color::rgb(0xe0, 0xa0, 0x30),
        Tone::Bad => Color::rgb(0xd0,
            0x40, 0x40),
        Tone::Info => Color::rgb(0x99, 0x99, 0x99),
        Tone::Unknown => Color::rgb(0x80, 0x80, 0x80),
    }
}

fn glyph_for(tone: Tone) -> &'static str {
    match tone {
        Tone::Ok => "\u{2713}",
        Tone::Warn => "\u{26A0}",
        Tone::Bad => "\u{2717}",
        Tone::Info => "i",
        Tone::Unknown => "?",
    }
}

/// One status tile: title, glyph+value, detail, tone (the C# `StatusCard`).
fn status_tile(title: &str, value: &str, detail: &str, tone: Tone) -> View {
    Border::new()
        .corner_radius(8.0)
        .padding(16.0)
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .width(420.0)
        .child_or_content(
            StackPanel::new().spacing(6.0).children((
                TextBlock::new().text(title).font_size(12.0).opacity(0.7),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        TextBlock::new()
                            .text(glyph_for(tone))
                            .foreground(Brush::Solid(tone_color(tone))),
                        TextBlock::new().text(value).font_size(18.0).width(330.0),
                    )),
                TextBlock::new().text(detail).font_size(12.0).opacity(0.7).width(380.0),
            )),
        )
        .into()
}

trait BorderExt {
    fn child_or_content(self, content: impl Into<View>) -> Self;
}

impl BorderExt for Border {
    fn child_or_content(self, content: impl Into<View>) -> Self {
        self.content(content)
    }
}

fn slider_row(
    label: &str,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    readout: String,
    on_change: Callback<f64>,
) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(16.0)
        .children((
            TextBlock::new().text(label).width(150.0),
            Slider::new()
                .minimum(min)
                .maximum(max)
                .step_frequency(step)
                .value(value)
                .width(520.0)
                .on_value_changed(on_change),
            TextBlock::new().text(readout).width(56.0),
        ))
        .into()
}

fn button_row(buttons: Vec<View>) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children(buttons)
        .into()
}

// ---------------------------------------------------------------------------
// Small edit-state holders (the C# page fields)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LightingEdit {
    doc: Option<Value>,
    source: Option<usize>,
    fps: Option<usize>,
    dual: Option<usize>,
    brightness: f64,
    saturation: f64,
    gamma: f64,
    dark_boost: f64,
    smoothing: f64,
    output_gain: f64,
    lower_gain: f64,
    black_floor: f64,
    denoise: f64,
    budget: f64,
    enabled: bool,
    dirty: bool,
}

impl Default for LightingEdit {
    fn default() -> Self {
        Self {
            doc: None,
            source: None,
            fps: None,
            dual: None,
            brightness: 1.0,
            saturation: 1.0,
            gamma: 1.0,
            dark_boost: 0.0,
            smoothing: 0.0,
            output_gain: 1.0,
            lower_gain: 1.0,
            black_floor: 0.0,
            denoise: 0.0,
            budget: 24.0,
            enabled: true,
            dirty: false,
        }
    }
}

#[derive(Clone)]
struct ScreenEdit {
    doc: Option<Value>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    margin: f64,
}

impl Default for ScreenEdit {
    fn default() -> Self {
        Self {
            doc: None,
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            margin: 0.02,
        }
    }
}

#[derive(Clone)]
struct SettingsEdit {
    doc: Option<Value>,
    launch_at_login: bool,
    close_to_tray: bool,
    release_on_exit: bool,
    auto_reconnect: bool,
    experimental: bool,
    log_level: Option<usize>,
}

impl Default for SettingsEdit {
    fn default() -> Self {
        Self {
            doc: None,
            launch_at_login: false,
            close_to_tray: true,
            release_on_exit: true,
            auto_reconnect: true,
            experimental: false,
            log_level: Some(2),
        }
    }
}

const SOURCE_LABELS: [&str; 9] = [
    "RP2040-Zero · USB 灯阵（63 灯 · 推荐免驱）",
    "LampArray 本机驱动（GET_FRAME，需测试签名/虚拟机）",
    "LampArray 模拟驱动（无驱动软件测试）",
    "回放录制的帧文件（JSON）",
    "Razer Chroma（读取 Chroma 共享内存）",
    "屏幕感应（本地采集）",
    "静态颜色",
    "测试图案",
    "关闭（保持键盘原有效果）",
];
const SOURCE_KINDS: [&str; 9] = ["usb-lamp-array", "lamp-array", "lamp-array-mock", "replay", "chroma", "screen", "static", "test-pattern", "off"];
const FPS_LABELS: [&str; 4] = ["15 FPS", "30 FPS", "60 FPS", "120 FPS"];
const FPS_KINDS: [&str; 4] = ["fps15", "fps30", "fps60", "fps120"];
const DUAL_LABELS: [&str; 4] = [
    "上下同色",
    "上下分割（按键内）",
    "上下跟随屏幕条带",
    "下灯位作暗色点缀",
];
const DUAL_KINDS: [&str; 4] = ["same-color", "vertical-split", "screen-bands", "accent"];
const LOG_LEVEL_LABELS: [&str; 5] = ["Error", "Warn", "Info", "Debug", "Trace"];
const LOG_LEVEL_KINDS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];
const LOG_FILTER_LABELS: [&str; 4] = ["All", "Info and above", "Warn and above", "Error only"];
const TOPOLOGY_LABELS: [&str; 2] = [
    "63 键标准 / 63-key standard",
    "126 LED 实验 / 126-LED dual (experimental)",
];
const TOPOLOGY_KINDS: [&str; 2] = ["keyboard63", "dual-led-126"];
const HA_ZONE_LABELS: [&str; 4] = ["整板平均色", "键盘左区", "键盘中区", "键盘右区"];
const HA_ZONE_KINDS: [&str; 4] = ["avg", "left", "center", "right"];

#[derive(Clone)]
struct HaEdit {
    doc: Option<Value>,
    enabled: bool,
    host: String,
    port: String,
    token: String,
    entities: Vec<String>,
    discovered: Vec<bridge_core::ha_sink::HaLightEntity>,
    min_interval_ms: f64,
    delta_threshold: f64,
    turn_off_on_black: bool,
    auto_brightness: bool,
    zone: Option<usize>,
    brightness: f64,
    saturation: f64,
    output_gain: f64,
    black_floor: f64,
    denoise: f64,
    filter_area: Option<usize>,
    filter_source: Option<usize>,
}

impl Default for HaEdit {
    fn default() -> Self {
        Self {
            doc: None,
            enabled: false,
            host: "http://homeassistant.local".into(),
            port: "8123".into(),
            token: String::new(),
            entities: Vec::new(),
            discovered: Vec::new(),
            min_interval_ms: 200.0,
            delta_threshold: 6.0,
            turn_off_on_black: false,
            auto_brightness: false,
            zone: Some(0),
            brightness: 1.0,
            saturation: 1.0,
            output_gain: 1.0,
            black_floor: 0.0,
            denoise: 0.0,
            filter_area: Some(0),
            filter_source: Some(0),
        }
    }
}

fn ha_split_url(raw: &str) -> (String, String) {
    let trimmed = raw.trim().trim_end_matches('/');
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
        ("http://", r)
    } else if let Some(r) = trimmed.strip_prefix("ws://") {
        ("http://", r)
    } else {
        ("http://", trimmed)
    };
    let host_port = rest.split('/').next().unwrap_or(rest);
    if let Some((h, p)) = host_port.rsplit_once(':') {
        (format!("{scheme}{h}"), p.to_string())
    } else {
        (format!("{scheme}{host_port}"), "8123".into())
    }
}

fn ha_build_url(host: &str, port: &str) -> String {
    let h = host.trim().trim_end_matches('/');
    let p = port.trim();
    let base = if h.starts_with("http://") || h.starts_with("ws://") {
        h.to_string()
    } else {
        format!("http://{h}")
    };
    if p.is_empty() {
        base
    } else {
        format!("{base}:{p}")
    }
}

fn index_of<const N: usize>(kinds: &[&str; N], value: Option<&str>) -> Option<usize> {
    let value = value?;
    kinds.iter().position(|kind| *kind == value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Device,
    Lighting,
    Ha,
    Chroma,
    Screen,
    Logs,
    Diagnostics,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    Pause,
    Release,
    Scan,
    SelectDevice,
    RefreshDevice,
    ApplySettings,
    Autostart,
    Diagnostics,
    LogPath,
    MockDisconnect,
    SetVirtualDevice,
    SetTopology,
    Shutdown,
    Reconnect,
    AutoDevice,
    VerifyDevice,
    StartBoundedTest,
    StopBoundedTest,
    FlashRp2040,
    ExportSettings,
    ImportSettings,
    HaFetchLights,
}

// ---------------------------------------------------------------------------
// Main window
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct MainInput {
    app: Callback<AppMessage>,
}

#[derive(Clone)]
enum MainMessage {
    TraySignal(tray::Signal),
    StatusPolled(Value),
    ChromaPolled(Value),
    LogsPolled(Value),
    Navigate(Option<String>),
    HelloFetched(Option<String>),
    CloseHookInstalled,
    MockDisconnect,
    Refresh,
    RefreshChroma,
    TogglePause,
    Release,
    VerifyDevice,
    StartBoundedTestEsc,
    StartBoundedTestContrast,
    StopBoundedTest,
    FlashRp2040,
    ExportSettings,
    ImportSettings,
    // Home Assistant Mi Home page edits
    HaEnabled(bool),
    HaHost(String),
    HaPort(String),
    HaToken(String),
    HaInterval(f64),
    HaDelta(f64),
    HaTurnOffOnBlack(bool),
    HaAutoBrightness(bool),
    HaZone(Option<usize>),
    HaBrightness(f64),
    HaSaturation(f64),
    HaOutputGain(f64),
    HaBlackFloor(f64),
    HaDenoise(f64),
    HaPreset(u64),
    HaToggleEntity(String, bool),
    HaBatchEntities(Vec<String>, bool, String),
    HaFilterArea(Option<usize>),
    HaFilterSource(Option<usize>),
    HaOneClickConnect,
    HaApply,
    // Onboarding wizard
    OnboardingStart,
    OnboardingNext,
    OnboardingPrev,
    OnboardingFinish,
    OnboardingUseRp2040,
    Scan,
    UseDevice(usize),
    RefreshDevice,
    ExportDeviceDefinition,
    DevicesScanned(Result<Vec<DeviceRow>, String>),
    // settings document loading (shared by Lighting, Screen, Settings pages)
    SettingsLoaded(Result<Value, String>),
    LoadSettings,
    // Lighting page edits
    LightSource(Option<usize>),
    LightFps(Option<usize>),
    LightDual(Option<usize>),
    LightBrightness(f64),
    LightSaturation(f64),
    LightGamma(f64),
    LightDarkBoost(f64),
    LightSmoothing(f64),
    LightOutputGain(f64),
    LightLowerGain(f64),
    LightBlackFloor(f64),
    LightDenoise(f64),
    LightBudget(f64),
    LightEnabled(bool),
    LightApply,
    // Screen page edits
    ScreenX(f64),
    ScreenY(f64),
    ScreenW(f64),
    ScreenH(f64),
    ScreenMargin(f64),
    ScreenApply,
    ScreenReset,
    // Settings page edits
    SetLaunchAtLogin(bool),
    SetCloseToTray(bool),
    SetReleaseOnExit(bool),
    SetAutoReconnect(bool),
    SetExperimental(bool),
    SetLogLevel(Option<usize>),
    SettingsReset,
    SettingsResetConfirm(bool),
    // Chroma page
    OpenDynamicLighting,
    OpenChromaApp,
    VirtualToggle(bool),
    TopologyPick(Option<usize>),
    TopologyConfirm,
    TopologyCancel,
    // Logs page
    LogLevelFilter(Option<usize>),
    LogFollow(bool),
    OpenLogFolder,
    ExportLogs,
    // Diagnostics page
    CopyActivity,
    // task completion
    TaskDone(Task, Result<Value, String>),
    Notice(Option<Result<String, String>>),
}

struct MainWindow {
    app: Callback<AppMessage>,
    page: Page,
    ui: UiState,
    activity: Vec<String>,
    notice: Option<(Severity, String)>,
    devices: Vec<DeviceRow>,
    device_note: String,
    export_note: String,
    action_note: String,
    light: LightingEdit,
    ha: HaEdit,
    screen: ScreenEdit,
    set: SettingsEdit,
    onboarding_open: bool,
    onboarding_step: usize,
    onboarding_done: bool,
    pending_topology: Option<usize>,
    logs: Vec<LogRow>,
    log_filter: usize,
    log_follow: bool,
    diag_text: String,
    close_hook_installed: bool,
    close_hook_pending: bool,
    auto_hardware_checked: bool,
}

impl MainWindow {
    fn add_activity(&mut self, line: &str) {
        self.activity.insert(0, format!("{}  {}", now_hms(), line));
        if self.activity.len() > 200 {
            self.activity.truncate(200);
        }
    }

    fn show(&mut self, severity: Severity, message: impl Into<String>) {
        self.notice = Some((severity, message.into()));
    }

    fn arm_page_wants(&self) {
        LOGS_WANTED.store(self.page == Page::Logs, Ordering::Relaxed);
    }
}

impl Component for MainWindow {
    type Input = MainInput;
    type Message = MainMessage;

    fn create(input: &MainInput, context: &ComponentContext<Self>) -> Self {
        start_main_pollers(context);
        context.spawn_background(|_| {
            let value = client::call_value(&json!({ "op": "hello", "client": "atkbridge-ui", "version": 1 }));
            let version = value.ok().and_then(|value| {
                value
                    .get("host_version")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            });
            MainMessage::HelloFetched(version)
        });
        context.spawn_background(|_| {
            let value = client::call_value(&json!({ "op": "settings" }));
            MainMessage::SettingsLoaded(
                value.and_then(|v| {
                    let s = v
                        .get("json")
                        .and_then(|j| j.as_str())
                        .ok_or_else(|| "missing settings json".to_string())?;
                    serde_json::from_str::<Value>(s).map_err(|e| e.to_string())
                }),
            )
        });
        let mut window = Self {
            app: input.app.clone(),
            page: Page::Overview,
            ui: UiState::new(),
            activity: Vec::new(),
            notice: None,
            devices: Vec::new(),
            device_note: String::new(),
            export_note: String::new(),
            action_note: String::new(),
            light: LightingEdit::default(),
            ha: HaEdit::default(),
            screen: ScreenEdit::default(),
            set: SettingsEdit::default(),
            onboarding_open: false,
            onboarding_step: 0,
            onboarding_done: true,
            pending_topology: None,
            logs: Vec::new(),
            log_filter: 0,
            log_follow: true,
            diag_text: String::new(),
            close_hook_installed: false,
            close_hook_pending: false,
            auto_hardware_checked: false,
        };
        window.arm_page_wants();
        window.add_activity("UI 启动（rust-reactor）");
        window
    }

    fn update(&mut self, message: MainMessage, context: &ComponentContext<Self>) {
        if !self.close_hook_installed && !self.close_hook_pending {
            if context.run_window(|handle| {
                winclose::install(handle.as_raw());
                MainMessage::CloseHookInstalled
            }) {
                self.close_hook_pending = true;
            }
        }
        match message {
            MainMessage::CloseHookInstalled => {
                self.close_hook_installed = true;
                self.close_hook_pending = false;
            }
            MainMessage::TraySignal(signal) => match signal {
                tray::Signal::ShowMain => self.app.call(AppMessage::ShowMain),
                tray::Signal::ShowFlyout => self.app.call(AppMessage::ShowFlyout),
            },
            MainMessage::StatusPolled(value) => {
                self.ui.apply_status(value);
                if self.ui.host_reachable && !self.auto_hardware_checked {
                    self.auto_hardware_checked = true;
                    if self.ui.simulated_device {
                        context.spawn_background(|_| {
                            MainMessage::TaskDone(Task::AutoDevice, auto_select_hardware())
                        });
                    }
                }
                self.ui.chroma_ticks += 1;
                if self.ui.chroma_ticks >= 5 {
                    self.ui.chroma_ticks = 0;
                    context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                }
            }
            MainMessage::ChromaPolled(value) => self.ui.apply_chroma_value(value),
            MainMessage::LogsPolled(value) => match client::logs_from_value(value) {
                Ok((rows, _next)) => self.logs = rows,
                Err(_) => {}
            },
            MainMessage::Navigate(tag) => {
                if let Some(tag) = tag {
                    self.page = match tag.as_str() {
                        "device" => Page::Device,
                        "lighting" => Page::Lighting,
                        "ha" => Page::Ha,
                        "chroma" => Page::Chroma,
                        "screen" => Page::Screen,
                        "logs" => Page::Logs,
                        "diagnostics" => Page::Diagnostics,
                        "settings" => Page::Settings,
                        _ => Page::Overview,
                    };
                    self.arm_page_wants();
                    if matches!(self.page, Page::Lighting | Page::Ha | Page::Screen | Page::Settings) {
                        context.spawn_background(|_| MainMessage::LoadSettings);
                    }
                    if self.page == Page::Chroma {
                        context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                    }
                    if self.page == Page::Diagnostics {
                        context.spawn_background(|_| MainMessage::Refresh);
                    }
                }
            }
            MainMessage::HelloFetched(version) => {
                if let Some(version) = version {
                    self.ui.host_version = version;
                }
            }
            MainMessage::Refresh => {
                context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
            }
            MainMessage::RefreshChroma => {
                context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
            }
            MainMessage::TogglePause => {
                let paused = !self.ui.paused;
                task(
                    context,
                    Task::Pause,
                    json!({ "op": "set-paused", "paused": paused }),
                );
            }
            MainMessage::Release => task(context, Task::Release, json!({ "op": "release" })),
            MainMessage::VerifyDevice => {
                task(context, Task::VerifyDevice, json!({ "op": "verify-device" }))
            }
            MainMessage::StartBoundedTestEsc => task(
                context,
                Task::StartBoundedTest,
                json!({ "op": "start-bounded-test", "mode": "esc", "duration_ms": 5000 }),
            ),
            MainMessage::StartBoundedTestContrast => task(
                context,
                Task::StartBoundedTest,
                json!({ "op": "start-bounded-test", "mode": "contrast", "duration_ms": 5000 }),
            ),
            MainMessage::StopBoundedTest => task(
                context,
                Task::StopBoundedTest,
                json!({ "op": "stop-bounded-test" }),
            ),
            MainMessage::FlashRp2040 => task(
                context,
                Task::FlashRp2040,
                json!({ "op": "flash-rp2040", "uf2_path": null }),
            ),
            MainMessage::ExportSettings => {
                context.spawn_background(|_| {
                    let result = (|| -> Result<String, String> {
                        let value = client::call_value(&json!({ "op": "settings" }))?;
                        let text = value
                            .get("json")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| "后台未返回设置内容".to_string())?;
                        let parsed: Value = serde_json::from_str(text)
                            .map_err(|e| format!("设置 JSON 格式无效: {e}"))?;
                        let pretty = serde_json::to_string_pretty(&parsed)
                            .map_err(|e| format!("序列化失败: {e}"))?;
                        let path = settings_backup_path();
                        if let Some(parent) = path.parent() {
                            std::fs::create_dir_all(parent)
                                .map_err(|e| format!("无法创建目录: {e}"))?;
                        }
                        std::fs::write(&path, pretty)
                            .map_err(|e| format!("写入失败: {e}"))?;
                        Ok(path.display().to_string())
                    })();
                    MainMessage::TaskDone(Task::ExportSettings, result.map(Value::String))
                });
            }
            MainMessage::ImportSettings => {
                context.spawn_background(|_| {
                    let result = (|| -> Result<String, String> {
                        let path = settings_backup_path();
                        let text = std::fs::read_to_string(&path)
                            .map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
                        let _: Value = serde_json::from_str(&text)
                            .map_err(|e| format!("导入文件不是有效 JSON: {e}"))?;
                        let resp = client::call_value(&json!({
                            "op": "apply-settings",
                            "settings": text
                        }))?;
                        client::ok_or_error(resp)?;
                        Ok(path.display().to_string())
                    })();
                    MainMessage::TaskDone(Task::ImportSettings, result.map(Value::String))
                });
            }
            MainMessage::Scan => task(context, Task::Scan, json!({ "op": "scan" })),
            MainMessage::UseDevice(index) => {
                if let Some(device) = self.devices.get(index).cloned() {
                    task(
                        context,
                        Task::SelectDevice,
                        json!({
                            "op": "select-device",
                            "backend": device.backend,
                            "model_id": device.model_id,
                            "hid_path": device.hid_path,
                        }),
                    );
                }
            }
            MainMessage::RefreshDevice => task(
                context,
                Task::RefreshDevice,
                json!({ "op": "refresh-device-status" }),
            ),
            MainMessage::ExportDeviceDefinition => {
                context.spawn_background(|_| {
                    let result = client::call_value(&json!({ "op": "diagnostics" }))
                        .and_then(client::diagnostics_from_value);
                    MainMessage::TaskDone(Task::Diagnostics, result.map(Value::String))
                });
            }
            MainMessage::DevicesScanned(result) => match result {
                Ok(devices) => {
                    let count = devices.len();
                    self.devices = devices;
                    if count == 0 {
                        self.show(
                            Severity::Warning,
                            "没有找到匹配的设备。请确认键盘已连接，且 ATK HUB 没有占用配置集合。",
                        );
                    } else {
                        self.show(Severity::Info, format!("找到 {count} 项。"));
                    }
                    self.add_activity(&format!("扫描到 {count} 个设备条目"));
                }
                Err(message) => self.show(Severity::Error, message),
            },
            MainMessage::LoadSettings => {
                context.spawn_background(|_| {
                    let json_text = client::call_value(&json!({ "op": "settings" }))
                        .and_then(client::settings_json_from_value);
                    let parsed = json_text.and_then(|text| {
                        serde_json::from_str::<Value>(&text)
                            .map_err(|error| format!("设置解析失败：{error}"))
                    });
                    MainMessage::SettingsLoaded(parsed)
                });
            }
            MainMessage::SettingsLoaded(result) => match result {
                Err(message) => self.show(Severity::Error, message),
                Ok(document) => match self.page {
                    Page::Lighting => {
                        let source = settings::get_string(&document, "source.kind")
                            .and_then(|v| index_of(&SOURCE_KINDS, Some(v.as_str())));
                        let fps = settings::get_string(&document, "lighting.target_fps")
                            .and_then(|v| index_of(&FPS_KINDS, Some(v.as_str())));
                        let dual = settings::get_string(&document, "lighting.dual_led")
                            .and_then(|v| index_of(&DUAL_KINDS, Some(v.as_str())));
                        self.light = LightingEdit {
                            doc: Some(document),
                            source,
                            fps,
                            dual,
                            brightness: settings::get_number(
                                self.light_doc(),
                                "lighting.color.brightness",
                            )
                            .unwrap_or(1.0),
                            saturation: 1.0,
                            gamma: 1.0,
                            dark_boost: 0.0,
                            smoothing: 0.0,
                            output_gain: 1.0,
                            lower_gain: 1.0,
                            black_floor: 0.0,
                            denoise: 0.0,
                            budget: 24.0,
                            enabled: true,
                            dirty: false,
                        };
                        if let Some(doc) = &self.light.doc {
                            self.light.brightness =
                                settings::get_number(doc, "lighting.color.brightness").unwrap_or(1.0);
                            self.light.saturation =
                                settings::get_number(doc, "lighting.color.saturation").unwrap_or(1.0);
                            self.light.gamma =
                                settings::get_number(doc, "lighting.color.gamma").unwrap_or(1.0);
                            self.light.dark_boost =
                                settings::get_number(doc, "lighting.color.dark_boost").unwrap_or(0.0);
                            self.light.smoothing =
                                settings::get_number(doc, "lighting.color.smoothing").unwrap_or(0.0);
                            self.light.output_gain =
                                settings::get_number(doc, "lighting.color.output_gain").unwrap_or(1.0);
                            self.light.lower_gain =
                                settings::get_number(doc, "lighting.color.lower_gain").unwrap_or(1.0);
                            self.light.black_floor =
                                settings::get_number(doc, "lighting.color.black_floor").unwrap_or(0.0);
                            self.light.denoise =
                                settings::get_number(doc, "lighting.color.denoise").unwrap_or(0.0);
                            self.light.budget =
                                settings::get_number(doc, "lighting.write_budget").unwrap_or(24.0);
                            self.light.enabled =
                                settings::get_bool(doc, "lighting.enabled").unwrap_or(true);
                        }
                    }
                    Page::Ha => {
                        let doc = document;
                        let url = settings::get_string(&doc, "ha.url")
                            .unwrap_or_else(|| "http://homeassistant.local:8123".into());
                        let (host, port) = ha_split_url(&url);
                        let zone = settings::get_string(&doc, "ha.zone");
                        let entities: Vec<String> = doc
                            .get("ha")
                            .and_then(|h| h.get("entities"))
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        self.ha.doc = Some(doc.clone());
                        self.ha.enabled = settings::get_bool(&doc, "ha.enabled").unwrap_or(false);
                        self.ha.host = host;
                        self.ha.port = port;
                        self.ha.token = settings::get_string(&doc, "ha.token").unwrap_or_default();
                        self.ha.entities = entities;
                        self.ha.min_interval_ms =
                            settings::get_number(&doc, "ha.min_interval_ms").unwrap_or(200.0);
                        self.ha.delta_threshold =
                            settings::get_number(&doc, "ha.delta_threshold").unwrap_or(6.0);
                        self.ha.turn_off_on_black =
                            settings::get_bool(&doc, "ha.turn_off_on_black").unwrap_or(false);
                        self.ha.auto_brightness =
                            settings::get_bool(&doc, "ha.auto_brightness").unwrap_or(false);
                        self.ha.zone = index_of(&HA_ZONE_KINDS, zone.as_deref()).or(Some(0));
                        self.ha.brightness =
                            settings::get_number(&doc, "ha.brightness").unwrap_or(1.0);
                        self.ha.saturation =
                            settings::get_number(&doc, "ha.saturation").unwrap_or(1.0);
                        self.ha.output_gain =
                            settings::get_number(&doc, "ha.output_gain").unwrap_or(1.0);
                        self.ha.black_floor =
                            settings::get_number(&doc, "ha.black_floor").unwrap_or(0.0);
                        self.ha.denoise = settings::get_number(&doc, "ha.denoise").unwrap_or(0.0);
                        if self.ha.discovered.is_empty() && !self.ha.token.trim().is_empty() {
                            let url = ha_build_url(&self.ha.host, &self.ha.port);
                            let token = self.ha.token.trim().to_string();
                            task(
                                context,
                                Task::HaFetchLights,
                                json!({ "op": "ha-fetch-lights", "url": url, "token": token }),
                            );
                        }
                    }
                    Page::Screen => {
                        let doc = document;
                        self.screen = ScreenEdit {
                            x: settings::get_number(&doc, "source.region.x").unwrap_or(0.0),
                            y: settings::get_number(&doc, "source.region.y").unwrap_or(0.0),
                            w: settings::get_number(&doc, "source.region.w").unwrap_or(1.0),
                            h: settings::get_number(&doc, "source.region.h").unwrap_or(1.0),
                            margin: settings::get_number(&doc, "source.mapping.margin").unwrap_or(0.02),
                            doc: Some(doc),
                        };
                    }
                    Page::Overview => {
                        let done = settings::get_bool(&document, "general.onboarding_done")
                            .unwrap_or(false);
                        let src = settings::get_string(&document, "source.kind")
                            .unwrap_or_default();
                        self.onboarding_done = done;
                        if !done && src != "usb-lamp-array" && !self.ui.controller_verified {
                            self.onboarding_open = true;
                        }
                    }
                    Page::Settings => {
                        let doc = document;
                        self.onboarding_done =
                            settings::get_bool(&doc, "general.onboarding_done").unwrap_or(false);
                        winclose::set_hide_on_close(
                            settings::get_bool(&doc, "general.close_to_tray").unwrap_or(true),
                        );
                        let level = settings::get_string(&doc, "general.log_level")
                            .and_then(|v| index_of(&LOG_LEVEL_KINDS, Some(v.as_str())));
                        self.set = SettingsEdit {
                            launch_at_login: settings::get_bool(&doc, "general.launch_at_login")
                                .unwrap_or(false),
                            close_to_tray: settings::get_bool(&doc, "general.close_to_tray")
                                .unwrap_or(true),
                            release_on_exit: settings::get_bool(&doc, "general.release_on_exit")
                                .unwrap_or(true),
                            auto_reconnect: settings::get_bool(&doc, "device.auto_reconnect")
                                .unwrap_or(true),
                            experimental: settings::get_bool(&doc, "general.experimental")
                                .unwrap_or(false),
                            log_level: level.or(Some(2)),
                            doc: Some(doc),
                        };
                    }
                    _ => {}
                },
            },
            _ => handle_edit_message(self, message, context),
        }
    }
    fn view(&self, _input: &MainInput, context: &mut ViewContext<Self>) -> View {
        context.window_visuals(WindowVisuals::new().client_size(1180.0, 820.0));
        let page = self.page_view(context);
        context.window_frame(
            "ATK ChromaBridge",
            NavigationView::new()
                .is_settings_visible(false)
                .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
                .pane_display_mode(NavigationViewPaneDisplayMode::Left)
                .open_pane_length(220.0)
                .menu_items((
                    nav_item("overview", "总览", self.page == Page::Overview),
                    nav_item("device", "设备", self.page == Page::Device),
                    nav_item("lighting", "灯光", self.page == Page::Lighting),
                    nav_item("ha", "米家联动", self.page == Page::Ha),
                    nav_item("chroma", "虚拟驱动", self.page == Page::Chroma),
                    nav_item("screen", "屏幕映射", self.page == Page::Screen),
                    nav_item("logs", "日志", self.page == Page::Logs),
                    nav_item("diagnostics", "诊断", self.page == Page::Diagnostics),
                    nav_item("settings", "设置", self.page == Page::Settings),
                ))
                .on_selection_changed(context.callback(|tag: Option<Rc<str>>| {
                    MainMessage::Navigate(tag.map(|tag| tag.to_string()))
                }))
                .content(ScrollViewer::new().content(page)),
        )
    }
}

fn nav_item(tag: &str, label: &str, selected: bool) -> NavigationViewItem {
    NavigationViewItem::new()
        .tag(tag)
        .content(label)
        .is_selected(selected)
}

impl MainWindow {
    fn light_doc(&self) -> &Value {
        static EMPTY: OnceLock<Value> = OnceLock::new();
        self.light
            .doc
            .as_ref()
            .unwrap_or_else(|| EMPTY.get_or_init(|| json!({})))
    }
}

// The edit/settings handling is split out to keep `update` readable.
fn handle_edit_message(
    this: &mut MainWindow,
    message: MainMessage,
    context: &ComponentContext<MainWindow>,
) {
    match message {
        MainMessage::HaEnabled(v) => this.ha.enabled = v,
        MainMessage::HaHost(v) => this.ha.host = v,
        MainMessage::HaPort(v) => this.ha.port = v,
        MainMessage::HaToken(v) => this.ha.token = v,
        MainMessage::HaInterval(v) => this.ha.min_interval_ms = v,
        MainMessage::HaDelta(v) => this.ha.delta_threshold = v,
        MainMessage::HaTurnOffOnBlack(v) => this.ha.turn_off_on_black = v,
        MainMessage::HaAutoBrightness(v) => this.ha.auto_brightness = v,
        MainMessage::HaZone(v) => this.ha.zone = v,
        MainMessage::HaBrightness(v) => this.ha.brightness = v,
        MainMessage::HaSaturation(v) => this.ha.saturation = v,
        MainMessage::HaOutputGain(v) => this.ha.output_gain = v,
        MainMessage::HaBlackFloor(v) => this.ha.black_floor = v,
        MainMessage::HaDenoise(v) => this.ha.denoise = v,
        MainMessage::HaPreset(ms) => {
            this.ha.min_interval_ms = ms as f64;
            this.show(Severity::Info, format!("已切换推送间隔为 {ms} ms，点击「应用米家设置」生效。"));
        }
        MainMessage::HaToggleEntity(entity_id, on) => {
            if on {
                if !this.ha.entities.contains(&entity_id) {
                    this.ha.entities.push(entity_id);
                }
            } else {
                this.ha.entities.retain(|id| id != &entity_id);
            }
            apply_ha_settings(this, context);
        }
        MainMessage::HaBatchEntities(ids, on, label) => {
            let mut changed = 0usize;
            if on {
                for id in ids {
                    if !this.ha.entities.contains(&id) {
                        this.ha.entities.push(id);
                        changed += 1;
                    }
                }
                this.show(
                    Severity::Success,
                    format!("{label}：已新增接入 {changed} 个灯具（当前共 {} 个），正在应用。", this.ha.entities.len()),
                );
            } else {
                let before = this.ha.entities.len();
                this.ha.entities.retain(|id| !ids.contains(id));
                changed = before.saturating_sub(this.ha.entities.len());
                this.show(
                    Severity::Info,
                    format!("{label}：已放弃 {changed} 个灯具接入，正在恢复其接入前状态。"),
                );
            }
            apply_ha_settings(this, context);
        }
        MainMessage::HaFilterArea(idx) => this.ha.filter_area = idx,
        MainMessage::HaFilterSource(idx) => this.ha.filter_source = idx,
        MainMessage::HaOneClickConnect => {
            let url = ha_build_url(&this.ha.host, &this.ha.port);
            let token = this.ha.token.trim().to_string();
            task(
                context,
                Task::HaFetchLights,
                json!({ "op": "ha-fetch-lights", "url": url, "token": token }),
            );
        }
        MainMessage::HaApply => {
            apply_ha_settings(this, context);
        }
        MainMessage::OnboardingStart => {
            this.onboarding_open = true;
            this.onboarding_step = 0;
            this.page = Page::Overview;
        }
        MainMessage::OnboardingNext => {
            if this.onboarding_step < 3 {
                this.onboarding_step += 1;
            }
        }
        MainMessage::OnboardingPrev => {
            if this.onboarding_step > 0 {
                this.onboarding_step -= 1;
            }
        }
        MainMessage::OnboardingUseRp2040 => {
            let mut doc = this.light.doc.clone().unwrap_or_else(|| json!({}));
            settings::set(&mut doc, "source.kind", json!("usb-lamp-array"));
            let text = serde_json::to_string(&doc).unwrap_or_default();
            this.light.doc = Some(doc);
            task(
                context,
                Task::ApplySettings,
                json!({ "op": "apply-settings", "settings": text }),
            );
        }
        MainMessage::OnboardingFinish => {
            this.onboarding_open = false;
            this.onboarding_done = true;
            let mut doc = this.light.doc.clone().or_else(|| this.ha.doc.clone()).unwrap_or_else(|| json!({}));
            settings::set(&mut doc, "general.onboarding_done", json!(true));
            let text = serde_json::to_string(&doc).unwrap_or_default();
            task(
                context,
                Task::ApplySettings,
                json!({ "op": "apply-settings", "settings": text }),
            );
        }
        MainMessage::LightSource(index) => {
            this.light.source = index;
            this.light.dirty = true;
        }
        MainMessage::LightFps(index) => {
            this.light.fps = index;
            this.light.dirty = true;
        }
        MainMessage::LightDual(index) => {
            this.light.dual = index;
            this.light.dirty = true;
        }
        MainMessage::LightBrightness(value) => {
            this.light.brightness = value;
            this.light.dirty = true;
        }
        MainMessage::LightSaturation(value) => {
            this.light.saturation = value;
            this.light.dirty = true;
        }
        MainMessage::LightGamma(value) => {
            this.light.gamma = value;
            this.light.dirty = true;
        }
        MainMessage::LightDarkBoost(value) => {
            this.light.dark_boost = value;
            this.light.dirty = true;
        }
        MainMessage::LightSmoothing(value) => {
            this.light.smoothing = value;
            this.light.dirty = true;
        }
        MainMessage::LightOutputGain(value) => {
            this.light.output_gain = value;
            this.light.dirty = true;
        }
        MainMessage::LightLowerGain(value) => {
            this.light.lower_gain = value;
            this.light.dirty = true;
        }
        MainMessage::LightBlackFloor(value) => {
            this.light.black_floor = value;
            this.light.dirty = true;
        }
        MainMessage::LightDenoise(value) => {
            this.light.denoise = value;
            this.light.dirty = true;
        }
        MainMessage::LightBudget(value) => {
            this.light.budget = value;
            this.light.dirty = true;
        }
        MainMessage::LightEnabled(enabled) => {
            this.light.enabled = enabled;
            this.light.dirty = true;
        }
        MainMessage::LightApply => {
            if let Some(doc) = this.light.doc.clone() {
                let mut doc = doc;
                let source = this
                    .light
                    .source
                    .map(|index| SOURCE_KINDS[index])
                    .unwrap_or("test-pattern");
                let fps = this.light.fps.map(|index| FPS_KINDS[index]).unwrap_or("fps30");
                let dual = this.light.dual.map(|index| DUAL_KINDS[index]).unwrap_or("same-color");
                settings::set(&mut doc, "source.kind", json!(source));
                settings::set(&mut doc, "lighting.target_fps", json!(fps));
                settings::set(&mut doc, "lighting.dual_led", json!(dual));
                settings::set(&mut doc, "lighting.color.brightness", json!(this.light.brightness));
                settings::set(&mut doc, "lighting.color.saturation", json!(this.light.saturation));
                settings::set(&mut doc, "lighting.color.gamma", json!(this.light.gamma));
                settings::set(&mut doc, "lighting.color.dark_boost", json!(this.light.dark_boost));
                settings::set(&mut doc, "lighting.color.smoothing", json!(this.light.smoothing));
                settings::set(&mut doc, "lighting.color.output_gain", json!(this.light.output_gain));
                settings::set(&mut doc, "lighting.color.lower_gain", json!(this.light.lower_gain));
                settings::set(&mut doc, "lighting.color.black_floor", json!(this.light.black_floor.round() as i64));
                settings::set(&mut doc, "lighting.color.denoise", json!(this.light.denoise.round() as i64));
                settings::set(&mut doc, "lighting.write_budget", json!(this.light.budget.round() as i64));
                settings::set(&mut doc, "lighting.enabled", json!(this.light.enabled));
                let text = serde_json::to_string(&doc).unwrap_or_default();
                this.light.doc = Some(doc);
                task(
                    context,
                    Task::ApplySettings,
                    json!({ "op": "apply-settings", "settings": text }),
                );
            }
        }
        MainMessage::ScreenX(value) => this.screen.x = value,
        MainMessage::ScreenY(value) => this.screen.y = value,
        MainMessage::ScreenW(value) => this.screen.w = value,
        MainMessage::ScreenH(value) => this.screen.h = value,
        MainMessage::ScreenMargin(value) => this.screen.margin = value,
        MainMessage::ScreenApply => {
            if let Some(mut doc) = this.screen.doc.clone() {
                settings::set(&mut doc, "source.region.x", json!(this.screen.x));
                settings::set(&mut doc, "source.region.y", json!(this.screen.y));
                settings::set(&mut doc, "source.region.w", json!(this.screen.w));
                settings::set(&mut doc, "source.region.h", json!(this.screen.h));
                settings::set(
                    &mut doc,
                    "source.mapping",
                    json!({
                        "kind": "grid",
                        "region": { "x": this.screen.x, "y": this.screen.y, "w": this.screen.w, "h": this.screen.h },
                        "margin": this.screen.margin,
                    }),
                );
                let text = serde_json::to_string(&doc).unwrap_or_default();
                task(
                    context,
                    Task::ApplySettings,
                    json!({ "op": "apply-settings", "settings": text }),
                );
            } else {
                context.spawn_background(|_| MainMessage::LoadSettings);
            }
        }
        MainMessage::ScreenReset => {
            this.screen.x = 0.0;
            this.screen.y = 0.0;
            this.screen.w = 1.0;
            this.screen.h = 1.0;
            this.screen.margin = 0.02;
            context.spawn_background(|_| MainMessage::LoadSettings);
        }
        MainMessage::SetLaunchAtLogin(value) => {
            this.set.launch_at_login = value;
            apply_settings_page(this, context);
            task(
                context,
                Task::Autostart,
                json!({ "op": "set-autostart", "enabled": value }),
            );
        }
        MainMessage::SetCloseToTray(value) => {
            this.set.close_to_tray = value;
            winclose::set_hide_on_close(value);
            apply_settings_page(this, context);
        }
        MainMessage::SetReleaseOnExit(value) => {
            this.set.release_on_exit = value;
            apply_settings_page(this, context);
        }
        MainMessage::SetAutoReconnect(value) => {
            this.set.auto_reconnect = value;
            apply_settings_page(this, context);
        }
        MainMessage::SetExperimental(value) => {
            this.set.experimental = value;
            apply_settings_page(this, context);
        }
        MainMessage::SetLogLevel(index) => {
            this.set.log_level = index;
            apply_settings_page(this, context);
        }
        MainMessage::SettingsReset => {
            let defaults = settings::defaults();
            this.set.doc = Some(defaults.clone());
            let text = serde_json::to_string(&defaults).unwrap_or_default();
            task(
                context,
                Task::ApplySettings,
                json!({ "op": "apply-settings", "settings": text }),
            );
        }
        MainMessage::SettingsResetConfirm(confirm) => {
            if confirm {
                handle_settings_reset(this, context);
            } else {
                this.show(Severity::Info, "已取消重置。");
            }
        }
        MainMessage::OpenDynamicLighting => match shell::open_dynamic_lighting() {
            Ok(()) => this.action_note =
                "已请求打开设置。若本机没有「动态照明」这一页，会停在设置首页——手动路径：设置 → 个性化 → 动态照明。"
                    .into(),
            Err(message) => this.action_note = message,
        },
        MainMessage::OpenChromaApp => match shell::open_chroma_app() {
            Ok(()) => this.action_note = "已请求启动 Razer 应用。".into(),
            Err(message) => this.action_note = message,
        },
        MainMessage::VirtualToggle(enabled) => task(
            context,
            Task::SetVirtualDevice,
            json!({ "op": "set-virtual-device", "enabled": enabled }),
        ),
        MainMessage::TopologyPick(index) => {
            let picked = index.and_then(|index| TOPOLOGY_KINDS.get(index).copied());
            if let Some(picked) = picked {
                if picked != this.ui.topology_tag {
                    this.pending_topology = index;
                }
            }
        }
        MainMessage::TopologyConfirm => {
            if let Some(index) = this.pending_topology.take() {
                if let Some(kind) = TOPOLOGY_KINDS.get(index) {
                    task(
                        context,
                        Task::SetTopology,
                        json!({ "op": "set-topology", "topology": kind }),
                    );
                }
            }
        }
        MainMessage::TopologyCancel => this.pending_topology = None,
        MainMessage::LogLevelFilter(index) => this.log_filter = index.unwrap_or(0),
        MainMessage::LogFollow(value) => this.log_follow = value,
        MainMessage::OpenLogFolder => task(context, Task::LogPath, json!({ "op": "log-path" })),
        MainMessage::ExportLogs => {
            let mut text = String::new();
            for entry in &this.logs {
                text.push_str(&format!(
                    "{}  {:<5} {}  {}\n",
                    entry.time, entry.level, entry.target, entry.message
                ));
            }
            let directory = exports_directory();
            let path = directory.join(format!("log-{}.log", now_hms().replace(':', "")));
            match std::fs::create_dir_all(&directory).and_then(|_| std::fs::write(&path, text)) {
                Ok(()) => this.show(Severity::Success, format!("已导出 {}", path.display())),
                Err(error) => this.show(Severity::Error, format!("导出失败：{error}")),
            }
        }
        MainMessage::CopyActivity => {
            let text = this.activity.join("\r\n");
            match copy_to_clipboard(&text) {
                Ok(()) => this.show(Severity::Info, "活动日志已复制。"),
                Err(message) => this.show(Severity::Error, message),
            }
        }
        MainMessage::TaskDone(task, result) => match task {
            Task::Pause => match result {
                Ok(_) => {
                    this.ui.paused = !this.ui.paused;
                    let paused = this.ui.paused;
                    this.add_activity(if paused { "lighting paused" } else { "lighting resumed" });
                }
                Err(message) => {
                    this.show(Severity::Error, format!("pause failed: {message}"));
                }
            },
            Task::Release => match result {
                Ok(_) => {
                    this.show(Severity::Success, "已请求释放灯效控制权。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::VerifyDevice => match result {
                Ok(_) => {
                    this.show(Severity::Success, "只读核验通过，已允许当前会话进行受控测试。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, format!("只读核验失败: {message}")),
            },
            Task::StartBoundedTest => match result {
                Ok(_) => {
                    this.show(Severity::Info, "已启动限时硬件测试 (最长 5 秒，到期自动停止)。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, format!("无法启动限时测试: {message}")),
            },
            Task::StopBoundedTest => match result {
                Ok(_) => {
                    this.show(Severity::Success, "已停止限时测试，键盘将恢复原厂灯效。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::FlashRp2040 => match result {
                Ok(_) => {
                    this.show(Severity::Success, "RP2040-Zero 固件已写入 RPI-RP2，开发板正在自动重启。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, format!("烧写 RP2040-Zero 失败: {message}")),
            },
            Task::HaFetchLights => match result {
                Ok(value) => {
                    let lights: Vec<bridge_core::ha_sink::HaLightEntity> = value
                        .get("lights")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let count = lights.len();
                    if this.ha.entities.is_empty() && count > 0 {
                        // Prefer light groups when auto-selecting on first setup.
                        let groups: Vec<String> = lights
                            .iter()
                            .filter(|l| l.is_group)
                            .map(|l| l.entity_id.clone())
                            .collect();
                        this.ha.entities = if !groups.is_empty() {
                            groups
                        } else {
                            lights.iter().map(|l| l.entity_id.clone()).collect()
                        };
                    }
                    this.ha.discovered = lights;
                    if count == 0 {
                        this.show(
                            Severity::Warning,
                            "已连接 Home Assistant，但未发现支持改色（rgb/rgbw/rgbww/hs/xy）的灯光或灯组。",
                        );
                    } else {
                        this.ha.enabled = true;
                        this.show(
                            Severity::Success,
                            format!("发现 {count} 个支持改色的灯光/灯组，已自动勾选并保存配置。"),
                        );
                        context.spawn_background(|_| MainMessage::HaApply);
                    }
                }
                Err(message) => {
                    this.show(Severity::Error, format!("连接 Home Assistant 失败: {message}"));
                }
            },
            Task::ExportSettings => match result {
                Ok(Value::String(path)) => {
                    this.show(Severity::Success, format!("设置已导出至：{path}"));
                }
                Ok(_) => this.show(Severity::Success, "设置已导出。"),
                Err(message) => this.show(Severity::Error, format!("导出设置失败: {message}")),
            },
            Task::ImportSettings => match result {
                Ok(Value::String(path)) => {
                    this.show(Severity::Success, format!("已导入并应用设置：{path}"));
                    context.spawn_background(|_| MainMessage::LoadSettings);
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Ok(_) => {
                    this.show(Severity::Success, "已导入并应用设置。");
                    context.spawn_background(|_| MainMessage::LoadSettings);
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, format!("导入设置失败: {message}")),
            },
            Task::Scan => match result.and_then(client::devices_from_value) {
                Ok(devices) => {
                    let count = devices.len();
                    this.devices = devices;
                    if count == 0 {
                        this.show(
                            Severity::Warning,
                            "没有找到匹配的设备。请确认键盘已连接，且 ATK HUB 没有占用配置集合。",
                        );
                    } else {
                        this.show(Severity::Info, format!("找到 {count} 项。"));
                    }
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::SelectDevice => match result.and_then(client::ok_or_error) {
                Ok(_) => this.show(Severity::Success, "已切换设备。"),
                Err(message) => this.show(Severity::Error, message),
            },
            Task::RefreshDevice => match result {
                Ok(_) => {
                    this.show(Severity::Info, "已读取设备状态。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::ApplySettings => match result.and_then(client::ok_or_error) {
                Ok(_) => {
                    this.light.dirty = false;
                    this.show(Severity::Success, "设置已应用。");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::Autostart => match result.and_then(client::autostart_from_value) {
                Ok((enabled, detail)) => {
                    this.ui.autostart = enabled;
                    this.show(Severity::Success, detail);
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::Diagnostics => match result.and_then(client::diagnostics_from_value) {
                Ok(text) => {
                    this.diag_text = text.clone();
                    if this.page == Page::Device {
                        let directory = exports_directory();
                        let path = directory.join(format!("device-{}.json", stamp()));
                        match std::fs::create_dir_all(&directory)
                            .and_then(|_| std::fs::write(&path, text.as_bytes()))
                        {
                            Ok(()) => {
                                this.export_note = format!("已导出到 {}", path.display());
                                this.show(Severity::Success, "设备定义已导出。");
                            }
                            Err(error) => {
                                this.export_note = error.to_string();
                                this.show(Severity::Error, format!("导出失败：{error}"));
                            }
                        }
                    } else {
                        this.export_note = format!("已写入 {}", exports_directory().display());
                        this.show(Severity::Success, "诊断报告已导出。");
                    }
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::LogPath => match result.and_then(client::log_path_from_value) {
                Ok(directory) => {
                    if let Err(error) = shell::open_folder(&directory) {
                        this.show(Severity::Error, format!("无法打开日志目录：{error}"));
                    }
                }
                Err(message) => this.show(Severity::Error, message),
            },
            Task::MockDisconnect => {
                this.show(Severity::Warning, "已模拟断开并重连（仅模拟设备有效）。");
            }
            Task::SetVirtualDevice => match result {
                Ok(_) => {
                    this.show(Severity::Success, "已请求后台切换虚拟设备。");
                    context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                }
                Err(message) => {
                    this.show(Severity::Error, message);
                    context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                }
            },
            Task::SetTopology => match result {
                Ok(_) => {
                    this.show(Severity::Success, "拓扑已切换。Studio 需要重新识别。");
                    context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                }
                Err(message) => {
                    this.show(Severity::Error, message);
                    context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                }
            },
            Task::AutoDevice => match result {
                Ok(_) => {
                    this.add_activity("已切换到真实设备（跳过模拟设备）");
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                }
                Err(message) => {
                    this.add_activity(&format!("未切换到真实设备：{message}"));
                }
            },
            Task::Shutdown => {
                this.app.call(AppMessage::Exit);
            }
            Task::Reconnect => match result {
                Ok(_) => {
                    this.show(
                        Severity::Success,
                        "已请求后台重新打开设备并重读状态。",
                    );
                    context.spawn_background(|_| MainMessage::StatusPolled(fetch_status()));
                    context.spawn_background(|_| MainMessage::ChromaPolled(fetch_chroma()));
                }
                Err(message) => this.show(Severity::Error, message),
            },
        },
        MainMessage::MockDisconnect => task(
            context,
            Task::MockDisconnect,
            json!({ "op": "mock-disconnect", "reconnect_after_ms": 1500 }),
        ),
        MainMessage::Notice(notice) => match notice {
            Some(Ok(message)) => this.show(Severity::Success, message),
            Some(Err(message)) => this.show(Severity::Error, message),
            None => this.notice = None,
        },
        _ => {}
    }
}

fn handle_settings_reset(this: &mut MainWindow, context: &ComponentContext<MainWindow>) {
    let defaults = settings::defaults();
    this.set.doc = Some(defaults.clone());
    let text = serde_json::to_string(&defaults).unwrap_or_default();
    task(
        context,
        Task::ApplySettings,
        json!({ "op": "apply-settings", "settings": text }),
    );
}

fn apply_settings_page(this: &mut MainWindow, context: &ComponentContext<MainWindow>) {
    if let Some(mut doc) = this.set.doc.clone() {
        settings::set(&mut doc, "general.launch_at_login", json!(this.set.launch_at_login));
        settings::set(&mut doc, "general.close_to_tray", json!(this.set.close_to_tray));
        settings::set(&mut doc, "general.release_on_exit", json!(this.set.release_on_exit));
        settings::set(&mut doc, "device.auto_reconnect", json!(this.set.auto_reconnect));
        settings::set(&mut doc, "general.experimental", json!(this.set.experimental));
        if let Some(level) = this.set.log_level.and_then(|index| LOG_LEVEL_KINDS.get(index)) {
            settings::set(&mut doc, "general.log_level", json!(level));
        }
        let text = serde_json::to_string(&doc).unwrap_or_default();
        task(
            context,
            Task::ApplySettings,
            json!({ "op": "apply-settings", "settings": text }),
        );
    }
}

fn exports_directory() -> std::path::PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("ATK.ChromaBridge")
        .join("exports")
}

fn stamp() -> String {
    now_hms().replace(':', "")
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut std::ffi::c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, memory: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut std::ffi::c_void;
        fn GlobalLock(memory: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn GlobalUnlock(memory: *mut std::ffi::c_void) -> i32;
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: clipboard + global memory calls in the usual order; on any failure
    // the clipboard is closed and an error is returned.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("无法打开剪贴板".into());
        }
        EmptyClipboard();
        let memory = GlobalAlloc(0x0002, bytes);
        if memory.is_null() {
            CloseClipboard();
            return Err("GlobalAlloc 失败".into());
        }
        let target = GlobalLock(memory) as *mut u16;
        if target.is_null() {
            CloseClipboard();
            return Err("GlobalLock 失败".into());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
        GlobalUnlock(memory);
        SetClipboardData(13, memory); // CF_UNICODETEXT
        CloseClipboard();
    }
    Ok(())
}

fn task(context: &ComponentContext<MainWindow>, kind: Task, request: Value) {
    context.spawn_background(move |_| MainMessage::TaskDone(kind, client::call_value(&request)));
}

fn fetch_status() -> Value {
    client::call_value(&json!({ "op": "status" }))
        .unwrap_or_else(|error| json!({ "op": "error", "message": error }))
}

fn fetch_chroma() -> Value {
    client::call_value(&json!({ "op": "chroma-access" }))
        .unwrap_or_else(|error| json!({ "op": "error", "message": error }))
}

fn start_main_pollers(context: &ComponentContext<MainWindow>) {
    // Status: 600 ms, like the C# service.
    let completion = context.completion();
    std::thread::spawn(move || loop {
        let value = fetch_status();
        if !completion
            .clone()
            .complete_with(move || MainMessage::StatusPolled(value))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(600));
    });

    // Logs: 800 ms, only while the logs page is showing.
    let completion = context.completion();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(800));
        if !LOGS_WANTED.load(Ordering::Relaxed) {
            continue;
        }
        let value = client::call_value(&json!({ "op": "logs", "since": 0 }))
            .unwrap_or_else(|error| json!({ "op": "error", "message": error }));
        if !completion
            .clone()
            .complete_with(move || MainMessage::LogsPolled(value))
        {
            break;
        }
    });

    // Tray signals from the host.
    let completion = context.completion();
    std::thread::spawn(move || loop {
        if let Some(signal) = EVENTS.get().and_then(|events| events.wait(500)) {
            if !completion
                .clone()
                .complete_with(move || MainMessage::TraySignal(signal))
            {
                break;
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Main window pages
// ---------------------------------------------------------------------------

impl MainWindow {
    fn page_view(&self, context: &mut ViewContext<Self>) -> View {
        match self.page {
            Page::Overview => self.overview_page(context),
            Page::Device => self.device_page(context),
            Page::Lighting => self.lighting_page(context),
            Page::Ha => self.ha_page(context),
            Page::Chroma => self.chroma_page(context),
            Page::Screen => self.screen_page(context),
            Page::Logs => self.logs_page(context),
            Page::Diagnostics => self.diagnostics_page(context),
            Page::Settings => self.settings_page(context),
        }
    }

    fn notice_bar(&self) -> Option<View> {
        match &self.notice {
            None => None,
            Some((severity, message)) => Some(
                Border::new()
                    .corner_radius(4.0)
                    .padding(10.0)
                    .background(ThemeBrush::CardBackground)
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(1.0)
                    .content(TextBlock::new().text(format!(
                        "[{}] {}",
                        match severity {
                            Severity::Info => "i",
                            Severity::Success => "✓",
                            Severity::Warning => "!",
                            Severity::Error => "✗",
                        },
                        message
                    )))
                    .into(),
            ),
        }
    }

    fn overview_page(&self, context: &mut ViewContext<Self>) -> View {
        let ui = &self.ui;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("总览"));
        children.push(
            TextBlock::new()
                .text(ui.connection_text.as_str())
                .opacity(0.7)
                .into(),
        );
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }
        if ui.host_notice_open {
            children.push(card_body(
                "后台未连接",
                TextBlock::new().text(ui.host_notice.as_str()),
            ));
        }
        if ui.writes_paused {
            children.push(card_body(
                "写入已暂停",
                TextBlock::new().text(ui.write_pause_notice.as_str()),
            ));
        }

        if self.onboarding_open {
            children.push(self.onboarding_card(context));
        }
        // Primary one-click control card
        let pause_label = if ui.paused {
            "恢复同步"
        } else {
            "暂停同步"
        };
        let sync_label = if ui.controller_verified && ui.write_permitted {
            "已就绪（重新核验）"
        } else {
            "一键核验并同步"
        };
        children.push(card_body(
            "一键灯光同步",
            StackPanel::new().spacing(8.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(10.0)
                    .children((
                        Button::new()
                            .content(sync_label)
                            .on_click(context.message(MainMessage::VerifyDevice)),
                        Button::new()
                            .content(pause_label)
                            .on_click(context.message(MainMessage::TogglePause)),
                        Button::new()
                            .content("停止并恢复原厂灯效")
                            .on_click(context.message(MainMessage::Release)),
                    )),
                row("当前状态", ui.control_value.as_str()),
                row("核验状态", ui.verification_detail.as_str()),
                TextBlock::new()
                    .text("首次连接键盘时点击「一键核验并同步」即可开始；同一把键盘拔插重连会自动复核。单键/整板测试与 RP2040-Zero 固件烧写已归入「设置」。")
                    .font_size(12.0)
                    .opacity(0.65),
            )),
        ));

        children.push(TextBlock::new().text("桥接状态").font_size(18.0).into());

        let t = |i: usize| -> View {
            let (title, value, detail, tone) = match i {
                0 => (
                    "Razer Chroma 服务",
                    &ui.razer_service_value,
                    &ui.razer_service_detail,
                    ui.razer_service_tone,
                ),
                1 => (
                    "Windows 动态照明设备",
                    &ui.lamp_array_value,
                    &ui.lamp_array_detail,
                    ui.lamp_array_tone,
                ),
                2 => (
                    "米家灯具联动",
                    &ui.ha_value,
                    &ui.ha_detail,
                    ui.ha_tone,
                ),
                3 => (
                    "当前键盘",
                    &ui.device_reality_value,
                    &ui.device_reality_detail,
                    ui.device_reality_tone,
                ),
                _ => (
                    "灯光来源与控制权",
                    &ui.control_value,
                    &ui.control_detail,
                    ui.control_tone,
                ),
            };
            status_tile(title, value.as_str(), detail.as_str(), tone)
        };

        children.push(button_row(vec![t(3), t(4)]));
        children.push(button_row(vec![t(0), t(1)]));
        children.push(t(2));

        // Rates
        children.push(card_body(
            "运行速率",
            StackPanel::new().spacing(8.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(24.0)
                    .children((
                        metric_block("输入帧率", ui.input_fps.as_str()),
                        metric_block("输出帧率", ui.output_fps.as_str()),
                        metric_block("桥接延迟", ui.bridge_latency.as_str()),
                    )),
                TextBlock::new().text(ui.rates_note.as_str()).font_size(12.0).opacity(0.6),
            )),
        ));

        // Stage timings + session and resources
        children.push(button_row(vec![
            card_body(
                "最近一帧耗时",
                StackPanel::new().spacing(4.0).children((
                    row("数据源采样", ui.capture_ms.as_str()),
                    row("色彩处理", ui.process_ms.as_str()),
                    row("键盘写入", ui.write_ms.as_str()),
                )),
            ),
            card_body(
                "会话与资源",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new().text(ui.atk_summary.as_str()),
                    TextBlock::new().text(ui.session_traffic.as_str()).font_size(12.0).opacity(0.7),
                    TextBlock::new().text(ui.effective_rate.as_str()).font_size(12.0).opacity(0.6),
                    TextBlock::new().text(ui.memory_mb.as_str()),
                )),
            ),
        ]));

        children.push(
            TextBlock::new()
                .text("运行模式：屏幕采集与 Chroma 读取都在后台进程中完成；关闭此窗口不会停止灯效。")
                .font_size(12.0)
                .opacity(0.6)
                .into(),
        );

        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }

    fn device_page(&self, context: &mut ViewContext<Self>) -> View {
        let ui = &self.ui;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("Device"));
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }

        children.push(card_body(
            "Connected device",
            StackPanel::new().spacing(8.0).children((
                button_row(vec![
                    Button::new()
                        .content("Scan")
                        .on_click(context.message(MainMessage::Scan))
                        .into(),
                    Button::new()
                        .content("Read status")
                        .on_click(context.message(MainMessage::RefreshDevice))
                        .into(),
                ]),
                row("Name", ui.device_name.as_str()),
                row("Model id", ui.device_model.as_str()),
                row(
                    "Backend",
                    if ui.simulated_device {
                        "simulated — no USB traffic"
                    } else {
                        "hardware"
                    },
                ),
                row("Firmware", ui.firmware.as_str()),
                row("Protocol", ui.protocol_version.as_str()),
                row("Capabilities read", ui.atk_summary.as_str()),
                row(
                    "Transport",
                    if ui.simulated_device {
                        "in-process simulator, protocol-accurate"
                    } else {
                        "Windows HID, usage page 0xFF60 / usage 0x61"
                    },
                ),
            )),
        ));

        let mut list: Vec<View> = Vec::new();
        list.push(
            TextBlock::new()
                .text("扫描会列出所有匹配 ATK 配置集合（0xFF60:0x61）的设备，以及模拟设备。模拟设备不产生任何 USB 流量。")
                .font_size(12.0)
                .opacity(0.7)
                .into(),
        );
        for (index, device) in self.devices.iter().enumerate() {
            list.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        StackPanel::new().spacing(2.0).width(760.0).children((
                            TextBlock::new().text(device.name.as_str()),
                            TextBlock::new().text(device.detail.as_str()).font_size(12.0).opacity(0.7),
                        )),
                        Button::new()
                            .content("Use this")
                            .on_click(context.message(MainMessage::UseDevice(index))),
                    ))
                    .into(),
            );
        }
        children.push(card_body(
            "Available devices",
            StackPanel::new().spacing(8.0).children(list),
        ));

        children.push(card_body(
            "Protocol verification",
            StackPanel::new().spacing(8.0).children((
                TextBlock::new()
                    .text(
                        "FUZZY63 V2 的 VID 已确认为 0x373B，但它的 USB 产品 ID 不在上游 108 个已编目 ID 中，因此设备匹配依赖产品字符串并会在界面上标注「matched by product string」。LED 编号、上下灯位顺序、逐键写入索引均属未验证项；在实机上完成诊断页的校准前，界面不会把这些参数显示为已确认。",
                    )
                    .font_size(12.0)
                    .opacity(0.7),
                Button::new()
                    .content("Export device definition")
                    .on_click(context.message(MainMessage::ExportDeviceDefinition)),
                TextBlock::new().text(self.export_note.as_str()).font_size(12.0).opacity(0.6),
            )),
        ));

        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }

    fn lighting_page(&self, context: &mut ViewContext<Self>) -> View {
        let light = &self.light;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("灯光"));
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }

        children.push(card_body(
            "灯光来源",
            StackPanel::new().spacing(12.0).children((
                RadioButtons::new()
                    .items_source(SOURCE_LABELS)
                    .selected_index(light.source)
                    .on_selection_changed(context.callback(MainMessage::LightSource)),
                TextBlock::new()
                    .text(source_note(light.source))
                    .font_size(12.0)
                    .opacity(0.7),
                Button::new()
                    .content("应用灯光来源")
                    .is_enabled(light.doc.is_some())
                    .on_click(context.message(MainMessage::LightApply)),
            )),
        ));

        children.push(card_body(
            "当前运行状态",
            StackPanel::new().spacing(6.0).children((
                TextBlock::new().text(self.ui.source_name.as_str()),
                TextBlock::new().text(self.ui.source_availability.as_str()),
                TextBlock::new().text(self.ui.source_detail.as_str()).font_size(12.0),
            )),
        ));
        let budget = light.budget;
        let per_frame = budget * 0.9;
        let ceiling = if per_frame <= 0.0 {
            0.0
        } else {
            1000.0 / per_frame
        };
        children.push(card_body(
            "输出参数",
            StackPanel::new().spacing(12.0).children((
                StackPanel::new().orientation(Orientation::Horizontal).spacing(16.0).children((
                    TextBlock::new().text("目标帧率").width(170.0),
                    ComboBox::new()
                        .items_source(FPS_LABELS)
                        .selected_index(light.fps)
                        .width(320.0)
                        .on_selection_changed(context.callback(MainMessage::LightFps)),
                )),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(16.0).children((
                    TextBlock::new().text("双灯位映射").width(170.0),
                    ComboBox::new()
                        .items_source(DUAL_LABELS)
                        .selected_index(light.dual)
                        .width(320.0)
                        .on_selection_changed(context.callback(MainMessage::LightDual)),
                )),
                slider_row(
                    "每帧写入灯数上限",
                    light.budget,
                    1.0,
                    126.0,
                    1.0,
                    format!("{:.0}", light.budget),
                    context.callback(MainMessage::LightBudget),
                ),
                TextBlock::new()
                    .text(format!(
                        "仅在逐灯差分模式下生效。按估算上限约 {:.0} FPS；当前双包整帧模式不受此限。",
                        ceiling
                    ))
                    .font_size(12.0)
                    .opacity(0.6),
            )),
        ));

        children.push(card_body(
            "色彩调节",
            StackPanel::new().spacing(8.0).children((
                slider_row(
                    "亮度",
                    light.brightness,
                    0.0,
                    2.0,
                    0.05,
                    format!("{:.2}", light.brightness),
                    context.callback(MainMessage::LightBrightness),
                ),
                slider_row(
                    "饱和度",
                    light.saturation,
                    0.0,
                    4.0,
                    0.05,
                    format!("{:.2}", light.saturation),
                    context.callback(MainMessage::LightSaturation),
                ),
                slider_row(
                    "伽马 (Gamma)",
                    light.gamma,
                    0.4,
                    2.6,
                    0.05,
                    format!("{:.2}", light.gamma),
                    context.callback(MainMessage::LightGamma),
                ),
                slider_row(
                    "暗部提亮",
                    light.dark_boost,
                    0.0,
                    1.5,
                    0.05,
                    format!("{:.2}", light.dark_boost),
                    context.callback(MainMessage::LightDarkBoost),
                ),
                slider_row(
                    "平滑度",
                    light.smoothing,
                    0.0,
                    0.95,
                    0.05,
                    format!("{:.2}", light.smoothing),
                    context.callback(MainMessage::LightSmoothing),
                ),
                slider_row(
                    "输出增益 (sRGB 直乘)",
                    light.output_gain,
                    0.0,
                    6.0,
                    0.1,
                    format!("{:.1}x", light.output_gain),
                    context.callback(MainMessage::LightOutputGain),
                ),
                slider_row(
                    "底灯亮度系数",
                    light.lower_gain,
                    0.0,
                    2.0,
                    0.05,
                    format!("{:.2}x", light.lower_gain),
                    context.callback(MainMessage::LightLowerGain),
                ),
                slider_row(
                    "暗场截止阈值",
                    light.black_floor,
                    0.0,
                    60.0,
                    1.0,
                    format!("{:.0}", light.black_floor),
                    context.callback(MainMessage::LightBlackFloor),
                ),
                slider_row(
                    "暗部降噪",
                    light.denoise,
                    0.0,
                    20.0,
                    1.0,
                    format!("{:.0}", light.denoise),
                    context.callback(MainMessage::LightDenoise),
                ),
                Button::new()
                    .content("应用色彩调节")
                    .is_enabled(light.doc.is_some())
                    .on_click(context.message(MainMessage::LightApply)),
            )),
        ));

        children.push(button_row(vec![
            Button::new()
                .content("应用全部灯光设置")
                .on_click(context.message(MainMessage::LightApply))
                .into(),
            Button::new()
                .content("Reload from host")
                .on_click(context.message(MainMessage::LoadSettings))
                .into(),
        ]));
        children.push(
            ToggleSwitch::new()
                .is_on(light.enabled)
                .header("Lighting enabled")
                .on_content("On")
                .off_content("Off")
                .on_toggled(context.callback(MainMessage::LightEnabled))
                .into(),
        );
        if light.dirty {
            children.push(
                TextBlock::new()
                    .text("有未应用的改动 / Unsaved changes — 点 Apply 才会写入后台")
                    .font_size(12.0)
                    .opacity(0.8)
                    .into(),
            );
        }

        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }

    fn chroma_page(&self, context: &mut ViewContext<Self>) -> View {
        let ui = &self.ui;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("虚拟驱动（可选）"));
        children.push(
            TextBlock::new()
                .text("本机推荐直接使用 RP2040-Zero 免驱方案，无需安装虚拟内核驱动。此页面集中收纳虚拟 LampArray 驱动相关的状态、开关、拓扑与验证项，仅在开启测试签名或虚拟机实验环境中使用。")
                .font_size(12.0)
                .opacity(0.7)
                .into(),
        );
        if !ui.host_reachable {
            children.push(card_body(
                "后台未连接 / Bridge host not connected",
                TextBlock::new().text("没有后台进程时，这一页所有开关都被禁用，所有状态为未知。"),
            ));
        }
        if !ui.access_notice.is_empty() {
            children.push(card_body(
                "后台上报情况 / What the host reported",
                TextBlock::new().text(ui.access_notice.as_str()),
            ));
        }
        if !ui.access_diagnostic.is_empty() {
            children.push(
                TextBlock::new()
                    .text(ui.access_diagnostic.as_str())
                    .font_size(12.0)
                    .opacity(0.6)
                    .into(),
            );
        }
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }

        children.push(card_body(
            "操作",
            StackPanel::new().spacing(8.0).children((
                Button::new()
                    .content("刷新虚拟驱动状态")
                    .on_click(context.message(MainMessage::RefreshChroma)),
                Button::new()
                    .content("打开 Windows 动态照明设置")
                    .on_click(context.message(MainMessage::OpenDynamicLighting)),
                TextBlock::new().text(self.action_note.as_str()).font_size(12.0).opacity(0.6),
            )),
        ));

        children.push(card_body(
            "RP2040-Zero 免驱接入路线（本机推荐）",
            StackPanel::new().spacing(6.0).children((
                TextBlock::new().text("宿主机无需安装未签名的虚拟内核驱动，也无需关闭内存完整性 (HVCI)。"),
                TextBlock::new()
                    .text("1. 烧录并插入 RP2040-Zero（Overview 页可一键烧写），Windows 会自动识别为 ATK Chroma USB Bridge。\n2. 在 Windows 动态照明 → 背景光控制 中，将 Razer / RazerAppEngine 拖到最顶部。\n3. 在 Lighting 页选择「RP2040-Zero · USB 灯阵（63 灯 · 推荐免驱）」并点击应用。\n4. 在 Device 页选中真实 ATK FUZZY63 V2 键盘，回 Overview 页点击「只读核验 / Verify」即可开始同步。")
                    .font_size(12.0)
                    .opacity(0.8),
            )),
        ));
        children.push(card_body(
            "虚拟设备 / Virtual LampArray",
            StackPanel::new().spacing(10.0).children((
                ToggleSwitch::new()
                    .is_on(ui.virtual_device_on)
                    .is_enabled(ui.virtual_toggle_enabled)
                    .header("对外通告虚拟 LampArray 设备 / Advertise a virtual LampArray")
                    .on_content("已启用 / On")
                    .off_content("已停用 / Off")
                    .on_toggled(context.callback(MainMessage::VirtualToggle)),
                TextBlock::new()
                    .text(ui.virtual_blocked_reason.as_str())
                    .font_size(12.0)
                    .opacity(0.8),
                TextBlock::new()
                    .text(ui.virtual_device_detail.as_str())
                    .font_size(12.0)
                    .opacity(0.7),
                TextBlock::new()
                    .text(format!("当前拓扑 / current topology: {}", ui.topology_value))
                    .font_size(12.0)
                    .opacity(0.6),
            )),
        ));

        children.push(card_body(
            "驱动 / Virtual HID driver",
            StackPanel::new().spacing(8.0).children((
                button_row(vec![
                    Button::new()
                        .content("刷新 / Refresh")
                        .on_click(context.message(MainMessage::RefreshChroma))
                        .into(),
                ]),
                row("状态 / State", ui.driver_value.as_str()),
                row("签名 / Signature", ui.driver_signature_value.as_str()),
                row("版本 / Version", ui.driver_version_value.as_str()),
                row("路径 / Path", ui.driver_path_value.as_str()),
                TextBlock::new().text(ui.driver_detail.as_str()).font_size(12.0).opacity(0.6),
            )),
        ));

        let topology_selected = index_of(&TOPOLOGY_KINDS, Some(ui.topology_tag.as_str()));
        let mut topology_children: Vec<View> = Vec::new();
        topology_children.push(
            RadioButtons::new()
                .items_source(TOPOLOGY_LABELS)
                .selected_index(topology_selected)
                .is_enabled(ui.host_reachable)
                .on_selection_changed(context.callback(MainMessage::TopologyPick))
                .into(),
        );
        topology_children.push(
            TextBlock::new()
                .text("切换拓扑会改变广播的 HID 报告描述符，Chroma Studio 会把这当成一个新设备重新识别，已配好的效果需要重新指认。切换前会再弹一次确认。")
                .font_size(12.0)
                .opacity(0.8)
                .into(),
        );
        if self.pending_topology.is_some() {
            topology_children.push(
                TextBlock::new()
                    .text("切换拓扑会重新识别设备 / Studio will re-enumerate this device：新的报告描述符会让 Chroma Studio 把这台设备当成一个新设备，已保存的灯光效果不会自动跟过去，需要重新指认一次。")
                    .into(),
            );
            topology_children.push(button_row(vec![
                Button::new()
                    .content("继续切换 / Switch")
                    .on_click(context.message(MainMessage::TopologyConfirm))
                    .into(),
                Button::new()
                    .content("取消 / Cancel")
                    .on_click(context.message(MainMessage::TopologyCancel))
                    .into(),
            ]));
        }
        children.push(card_body(
            "拓扑 / Topology",
            StackPanel::new().spacing(10.0).children(topology_children),
        ));

        let mut checks: Vec<View> = Vec::new();
        for check in &ui.native_checks {
            checks.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        StackPanel::new().spacing(2.0).width(760.0).children((
                            TextBlock::new().text(check.label.as_str()),
                            TextBlock::new().text(check.detail.as_str()).font_size(12.0).opacity(0.7),
                        )),
                        StackPanel::new().spacing(2.0).children((
                            TextBlock::new().text(check.state.as_str()),
                            TextBlock::new().text(check.evidence.as_str()).font_size(12.0).opacity(0.6),
                        )),
                    ))
                    .into(),
            );
        }
        children.push(card_body(
            "原生接入验证 / Native link verification",
            StackPanel::new().spacing(10.0).children((
                TextBlock::new()
                    .text("每项都标出证据来源：自动检测是桥接自己读到的，用户确认是人说的。没有来源的结论不列在这里。")
                    .font_size(12.0)
                    .opacity(0.7),
                StackPanel::new().spacing(6.0).children(checks),
            )),
        ));
        children.push(
            TextBlock::new()
                .text("说明：本页不写入设备固件，也不代表雷蛇已授权。原生接入（Chroma Studio 识别到这台虚拟设备）只有实际看到才算确认。")
                .font_size(12.0)
                .opacity(0.6)
                .into(),
        );

        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }

    fn screen_page(&self, context: &mut ViewContext<Self>) -> View {
        let ui = &self.ui;
        let screen = &self.screen;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("Screen mapping"));
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }
        children.push(card_body(
            "Capture backend",
            StackPanel::new().spacing(6.0).children((
                TextBlock::new().text(ui.source_name.as_str()),
                TextBlock::new().text(ui.source_availability.as_str()).font_size(12.0).opacity(0.7),
                TextBlock::new()
                    .text("GPU 路径需要 Windows Graphics Capture 与 D3D11。若初始化失败，采样器会退化为模拟实现，并在概览页显示为 simulated —— 不会伪装成真实屏幕采集。")
                    .font_size(12.0)
                    .opacity(0.6),
            )),
        ));

        children.push(card_body(
            "Sampling range",
            StackPanel::new().spacing(8.0).children((
                TextBlock::new()
                    .text("归一化到所选显示器：0 是左/上边缘，1 是右/下边缘。分辨率变化后无需重新校准。")
                    .font_size(12.0)
                    .opacity(0.7),
                slider_row("Left (x)", screen.x, 0.0, 0.95, 0.01, format!("{:.2}", screen.x), context.callback(MainMessage::ScreenX)),
                slider_row("Top (y)", screen.y, 0.0, 0.95, 0.01, format!("{:.2}", screen.y), context.callback(MainMessage::ScreenY)),
                slider_row("Width", screen.w, 0.05, 1.0, 0.01, format!("{:.2}", screen.w), context.callback(MainMessage::ScreenW)),
                slider_row("Height", screen.h, 0.05, 1.0, 0.01, format!("{:.2}", screen.h), context.callback(MainMessage::ScreenH)),
                slider_row("Edge margin", screen.margin, 0.0, 0.45, 0.01, format!("{:.2}", screen.margin), context.callback(MainMessage::ScreenMargin)),
                button_row(vec![
                    Button::new().content("Apply").on_click(context.message(MainMessage::ScreenApply)).into(),
                    Button::new().content("Reset to full screen").on_click(context.message(MainMessage::ScreenReset)).into(),
                ]),
            )),
        ));

        children.push(card_body(
            "What this mode is, and is not",
            StackPanel::new().spacing(8.0).children((
                TextBlock::new()
                    .text("这是独立环境感应模式的本地实现：与雷蛇 Ambient Awareness 使用同样的思路（约 5 Hz 的缩略采样、主色加对比色），但颜色由本程序采样计算，不是由 Chroma Studio 输出。两者观感接近，数值不会相同 —— 雷蛇官方文档也说明不应期望逐像素一致。")
                    .font_size(12.0)
                    .opacity(0.7),
                TextBlock::new()
                    .text("屏幕内容仅在本机内存中处理，不上传、不录制、不落盘。")
                    .font_size(12.0)
                    .opacity(0.6),
            )),
        ));

        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }

    fn logs_page(&self, context: &mut ViewContext<Self>) -> View {
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("Log"));
        children.push(button_row(vec![
            ComboBox::new()
                .items_source(LOG_FILTER_LABELS)
                .selected_index(Some(self.log_filter))
                .header("Level")
                .width(160.0)
                .on_selection_changed(context.callback(MainMessage::LogLevelFilter))
                .into(),
            ToggleSwitch::new()
                .is_on(self.log_follow)
                .header("Follow")
                .on_content("On")
                .off_content("Off")
                .on_toggled(context.callback(MainMessage::LogFollow))
                .into(),
            Button::new().content("Refresh").on_click(context.message(MainMessage::Refresh)).into(),
            Button::new().content("Open log folder").on_click(context.message(MainMessage::OpenLogFolder)).into(),
            Button::new().content("Export").on_click(context.message(MainMessage::ExportLogs)).into(),
        ]));

        let minimum = match self.log_filter {
            1 => 1, // INFO+
            2 => 2, // WARN+
            3 => 3, // ERROR
            _ => 0,
        };
        let level_rank = |level: &str| match level.to_uppercase().as_str() {
            "ERROR" => 3,
            "WARN" => 2,
            "INFO" => 1,
            _ => 0,
        };
        let mut rows: Vec<View> = Vec::new();
        for entry in &self.logs {
            if level_rank(&entry.level) < minimum {
                continue;
            }
            let message = if entry.target.is_empty() {
                entry.message.clone()
            } else {
                format!("{}  {}", entry.target, entry.message)
            };
            rows.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(10.0)
                    .children((
                        TextBlock::new().text(entry.time.as_str()).font_size(12.0).width(90.0).opacity(0.6),
                        TextBlock::new().text(entry.level.as_str()).font_size(12.0).width(56.0),
                        TextBlock::new().text(message).font_size(12.0),
                    ))
                    .into(),
            );
        }
        if rows.len() > 800 {
            let skip = rows.len() - 800;
            rows = rows.split_off(skip);
        }
        let count = rows.len();
        children.push(card_body(
            "Log",
            ScrollViewer::new().content(StackPanel::new().spacing(2.0).children(rows)).height(420.0),
        ));
        children.push(
            TextBlock::new()
                .text(format!(
                    "{count} 行（主机环形缓冲保留最近约 2000 行；本机日志见 %LOCALAPPDATA%\\ATK.ChromaBridge\\logs\\host.log）"
                ))
                .font_size(12.0)
                .opacity(0.6)
                .into(),
        );

        StackPanel::new().margin(24.0).spacing(12.0).children(children).into()
    }

    fn diagnostics_page(&self, context: &mut ViewContext<Self>) -> View {
        let ui = &self.ui;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("Diagnostics"));
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }
        children.push(button_row(vec![
            card_body("HID traffic", TextBlock::new().text(ui.session_traffic.as_str())),
            card_body("Scheduler", TextBlock::new().text(ui.scheduler_text.as_str())),
        ]));
        children.push(button_row(vec![
            card_body("Frame timings", TextBlock::new().text(ui.timing_text.as_str())),
            card_body(
                "Device",
                StackPanel::new().spacing(6.0).children((
                    TextBlock::new().text(ui.atk_summary.as_str()),
                    TextBlock::new().text(ui.last_error.as_str()).opacity(0.8),
                )),
            ),
        ]));
        children.push(card_body(
            "Actions",
            StackPanel::new().spacing(8.0).children((
                button_row(vec![
                    Button::new().content("Refresh").on_click(context.message(MainMessage::Refresh)).into(),
                    Button::new().content("Export diagnostics").on_click(context.message(MainMessage::ExportDeviceDefinition)).into(),
                    Button::new().content("Copy to clipboard").on_click(context.message(MainMessage::CopyActivity)).into(),
                    Button::new().content("Release lighting").on_click(context.message(MainMessage::Release)).into(),
                    Button::new().content("Simulate unplug (mock only)").on_click(context.message(MainMessage::MockDisconnect)).into(),
                ]),
                TextBlock::new().text(self.export_note.as_str()).font_size(12.0).opacity(0.6),
                TextBlock::new().text(self.diag_text.chars().take(4000).collect::<String>()).font_size(12.0),
            )),
        ));
        children.push(card_body(
            "Activity log",
            TextBlock::new().text(self.activity.join("\n")).font_size(12.0),
        ));
        children.push(card_body(
            "Recording and replay",
            StackPanel::new().spacing(8.0).children((
                TextBlock::new()
                    .text("命令行工具支持流量录制与回放：atkbridge replay <file> 会把录下的请求逐帧重放到模拟设备上比对响应。界面暂不直接调用，避免两处实现同一件事。")
                    .font_size(12.0)
                    .opacity(0.7),
                TextBlock::new()
                    .text("atkbridge chroma · atkbridge probe · atkbridge hid-descriptor · atkbridge benchmark --mock")
                    .font_size(12.0),
            )),
        ));
        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }

    fn settings_page(&self, context: &mut ViewContext<Self>) -> View {
        let ui = &self.ui;
        let set = &self.set;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("设置"));
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }
        children.push(card_body(
            "硬件调试与固件工具",
            StackPanel::new().spacing(10.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        Button::new()
                            .content("单键测试 (5秒)")
                            .on_click(context.message(MainMessage::StartBoundedTestEsc)),
                        Button::new()
                            .content("整板测试 (5秒)")
                            .on_click(context.message(MainMessage::StartBoundedTestContrast)),
                        Button::new()
                            .content("立即停止测试")
                            .on_click(context.message(MainMessage::StopBoundedTest)),
                        Button::new()
                            .content("烧写 RP2040-Zero 固件")
                            .on_click(context.message(MainMessage::FlashRp2040)),
                    )),
                row("只读核验状态", ui.verification_detail.as_str()),
                row("写入门控", ui.write_block_reason.as_str()),
                row("限时测试", ui.bounded_test_summary.as_str()),
                TextBlock::new()
                    .text("烧写固件前请按住 RP2040-Zero 的 BOOT 键再插入电脑，待出现 RPI-RP2 盘符后点击「烧写 RP2040-Zero 固件」。")
                    .font_size(12.0)
                    .opacity(0.7),
            )),
        ));
        children.push(card_body(
            "启动与后台运行",
            StackPanel::new().spacing(10.0).children((
                ToggleSwitch::new()
                    .is_on(ui.autostart)
                    .header("开机自动启动")
                    .on_content("开启")
                    .off_content("关闭")
                    .on_toggled(context.callback(MainMessage::SetLaunchAtLogin)),
                ToggleSwitch::new()
                    .is_on(set.close_to_tray)
                    .header("关闭窗口时保持后台运行")
                    .on_content("保持运行")
                    .off_content("退出程序")
                    .on_toggled(context.callback(MainMessage::SetCloseToTray)),
                ToggleSwitch::new()
                    .is_on(set.release_on_exit)
                    .header("退出时释放灯光控制权")
                    .on_content("释放")
                    .off_content("保持现状")
                    .on_toggled(context.callback(MainMessage::SetReleaseOnExit)),
                TextBlock::new()
                    .text("后台是独立进程（atkbridge-host.exe），关闭窗口不会停止灯效；右键托盘图标可重新打开界面、暂停或退出。")
                    .font_size(12.0)
                    .opacity(0.7),
            )),
        ));
        children.push(card_body(
            "设备连接",
            StackPanel::new().spacing(10.0).children((
                ToggleSwitch::new()
                    .is_on(set.auto_reconnect)
                    .header("断线后自动重连")
                    .on_content("自动重连")
                    .off_content("保持断开")
                    .on_toggled(context.callback(MainMessage::SetAutoReconnect)),
                TextBlock::new()
                    .text("ATK HUB 与本程序会争用同一个配置集合，同一时间只应有一个程序写入；如写入冲突请关闭 ATK HUB 的灯效控制。")
                    .font_size(12.0)
                    .opacity(0.7),
            )),
        ));
        children.push(card_body(
            "实验选项",
            StackPanel::new().spacing(10.0).children((
                ToggleSwitch::new()
                    .is_on(set.experimental)
                    .header("允许未验证通道写入")
                    .on_content("已开启")
                    .off_content("已关闭")
                    .on_toggled(context.callback(MainMessage::SetExperimental)),
                TextBlock::new()
                    .text("开启后会允许写入证据等级仅为「同类推断」的通道。除非你已完成实机校准，否则请保持关闭。")
                    .font_size(12.0)
                    .opacity(0.7),
            )),
        ));
        children.push(card_body(
            "日志级别",
            ComboBox::new()
                .items_source(LOG_LEVEL_LABELS)
                .selected_index(set.log_level)
                .header("日志等级")
                .width(220.0)
                .on_selection_changed(context.callback(MainMessage::SetLogLevel)),
        ));
        children.push(card_body(
            "配置导出与导入",
            StackPanel::new().spacing(8.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        Button::new()
                            .content("导出设置")
                            .on_click(context.message(MainMessage::ExportSettings)),
                        Button::new()
                            .content("导入设置")
                            .on_click(context.message(MainMessage::ImportSettings)),
                        Button::new()
                            .content("重新开始初次配置引导")
                            .on_click(context.message(MainMessage::OnboardingStart)),
                    )),
                TextBlock::new()
                    .text(format!(
                        "文件路径：{}",
                        settings_backup_path().display()
                    ))
                    .font_size(12.0)
                    .opacity(0.7),
            )),
        ));
        children.push(card_body(
            "重置",
            StackPanel::new().spacing(8.0).children((
                TextBlock::new()
                    .text("重置会删除设置文件并回到默认值（模拟设备 + 测试图案），不会触碰设备定义。")
                    .font_size(12.0)
                    .opacity(0.7),
                button_row(vec![
                    Button::new().content("恢复默认设置").on_click(context.message(MainMessage::SettingsResetConfirm(true))).into(),
                    Button::new().content("Cancel reset").on_click(context.message(MainMessage::SettingsResetConfirm(false))).into(),
                    Button::new().content("Reload from host").on_click(context.message(MainMessage::LoadSettings)).into(),
                ]),
            )),
        ));
        children.push(card_body(
            "About",
            StackPanel::new().spacing(6.0).children((
                TextBlock::new().text(ui.connection_text.as_str()),
                TextBlock::new()
                    .text(format!("host {} · protocol v1 · rust-reactor", ui.host_version))
                    .font_size(12.0)
                    .opacity(0.6),
            )),
        ));
        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }
}

fn metric_block(label: &str, value: &str) -> View {
    StackPanel::new().spacing(2.0).children((
        TextBlock::new().text(label).font_size(12.0).opacity(0.7),
        TextBlock::new().text(value).font_size(22.0),
    )).into()
}

impl MainWindow {
    fn onboarding_card(&self, context: &mut ViewContext<Self>) -> View {
        let step = self.onboarding_step;
        let (title, body, action_btn): (&str, &str, View) = match step {
            0 => (
                "初次配置引导（1/4）：烧写并插入 RP2040-Zero",
                "拔掉 RP2040-Zero，按住板载 BOOT 键重新插入 USB，出现 RPI-RP2 盘符后点击下方按钮烧写。已烧写且插好可直接点下一步。",
                Button::new()
                    .content("烧写 RP2040-Zero 固件")
                    .on_click(context.message(MainMessage::FlashRp2040))
                    .into(),
            ),
            1 => (
                "初次配置引导（2/4）：设置 Windows 动态照明",
                "打开 Windows 动态照明 → 背景光控制，将 Razer / RazerAppEngine 拖到列表最顶部，并在雷云中开启所需灯效。",
                Button::new()
                    .content("打开 Windows 动态照明设置")
                    .on_click(context.message(MainMessage::OpenDynamicLighting))
                    .into(),
            ),
            2 => (
                "初次配置引导（3/4）：切换为 RP2040-Zero 数据源",
                "点击下方按钮一键将光源切换为免驱的 RP2040-Zero USB，然后到「设备」页确认已选中实体 ATK FUZZY63 V2 键盘。",
                Button::new()
                    .content("一键设为 RP2040-Zero 光源")
                    .on_click(context.message(MainMessage::OnboardingUseRp2040))
                    .into(),
            ),
            _ => (
                "初次配置引导（4/4）：一键核验并完成",
                "点击下方「一键核验并同步」即可驱动键盘顶灯+底灯同步；完成后此引导不再弹出（可随时在「设置」中重新开启）。",
                Button::new()
                    .content("一键核验并同步")
                    .on_click(context.message(MainMessage::VerifyDevice))
                    .into(),
            ),
        };
        card_body(
            title,
            StackPanel::new().spacing(8.0).children((
                TextBlock::new().text(body).font_size(12.0).opacity(0.85),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        action_btn,
                        Button::new()
                            .content("上一步")
                            .is_enabled(step > 0)
                            .on_click(context.message(MainMessage::OnboardingPrev)),
                        if step < 3 {
                            Button::new()
                                .content("下一步")
                                .on_click(context.message(MainMessage::OnboardingNext))
                        } else {
                            Button::new()
                                .content("完成引导")
                                .on_click(context.message(MainMessage::OnboardingFinish))
                        },
                        Button::new()
                            .content("跳过")
                            .on_click(context.message(MainMessage::OnboardingFinish)),
                    )),
            )),
        )
    }

    fn ha_page(&self, context: &mut ViewContext<Self>) -> View {
        let ha = &self.ha;
        let ui = &self.ui;
        let mut children: Vec<View> = Vec::new();
        children.push(page_title("米家灯具联动（Home Assistant）"));
        if let Some(bar) = self.notice_bar() {
            children.push(bar);
        }
        children.push(card_body(
            "连接与一键配置（局域网 http://）",
            StackPanel::new().spacing(10.0).children((
                TextBlock::new()
                    .text("仅允许支持改变颜色（rgb / rgbw / rgbww / hs / xy）的 light.* 灯光与灯光组接入。若米家中枢网关已通过官方米家集成或 Xiaomi MIoT Auto 本地模式接入 Home Assistant，指令会自动经中枢本地转发。")
                    .font_size(12.0)
                    .opacity(0.75),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(12.0).children((
                    TextBlock::new().text("HA 地址").width(80.0),
                    TextBox::new()
                        .placeholder_text("http://192.168.1.100")
                        .text(ha.host.as_str())
                        .width(320.0)
                        .on_text_changed(context.callback(|s: Rc<str>| MainMessage::HaHost(s.to_string()))),
                    TextBlock::new().text("端口").width(40.0),
                    TextBox::new()
                        .placeholder_text("8123")
                        .text(ha.port.as_str())
                        .width(90.0)
                        .on_text_changed(context.callback(|s: Rc<str>| MainMessage::HaPort(s.to_string()))),
                )),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(12.0).children((
                    TextBlock::new().text("长期令牌").width(80.0),
                    TextBox::new()
                        .placeholder_text("Home Assistant → 个人资料 → 长期访问令牌")
                        .text(ha.token.as_str())
                        .width(474.0)
                        .on_text_changed(context.callback(|s: Rc<str>| MainMessage::HaToken(s.to_string()))),
                )),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                    Button::new()
                        .content("一键配置接入（拉取彩色灯具/灯组）")
                        .on_click(context.message(MainMessage::HaOneClickConnect)),
                    Button::new()
                        .content("应用米家设置")
                        .on_click(context.message(MainMessage::HaApply)),
                )),
                ToggleSwitch::new()
                    .is_on(ha.enabled)
                    .header("启用米家灯具同步")
                    .on_content("已开启")
                    .off_content("已关闭")
                    .on_toggled(context.callback(MainMessage::HaEnabled)),
                row("当前状态", ui.ha_detail.as_str()),
            )),
        ));

        children.push(card_body(
            "推送速度与取色区域",
            StackPanel::new().spacing(8.0).children((
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                    Button::new()
                        .content("Yeelight 极速 (50 ms)")
                        .on_click(context.message(MainMessage::HaPreset(50))),
                    Button::new()
                        .content("Wi-Fi MIoT 常规 (200 ms)")
                        .on_click(context.message(MainMessage::HaPreset(200))),
                    Button::new()
                        .content("Mesh / Zigbee 稳健 (500 ms)")
                        .on_click(context.message(MainMessage::HaPreset(500))),
                )),
                slider_row(
                    "推送间隔 (ms)",
                    ha.min_interval_ms,
                    40.0,
                    1000.0,
                    10.0,
                    format!("{:.0} ms", ha.min_interval_ms),
                    context.callback(MainMessage::HaInterval),
                ),
                slider_row(
                    "变化死区",
                    ha.delta_threshold,
                    0.0,
                    50.0,
                    1.0,
                    format!("{:.0}", ha.delta_threshold),
                    context.callback(MainMessage::HaDelta),
                ),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(16.0).children((
                    TextBlock::new().text("取色区域").width(150.0),
                    ComboBox::new()
                        .items_source(HA_ZONE_LABELS)
                        .selected_index(ha.zone)
                        .width(240.0)
                        .on_selection_changed(context.callback(MainMessage::HaZone)),
                )),
                ToggleSwitch::new()
                    .is_on(ha.turn_off_on_black)
                    .header("纯黑时发送关灯指令 (turn_off)")
                    .on_content("关灯")
                    .off_content("保持最低亮")
                    .on_toggled(context.callback(MainMessage::HaTurnOffOnBlack)),
            )),
        ));

        children.push(card_body(
            "米家灯具光效调节（独立于键盘）",
            StackPanel::new().spacing(8.0).children((
                ToggleSwitch::new()
                    .is_on(ha.auto_brightness)
                    .header("跟随雷蛇颜色明暗自动调光 (brightness)")
                    .on_content("已开启（随雷蛇明暗自动调亮度）")
                    .off_content("已关闭（保持灯具原有亮度）")
                    .on_toggled(context.callback(MainMessage::HaAutoBrightness)),
                slider_row(
                    "亮度",
                    ha.brightness,
                    0.0,
                    2.0,
                    0.05,
                    format!("{:.2}", ha.brightness),
                    context.callback(MainMessage::HaBrightness),
                ),
                slider_row(
                    "饱和度",
                    ha.saturation,
                    0.0,
                    4.0,
                    0.05,
                    format!("{:.2}", ha.saturation),
                    context.callback(MainMessage::HaSaturation),
                ),
                slider_row(
                    "输出增益",
                    ha.output_gain,
                    0.0,
                    6.0,
                    0.1,
                    format!("{:.1}x", ha.output_gain),
                    context.callback(MainMessage::HaOutputGain),
                ),
                slider_row(
                    "暗场截止阈值",
                    ha.black_floor,
                    0.0,
                    60.0,
                    1.0,
                    format!("{:.0}", ha.black_floor),
                    context.callback(MainMessage::HaBlackFloor),
                ),
                slider_row(
                    "暗部降噪",
                    ha.denoise,
                    0.0,
                    20.0,
                    1.0,
                    format!("{:.0}", ha.denoise),
                    context.callback(MainMessage::HaDenoise),
                ),
                Button::new()
                    .content("应用米家光效与连接设置")
                    .on_click(context.message(MainMessage::HaApply)),
            )),
        ));

        let mut light_rows: Vec<View> = Vec::new();
        if ha.discovered.is_empty() {
            let hint = if ha.entities.is_empty() {
                "尚未拉取灯具，请在上方填入地址与令牌后点击「一键配置接入」。".to_string()
            } else {
                format!("已保存 {} 个目标：{}", ha.entities.len(), ha.entities.join(", "))
            };
            light_rows.push(TextBlock::new().text(hint).font_size(12.0).opacity(0.7).into());
        } else {
            let mut areas: Vec<String> = vec!["全部房间".into()];
            let mut sources: Vec<String> = vec!["全部来源".into()];
            for item in &ha.discovered {
                if !item.area.is_empty() && !areas.contains(&item.area) {
                    areas.push(item.area.clone());
                }
                if !item.source.is_empty() && !sources.contains(&item.source) {
                    sources.push(item.source.clone());
                }
            }
            let area_idx = ha.filter_area.unwrap_or(0).min(areas.len().saturating_sub(1));
            let source_idx = ha.filter_source.unwrap_or(0).min(sources.len().saturating_sub(1));
            let selected_area = if area_idx > 0 { Some(areas[area_idx].as_str()) } else { None };
            let selected_source = if source_idx > 0 { Some(sources[source_idx].as_str()) } else { None };

            let filtered_ids: Vec<String> = ha
                .discovered
                .iter()
                .filter(|item| selected_area.map_or(true, |a| item.area == a))
                .filter(|item| selected_source.map_or(true, |s| item.source == s))
                .map(|item| item.entity_id.clone())
                .collect();
            let room_ids: Vec<String> = selected_area
                .map(|a| {
                    ha.discovered
                        .iter()
                        .filter(|item| item.area == a)
                        .map(|item| item.entity_id.clone())
                        .collect()
                })
                .unwrap_or_default();
            let room_label = selected_area.unwrap_or("全部房间").to_string();

            light_rows.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        TextBlock::new().text("房间").width(40.0),
                        ComboBox::new()
                            .items_source(areas.clone())
                            .selected_index(Some(area_idx))
                            .width(180.0)
                            .on_selection_changed(context.callback(MainMessage::HaFilterArea)),
                        TextBlock::new().text("来源").width(40.0),
                        ComboBox::new()
                            .items_source(sources.clone())
                            .selected_index(Some(source_idx))
                            .width(200.0)
                            .on_selection_changed(context.callback(MainMessage::HaFilterSource)),
                    ))
                    .into(),
            );
            light_rows.push(button_row(vec![
                Button::new()
                    .content(format!("全选当前筛选 ({})", filtered_ids.len()))
                    .is_enabled(!filtered_ids.is_empty())
                    .on_click(context.message(MainMessage::HaBatchEntities(
                        filtered_ids.clone(),
                        true,
                        "当前筛选".into(),
                    )))
                    .into(),
                Button::new()
                    .content(format!("放弃当前筛选 ({})", filtered_ids.len()))
                    .is_enabled(!filtered_ids.is_empty())
                    .on_click(context.message(MainMessage::HaBatchEntities(
                        filtered_ids.clone(),
                        false,
                        "当前筛选".into(),
                    )))
                    .into(),
                Button::new()
                    .content(if selected_area.is_some() {
                        format!("接入该房间全部 ({})", room_ids.len())
                    } else {
                        "接入该房间全部（请先选房间）".into()
                    })
                    .is_enabled(selected_area.is_some() && !room_ids.is_empty())
                    .on_click(context.message(MainMessage::HaBatchEntities(
                        room_ids.clone(),
                        true,
                        format!("房间「{room_label}」"),
                    )))
                    .into(),
                Button::new()
                    .content(if selected_area.is_some() {
                        format!("放弃该房间全部 ({})", room_ids.len())
                    } else {
                        "放弃该房间全部（请先选房间）".into()
                    })
                    .is_enabled(selected_area.is_some() && !room_ids.is_empty())
                    .on_click(context.message(MainMessage::HaBatchEntities(
                        room_ids.clone(),
                        false,
                        format!("房间「{room_label}」"),
                    )))
                    .into(),
            ]));
            light_rows.push(
                TextBlock::new()
                    .text("单个切换或批量操作会立即应用到后台；放弃灯光接入后，后台会自动将其恢复为接入前的开关与颜色状态。")
                    .font_size(12.0)
                    .opacity(0.65)
                    .into(),
            );

            let mut shown = 0usize;
            for item in &ha.discovered {
                if let Some(a) = selected_area {
                    if item.area != a {
                        continue;
                    }
                }
                if let Some(s) = selected_source {
                    if item.source != s {
                        continue;
                    }
                }
                shown += 1;
                let id = item.entity_id.clone();
                let selected = ha.entities.contains(&id);
                let meta = format!("[{} · {}]", item.area, item.source);
                let label = if item.is_group {
                    format!(
                        "{meta} [灯组 · {} 成员] {} ({})",
                        item.member_count, item.friendly_name, item.entity_id
                    )
                } else {
                    format!("{meta} {} ({})", item.friendly_name, item.entity_id)
                };
                let id_cb = id.clone();
                light_rows.push(
                    ToggleSwitch::new()
                        .is_on(selected)
                        .header(label)
                        .on_content("已接入")
                        .off_content("未接入")
                        .on_toggled(context.callback(move |on| {
                            MainMessage::HaToggleEntity(id_cb.clone(), on)
                        }))
                        .into(),
                );
            }
            if shown == 0 {
                light_rows.push(
                    TextBlock::new()
                        .text("当前筛选条件下没有匹配的彩色灯具或灯组。")
                        .font_size(12.0)
                        .opacity(0.7)
                        .into(),
                );
            }
        }
        children.push(card_body(
            "已筛选的彩色灯光与灯光组",
            StackPanel::new().spacing(8.0).children(light_rows),
        ));

        ScrollViewer::new()
            .content(StackPanel::new().margin(24.0).spacing(16.0).children(children))
            .into()
    }
}

fn apply_ha_settings(this: &mut MainWindow, context: &ComponentContext<MainWindow>) {
    let mut doc = this.ha.doc.clone().unwrap_or_else(|| json!({}));
    let url = ha_build_url(&this.ha.host, &this.ha.port);
    let zone = this
        .ha
        .zone
        .and_then(|i| HA_ZONE_KINDS.get(i).copied())
        .unwrap_or("avg");
    settings::set(&mut doc, "ha.enabled", json!(this.ha.enabled));
    settings::set(&mut doc, "ha.url", json!(url));
    settings::set(&mut doc, "ha.token", json!(this.ha.token.trim()));
    settings::set(&mut doc, "ha.entities", json!(this.ha.entities));
    settings::set(&mut doc, "ha.min_interval_ms", json!(this.ha.min_interval_ms.round() as u64));
    settings::set(&mut doc, "ha.delta_threshold", json!(this.ha.delta_threshold.round() as u8));
    settings::set(&mut doc, "ha.turn_off_on_black", json!(this.ha.turn_off_on_black));
    settings::set(&mut doc, "ha.auto_brightness", json!(this.ha.auto_brightness));
    settings::set(&mut doc, "ha.zone", json!(zone));
    settings::set(&mut doc, "ha.brightness", json!(this.ha.brightness));
    settings::set(&mut doc, "ha.saturation", json!(this.ha.saturation));
    settings::set(&mut doc, "ha.output_gain", json!(this.ha.output_gain));
    settings::set(&mut doc, "ha.black_floor", json!(this.ha.black_floor.round() as u8));
    settings::set(&mut doc, "ha.denoise", json!(this.ha.denoise.round() as u8));
    let text = serde_json::to_string(&doc).unwrap_or_default();
    this.ha.doc = Some(doc);
    task(
        context,
        Task::ApplySettings,
        json!({ "op": "apply-settings", "settings": text }),
    );
}

fn settings_backup_path() -> std::path::PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let docs = std::path::PathBuf::from(profile).join("Documents");
        if docs.is_dir() {
            return docs.join("ATKBridge-settings.json");
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return std::path::PathBuf::from(local)
            .join("ATK.ChromaBridge")
            .join("ATKBridge-settings.json");
    }
    std::path::PathBuf::from("ATKBridge-settings.json")
}

fn source_note(index: Option<usize>) -> &'static str {
    match index.map(|index| SOURCE_KINDS[index]) {
        Some("usb-lamp-array") => "读取 ATK1 固件的 USB Feature 8，无需虚拟驱动。断开时暂停出帧，每 2 秒重试。有效帧仅表示收到灯光数据，需切换控制方验证雷云接管。",
        Some("lamp-array") => "直接读取本机 ATK 虚拟 LampArray 驱动的 GET_FRAME 帧（Windows 动态照明 / Razer 原生后台写入的颜色）。需要已安装驱动；驱动不在时该源报告不可用，不会退回模拟。",
        Some("lamp-array-mock") => "驱动模拟源：没有签名驱动时用它跑通软件链路，状态会标成 simulated，不会当作真机结果。",
        Some("replay") => "回放录制的帧文件：source.replay_path 指向 JSON（每帧是键序的 [r,g,b] 三色数组）。",
        Some("chroma") => "读取 Chroma 4.x 共享内存环。这是逆向得到的通道，读到的是「应用程序请求渲染」的帧，不是 Synapse 自身合成结果。",
        Some("screen") => "本地屏幕采集。若 GPU 采集不可用，会退化为模拟采样器，并在设备页与概览页明确标注。",
        Some("static") => "单一颜色，用于确认写入链路。",
        Some("test-pattern") => "生成的动画，用于验证整条管线而不需要屏幕或键盘。",
        Some("off") => "停止输出；键盘保留自身固件灯效。",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// Tray panel
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct TrayInput {
    app: Callback<AppMessage>,
}

#[derive(Clone)]
enum FlyoutMessage {
    TraySignal(tray::Signal),
    StatusPolled(Value),
    LogsPolled(Value),
    Refresh,
    TogglePause,
    SetAutostart(bool),
    TaskDone(Task, Result<Value, String>),
    OpenMain,
    Quit,
}

struct TrayPanel {
    app: Callback<AppMessage>,
    ui: UiState,
    paused: bool,
    logs: Vec<LogRow>,
    error: Option<String>,
}

impl Component for TrayPanel {
    type Input = TrayInput;
    type Message = FlyoutMessage;

    fn create(input: &TrayInput, context: &ComponentContext<Self>) -> Self {
        let completion = context.completion();
        std::thread::spawn(move || loop {
            let value = fetch_status();
            if !completion
                .clone()
                .complete_with(move || FlyoutMessage::StatusPolled(value))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(700));
        });
        let completion = context.completion();
        std::thread::spawn(move || loop {
            let value = client::call_value(&json!({ "op": "logs", "since": 0 }))
                .unwrap_or_else(|error| json!({ "op": "error", "message": error }));
            if !completion
                .clone()
                .complete_with(move || FlyoutMessage::LogsPolled(value))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(1500));
        });
        let completion = context.completion();
        std::thread::spawn(move || loop {
            if let Some(signal) = EVENTS.get().and_then(|events| events.wait(500)) {
                if !completion
                    .clone()
                    .complete_with(move || FlyoutMessage::TraySignal(signal))
                {
                    break;
                }
            }
        });
        Self {
            app: input.app.clone(),
            ui: UiState::new(),
            paused: false,
            logs: Vec::new(),
            error: None,
        }
    }

    fn update(&mut self, message: FlyoutMessage, context: &ComponentContext<Self>) {
        match message {
            FlyoutMessage::TraySignal(signal) => match signal {
                tray::Signal::ShowMain => self.app.call(AppMessage::ShowMain),
                tray::Signal::ShowFlyout => self.app.call(AppMessage::ShowFlyout),
            },
            FlyoutMessage::StatusPolled(value) => {
                self.ui.apply_status(value);
            }
            FlyoutMessage::LogsPolled(value) => {
                if let Ok((rows, _)) = client::logs_from_value(value) {
                    self.logs = rows;
                }
            }
            FlyoutMessage::Refresh => {
                context.spawn_background(|_| {
                    let value = fetch_status();
                    FlyoutMessage::StatusPolled(value)
                });
            }
            FlyoutMessage::TogglePause => {
                let paused = !self.paused;
                context.spawn_background(move |_| {
                    FlyoutMessage::TaskDone(
                        Task::Pause,
                        client::call_value(&json!({ "op": "set-paused", "paused": paused })),
                    )
                });
            }
            FlyoutMessage::SetAutostart(enabled) => {
                context.spawn_background(move |_| {
                    FlyoutMessage::TaskDone(
                        Task::Autostart,
                        client::call_value(&json!({ "op": "set-autostart", "enabled": enabled })),
                    )
                });
            }
            FlyoutMessage::TaskDone(task, result) => match task {
                Task::Pause => {
                    if let Err(message) = result {
                        self.error = Some(message);
                    }
                }
                Task::Autostart => {
                    if let Err(message) = result {
                        self.error = Some(message);
                    }
                }
                Task::Shutdown => {
                    self.app.call(AppMessage::Exit);
                }
                _ => {}
            },
            FlyoutMessage::OpenMain => self.app.call(AppMessage::ShowMain),
            FlyoutMessage::Quit => {
                context.spawn_background(|_| {
                    let result = client::call_value(&json!({ "op": "shutdown" }));
                    FlyoutMessage::TaskDone(Task::Shutdown, result)
                });
            }
        }
    }

    fn view(&self, _: &TrayInput, context: &mut ViewContext<Self>) -> View {
        context.window_visuals(
            WindowVisuals::new()
                .client_size(372.0, 460.0)
                .is_always_on_top(true)
                .is_minimizable(false)
                .is_maximizable(false),
        );
        let ui = &self.ui;
        let device = if ui.device_name == "—" {
            "（后台未上报设备名）".to_string()
        } else {
            ui.device_name.replace(" (simulated)", "")
        };
        let mut log_lines: Vec<View> = Vec::new();
        for line in self.logs.iter().rev().take(6).rev() {
            log_lines.push(
                TextBlock::new()
                    .text(format!("{} {} {}", line.time, line.level, line.message))
                    .font_size(11.0)
                    .into(),
            );
        }
        if log_lines.is_empty() {
            log_lines.push(TextBlock::new().text("暂无日志。").into());
        }
        context.window_frame(
            "ATK ChromaBridge",
            StackPanel::new().margin(16.0).spacing(10.0).children((
                TextBlock::new().text(device.as_str()).font_size(20.0),
                TextBlock::new().text(format!(
                    "{} · {}",
                    if ui.simulated_device { "模拟设备" } else { "实机" },
                    if ui.firmware.is_empty() { "固件未读" } else { &ui.firmware }
                )),
                TextBlock::new().text(format!(
                    "{} · {} · {:.1} FPS",
                    if ui.host_reachable { "已连接" } else { "未连接" },
                    if ui.source_name == "—" { "—" } else { &ui.source_name },
                    ui.fps.parse::<f32>().unwrap_or(0.0)
                )),
                ToggleSwitch::new()
                    .is_on(ui.autostart)
                    .header("登录时自动启动后台")
                    .on_content("开")
                    .off_content("关")
                    .on_toggled(context.callback(FlyoutMessage::SetAutostart)),
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                    Button::new()
                        .content(if self.paused { "继续" } else { "暂停" })
                        .on_click(context.message(FlyoutMessage::TogglePause)),
                    Button::new()
                        .content("打开主界面")
                        .on_click(context.message(FlyoutMessage::OpenMain)),
                    Button::new()
                        .content("退出")
                        .on_click(context.message(FlyoutMessage::Quit)),
                )),
                card_body("最近日志", StackPanel::new().spacing(2.0).children(log_lines)),
                TextBlock::new()
                    .text(self.error.clone().unwrap_or_else(|| "700 ms 轮询后台状态".into()))
                    .opacity(0.6),
            )),
        )
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() {
    let _ = EVENTS.set(tray::Events::create());

    if !tray::acquire_single_instance() {
        tray::signal(tray::SHOW_MAIN);
        return;
    }

    let start = if std::env::args().any(|argument| argument.eq_ignore_ascii_case("--tray-flyout")) {
        StartScreen::Flyout
    } else {
        StartScreen::Main
    };

    App::run_application::<BridgeApp>(start).unwrap();
}

#[allow(dead_code)]
fn _unused(request: &Request) -> Value {
    serde_json::to_value(request).unwrap_or(Value::Null)
}








/// Pick the first real hardware device the host scans, skipping the simulator.
fn auto_select_hardware() -> Result<Value, String> {
    let scanned = client::call_value(&json!({ "op": "scan" }))?;
    let devices = client::devices_from_value(scanned)?;
    let Some(device) = devices.into_iter().find(|device| !device.simulated) else {
        return Err("没有找到真实设备（扫描结果里只有模拟设备）。".into());
    };
    client::call_value(&json!({
        "op": "select-device",
        "backend": device.backend,
        "model_id": device.model_id,
        "hid_path": device.hid_path
    }))
}




