//! ATK.ChromaBridge foreground UI, rewritten with rust-reactor (`windows-reactor`).
//!
//! The shape of the process is unchanged: a resident `atkbridge-host` owns the
//! lighting loop and the tray icon, this process only draws. Tray clicks are
//! delivered through two session events (`tray.rs`): left click asks for the
//! main window, right click asks for the small tray panel.
//!
//! The main window is one component with a `NavigationView`; the tray panel is
//! a second, smaller window. Both live off the same pipe client.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod client;
mod tray;

use bridge_core::ipc::{Request, Response};
use client::{DeviceRow, StatusView};
use std::rc::Rc;
use std::sync::OnceLock;
use windows_reactor::*;

static EVENTS: OnceLock<tray::Events> = OnceLock::new();

// ---------------------------------------------------------------------------
// Application root: the two windows and the message routing between them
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

fn fetch_status() -> Result<StatusView, String> {
    let response = client::call(&Request::Status)?;
    StatusView::from_response(response)
}

fn fetch_logs() -> Result<Vec<String>, String> {
    let response = client::call(&Request::Logs { since: 0 })?;
    client::logs_from_response(response)
}

fn wait_for_signal(timeout_ms: u32) -> Option<tray::Signal> {
    EVENTS.get().and_then(|events| events.wait(timeout_ms))
}

fn row(label: &str, value: &str) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(12.0)
        .children((
            TextBlock::new().text(label).opacity(0.6).width(170.0),
            TextBlock::new().text(value),
        ))
        .into()
}

fn card(title: &str, body: impl Into<View>) -> View {
    let body: View = body.into();
    Border::new()
        .corner_radius(8.0)
        .padding(16.0)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .content(
            StackPanel::new().spacing(8.0).children((
                TextBlock::new().text(title).font_size(16.0),
                body,
            )),
        )
        .into()
}

fn page_stack() -> StackPanel {
    StackPanel::new().margin(24.0).spacing(16.0)
}

fn on_off(value: bool) -> &'static str {
    if value { "是" } else { "否" }
}

const SOURCES: [(&str, &str); 6] = [
    ("Chroma（共享内存）", "chroma"),
    ("屏幕感应（本地采集）", "screen"),
    ("静态颜色", "static"),
    ("测试图案", "test-pattern"),
    ("LampArray（虚拟驱动）", "lamp-array"),
    ("关闭（保持键盘原有效果）", "off"),
];

// ---------------------------------------------------------------------------
// Main window
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct MainInput {
    app: Callback<AppMessage>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Device,
    Lighting,
    Chroma,
    Screen,
    Logs,
    Diagnostics,
    Settings,
}

#[derive(Clone)]
enum MainMessage {
    Wake(Option<tray::Signal>),
    Status(Result<StatusView, String>),
    Navigate(Option<String>),
    Refresh,
    TogglePause,
    Paused(Result<String, String>),
    ToggleRelease,
    Scan,
    DeviceList(Result<Vec<DeviceRow>, String>),
    SelectDevice(usize),
    SetSource(Option<usize>),
    SourceSet(Result<String, String>),
    SetAutostart(bool),
    AutostartDone(Result<String, String>),
    RefreshLogs,
    LogsReady(Result<Vec<String>, String>),
    Diagnostics,
    DiagnosticsReady(Result<String, String>),
    OpenLogFolder,
    LogFolder(Result<String, String>),
    ActionDone(Result<String, String>),
    Quit,
}

struct MainWindow {
    app: Callback<AppMessage>,
    page: Page,
    status: StatusView,
    connected: bool,
    paused: bool,
    error: Option<String>,
    notice: Option<String>,
    devices: Vec<DeviceRow>,
    logs: Vec<String>,
    diag: String,
    source_choice: Option<usize>,
}

impl Component for MainWindow {
    type Input = MainInput;
    type Message = MainMessage;

    fn create(input: &MainInput, context: &ComponentContext<Self>) -> Self {
        arm_wait(context);
        context.spawn_background(|_| MainMessage::Status(fetch_status()));
        Self {
            app: input.app.clone(),
            page: Page::Overview,
            status: StatusView::default(),
            connected: false,
            paused: false,
            error: None,
            notice: None,
            devices: Vec::new(),
            logs: Vec::new(),
            diag: String::new(),
            source_choice: None,
        }
    }

    fn update(&mut self, message: MainMessage, context: &ComponentContext<Self>) {
        match message {
            MainMessage::Wake(signal) => {
                arm_wait(context);
                match signal {
                    Some(tray::Signal::ShowMain) => self.app.call(AppMessage::ShowMain),
                    Some(tray::Signal::ShowFlyout) => self.app.call(AppMessage::ShowFlyout),
                    None => {
                        context
                            .spawn_background(|_| MainMessage::Status(fetch_status()));
                    }
                }
            }
            MainMessage::Status(result) => match result {
                Ok(status) => {
                    self.connected = true;
                    self.error = None;
                    self.paused = !status.running;
                    self.status = status;
                }
                Err(message) => {
                    self.connected = false;
                    self.error = Some(message);
                }
            },
            MainMessage::Navigate(tag) => {
                if let Some(tag) = tag {
                    self.page = match tag.as_str() {
                        "device" => Page::Device,
                        "lighting" => Page::Lighting,
                        "chroma" => Page::Chroma,
                        "screen" => Page::Screen,
                        "logs" => Page::Logs,
                        "diagnostics" => Page::Diagnostics,
                        "settings" => Page::Settings,
                        _ => Page::Overview,
                    };
                }
            }
            MainMessage::Refresh => {
                context.spawn_background(|_| MainMessage::Status(fetch_status()));
            }
            MainMessage::TogglePause => {
                let paused = !self.paused;
                self.paused = paused;
                context.spawn_background(move |_| {
                    MainMessage::Paused(
                        client::call(&Request::SetPaused { paused })
                            .and_then(client::ok_from_response),
                    )
                });
            }
            MainMessage::Paused(result) => match result {
                Ok(_) => {
                    self.notice = Some(format!(
                        "已{}",
                        if self.paused { "暂停" } else { "继续" }
                    ));
                    context.spawn_background(|_| MainMessage::Status(fetch_status()));
                }
                Err(message) => self.error = Some(message),
            },
            MainMessage::ToggleRelease => {
                context.spawn_background(|_| {
                    MainMessage::ActionDone(
                        client::call(&Request::Release).and_then(client::ok_from_response),
                    )
                });
            }
            MainMessage::Scan => {
                context.spawn_background(|_| {
                    MainMessage::DeviceList(
                        client::call(&Request::Scan).and_then(client::devices_from_response),
                    )
                });
            }
            MainMessage::DeviceList(result) => match result {
                Ok(devices) => {
                    self.devices = devices;
                    self.notice = Some(format!("扫描到 {} 个设备", self.devices.len()));
                }
                Err(message) => self.error = Some(message),
            },
            MainMessage::SelectDevice(index) => {
                if let Some(device) = self.devices.get(index).cloned() {
                    let request = Request::SelectDevice {
                        backend: device.backend.clone(),
                        model_id: device.model_id.clone(),
                        hid_path: device.hid_path.clone(),
                    };
                    context.spawn_background(move |_| {
                        MainMessage::ActionDone(
                            client::call(&request).and_then(client::ok_from_response),
                        )
                    });
                }
            }
            MainMessage::SetSource(index) => {
                self.source_choice = index;
                if let Some((_, kind)) = index.and_then(|index| SOURCES.get(index)) {
                    let kind = kind.to_string();
                    context.spawn_background(move |_| {
                        MainMessage::SourceSet(
                            client::call(&Request::SetSource { kind })
                                .and_then(client::ok_from_response),
                        )
                    });
                }
            }
            MainMessage::SourceSet(result) => match result {
                Ok(detail) => self.notice = Some(format!("灯光来源已切换：{detail}")),
                Err(message) => self.error = Some(message),
            },
            MainMessage::SetAutostart(enabled) => {
                context.spawn_background(move |_| {
                    MainMessage::AutostartDone(
                        client::call(&Request::SetAutostart { enabled })
                            .and_then(client::ok_from_response),
                    )
                });
            }
            MainMessage::AutostartDone(result) => match result {
                Ok(detail) => {
                    self.notice = Some(detail);
                    context.spawn_background(|_| MainMessage::Status(fetch_status()));
                }
                Err(message) => self.error = Some(message),
            },
            MainMessage::RefreshLogs => {
                context.spawn_background(|_| {
                    MainMessage::LogsReady(client::call(&Request::Logs { since: 0 })
                        .and_then(client::logs_from_response))
                });
            }
            MainMessage::LogsReady(result) => match result {
                Ok(logs) => self.logs = logs,
                Err(message) => self.error = Some(message),
            },
            MainMessage::Diagnostics => {
                context.spawn_background(|_| {
                    MainMessage::DiagnosticsReady(
                        client::call(&Request::Diagnostics)
                            .and_then(client::diagnostics_from_response),
                    )
                });
            }
            MainMessage::DiagnosticsReady(result) => match result {
                Ok(json) => self.diag = json,
                Err(message) => self.error = Some(message),
            },
            MainMessage::OpenLogFolder => {
                context.spawn_background(|_| {
                    MainMessage::LogFolder(
                        client::call(&Request::LogPath)
                            .and_then(client::log_path_from_response),
                    )
                });
            }
            MainMessage::LogFolder(result) => match result {
                Ok(directory) => {
                    self.notice = Some(format!("日志目录：{directory}"));
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(&directory)
                        .spawn();
                }
                Err(message) => self.error = Some(message),
            },
            MainMessage::ActionDone(result) => match result {
                Ok(detail) => {
                    self.notice = Some(detail);
                    context.spawn_background(|_| MainMessage::Status(fetch_status()));
                }
                Err(message) => self.error = Some(message),
            },
            MainMessage::Quit => {
                context.spawn_background(|_| {
                    let _ = client::call(&Request::Shutdown);
                    MainMessage::ActionDone(Ok("已请求后台退出".into()))
                });
                self.app.call(AppMessage::Exit);
            }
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
                .menu_items((
                    NavigationViewItem::new()
                        .tag("overview")
                        .content("Overview")
                        .is_selected(self.page == Page::Overview),
                    NavigationViewItem::new()
                        .tag("device")
                        .content("Device")
                        .is_selected(self.page == Page::Device),
                    NavigationViewItem::new()
                        .tag("lighting")
                        .content("Lighting")
                        .is_selected(self.page == Page::Lighting),
                    NavigationViewItem::new()
                        .tag("chroma")
                        .content("Chroma 接入")
                        .is_selected(self.page == Page::Chroma),
                    NavigationViewItem::new()
                        .tag("screen")
                        .content("Screen mapping")
                        .is_selected(self.page == Page::Screen),
                    NavigationViewItem::new()
                        .tag("logs")
                        .content("Logs")
                        .is_selected(self.page == Page::Logs),
                    NavigationViewItem::new()
                        .tag("diagnostics")
                        .content("Diagnostics")
                        .is_selected(self.page == Page::Diagnostics),
                    NavigationViewItem::new()
                        .tag("settings")
                        .content("Settings")
                        .is_selected(self.page == Page::Settings),
                ))
                .on_selection_changed(context.callback(|tag: Option<Rc<str>>| MainMessage::Navigate(tag.map(|tag| tag.to_string()))))
                .content(ScrollViewer::new().content(page)),
        )
    }
}

fn arm_wait(context: &ComponentContext<MainWindow>) {
    context.spawn_background(|_| MainMessage::Wake(wait_for_signal(800)));
}

impl MainWindow {
    fn page_view(&self, context: &mut ViewContext<Self>) -> View {
        match self.page {
            Page::Overview => self.overview_page(context),
            Page::Device => self.device_page(context),
            Page::Lighting => self.lighting_page(context),
            Page::Chroma => self.chroma_page(context),
            Page::Screen => self.screen_page(),
            Page::Logs => self.logs_page(context),
            Page::Diagnostics => self.diagnostics_page(context),
            Page::Settings => self.settings_page(context),
        }
    }

    fn connection_text(&self) -> String {
        if self.connected {
            format!(
                "已连接 · {}",
                if self.status.simulated {
                    "模拟设备"
                } else {
                    "实机"
                }
            )
        } else {
            "后台未连接".into()
        }
    }

    fn overview_page(&self, context: &mut ViewContext<Self>) -> View {
        let status = &self.status;
        let mut cards: Vec<View> = Vec::new();

        cards.push(card(
            "桥接状态 / Bridge status",
            StackPanel::new().spacing(8.0).children((
                row("后台", &self.connection_text()),
                row("设备", &status.device_name),
                row("固件", &status.firmware),
                row("灯光来源", &status.source_name),
                row(
                    "调度",
                    &format!(
                        "目标 {} Hz / 实际 {} Hz",
                        status.target_hz, status.effective_hz
                    ),
                ),
                row("帧率", &format!("{:.1} FPS", status.fps)),
                row("软件延迟 p95", &format!("{:.2} ms", status.latency_ms)),
                row("帧数 / 已写 LED", &format!("{} / {}", status.frames, status.leds_written)),
                row("最后错误", if status.last_error.is_empty() { "—" } else { &status.last_error }),
            )),
        ));

        if let Some(error) = &self.error {
            cards.push(card(
                "错误",
                TextBlock::new().text(error.as_str()),
            ));
        }
        if let Some(notice) = &self.notice {
            cards.push(card("提示", TextBlock::new().text(notice.as_str())));
        }

        cards.push(card(
            "操作",
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .content(if self.paused { "继续灯光" } else { "暂停灯光" })
                        .on_click(context.message(MainMessage::TogglePause)),
                    Button::new()
                        .content("释放给键盘自身")
                        .on_click(context.message(MainMessage::ToggleRelease)),
                    Button::new()
                        .content("刷新")
                        .on_click(context.message(MainMessage::Refresh)),
                )),
        ));

        page_stack().children(cards).into()
    }

    fn device_page(&self, context: &mut ViewContext<Self>) -> View {
        let status = &self.status;
        let device_card = card(
            "Connected device",
            StackPanel::new().spacing(8.0).children((
                row("Name", &status.device_name),
                row("Model id", &status.device_model),
                row("Firmware", &status.firmware),
                row("Session traffic", &status.stats),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        Button::new()
                            .content("Scan")
                            .on_click(context.message(MainMessage::Scan)),
                        Button::new()
                            .content("Refresh")
                            .on_click(context.message(MainMessage::Refresh)),
                    )),
            )),
        );

        let mut list: Vec<View> = Vec::new();
        for (index, device) in self.devices.iter().enumerate() {
            list.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        StackPanel::new()
                            .spacing(2.0)
                            .width(720.0)
                            .children((
                                TextBlock::new().text(device.name.as_str()),
                                TextBlock::new().text(device.detail.as_str()).opacity(0.6),
                            )),
                        Button::new()
                            .content("Use this")
                            .on_click(context.message(MainMessage::SelectDevice(index))),
                    ))
                    .into(),
            );
        }
        if list.is_empty() {
            list.push(TextBlock::new().text("还没有扫描。点 Scan 列出匹配 ATK 集合的设备与模拟设备。").into());
        }

        let scan_card = card("Available devices", StackPanel::new().spacing(8.0).children(list));

        page_stack().children((device_card, scan_card)).into()
    }

    fn lighting_page(&self, context: &mut ViewContext<Self>) -> View {
        let status = &self.status;
        page_stack()
            .children((
                card(
                    "Source",
                    StackPanel::new().spacing(8.0).children((
                        TextBlock::new().text("灯光来源决定颜色从哪里来；切换立即生效。"),
                        ComboBox::new()
                            .items_source(SOURCES.iter().map(|(label, _)| *label))
                            .selected_index(self.source_choice)
                            .placeholder_text("选择灯光来源")
                            .on_selection_changed(context.callback(MainMessage::SetSource)),
                        row("当前来源", &status.source_name),
                        row(
                            "可用",
                            if status.source_available { "可用" } else { "不可用" },
                        ),
                    )),
                ),
                card(
                    "Output",
                    StackPanel::new().spacing(8.0).children((
                        row("灯光", if self.paused { "已暂停" } else { "运行中" }),
                        row("目标 / 实际 Hz", &format!("{} / {}", status.target_hz, status.effective_hz)),
                        row("输出帧率", &format!("{:.1} FPS", status.fps)),
                        Button::new()
                            .content(if self.paused { "继续灯光" } else { "暂停灯光" })
                            .on_click(context.message(MainMessage::TogglePause)),
                    )),
                ),
            ))
            .into()
    }

    fn chroma_page(&self, context: &mut ViewContext<Self>) -> View {
        page_stack()
            .children((
                card(
                    "Chroma access",
                    StackPanel::new().spacing(8.0).children((
                        TextBlock::new().text(
                            "这一页只报告事实：虚拟设备、驱动、拓扑、以及原生接入的验证结果。后台没有上报的项显示为未知。",
                        ),
                        row("后台连接", &self.connection_text()),
                        row("来源", &self.status.source_name),
                        row("设备", &self.status.device_name),
                    )),
                ),
                card(
                    "Actions",
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((
                            Button::new()
                                .content("重新连接")
                                .on_click(context.message(MainMessage::Refresh)),
                            Button::new()
                                .content("打开 Windows 动态照明设置")
                                .on_click(|| {
                                    let _ = std::process::Command::new("cmd")
                                        .args(["/C", "start", "ms-settings:personalization-lighting"])
                                        .spawn();
                                }),
                            Button::new().content("诊断").on_click(context.message(MainMessage::Diagnostics)),
                        )),
                ),
            ))
            .into()
    }

    fn screen_page(&self) -> View {
        page_stack()
            .children((
                card(
                    "Screen mapping",
                    StackPanel::new().spacing(8.0).children((
                        row("Capture backend", &self.status.source_name),
                        TextBlock::new().text(
                            "屏幕内容仅在本机内存中处理，不上传、不录制、不落盘。采样范围在后台设置里配置。",
                        ),
                    )),
                ),
            ))
            .into()
    }

    fn logs_page(&self, context: &mut ViewContext<Self>) -> View {
        let mut lines: Vec<View> = Vec::new();
        for line in &self.logs {
            lines.push(TextBlock::new().text(line.as_str()).font_size(12.0).into());
        }
        if lines.is_empty() {
            lines.push(TextBlock::new().text("暂无日志。点 Refresh 拉取。").into());
        }
        page_stack()
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        Button::new()
                            .content("Refresh")
                            .on_click(context.message(MainMessage::RefreshLogs)),
                        Button::new()
                            .content("Open log folder")
                            .on_click(context.message(MainMessage::OpenLogFolder)),
                    )),
                card("Log", StackPanel::new().spacing(4.0).children(lines)),
            ))
            .into()
    }

    fn diagnostics_page(&self, context: &mut ViewContext<Self>) -> View {
        let status = &self.status;
        let diag_text = if self.diag.is_empty() {
            "还没有拉取诊断。点 Refresh diagnostics。".to_string()
        } else {
            self.diag.chars().take(4000).collect()
        };
        page_stack()
            .children((
                card(
                    "Diagnostics",
                    StackPanel::new().spacing(8.0).children((
                        row("Session traffic", &status.stats),
                        row("Frames / writes", &format!("{} / {}", status.frames, status.leds_written)),
                        row("Write ms", &format!("{:.2}", status.write_ms)),
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .children((
                                Button::new()
                                    .content("Refresh diagnostics")
                                    .on_click(context.message(MainMessage::Diagnostics)),
                                Button::new()
                                    .content("Release lighting")
                                    .on_click(context.message(MainMessage::ToggleRelease)),
                            )),
                        TextBlock::new().text(diag_text.as_str()).font_size(12.0),
                    )),
                ),
            ))
            .into()
    }

    fn settings_page(&self, context: &mut ViewContext<Self>) -> View {
        page_stack()
            .children((
                card(
                    "Startup and lifetime",
                    StackPanel::new().spacing(8.0).children((
                        ToggleSwitch::new()
                            .is_on(self.status.autostart)
                            .header("登录时自动启动后台")
                            .on_content("开")
                            .off_content("关")
                            .on_toggled(context.callback(MainMessage::SetAutostart)),
                        TextBlock::new().text(
                            "后台是独立进程（atkbridge-host.exe），关闭此窗口不会停止灯效；托盘图标在后台进程里。",
                        ),
                    )),
                ),
                card(
                    "About",
                    StackPanel::new().spacing(8.0).children((
                        row("连接", &self.connection_text()),
                        Button::new()
                            .content("刷新")
                            .on_click(context.message(MainMessage::Refresh)),
                        Button::new()
                            .content("退出后台并退出")
                            .on_click(context.message(MainMessage::Quit)),
                    )),
                ),
            ))
            .into()
    }
}

// ---------------------------------------------------------------------------
// Tray panel (the small window the tray's right click asks for)
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct TrayInput {
    app: Callback<AppMessage>,
}

#[derive(Clone)]
enum FlyoutMessage {
    Wake(Option<tray::Signal>),
    Status(Result<StatusView, String>),
    Logs(Result<Vec<String>, String>),
    Refresh,
    TogglePause,
    Paused(Result<String, String>),
    SetAutostart(bool),
    AutostartDone(Result<String, String>),
    ActionDone(Result<String, String>),
    OpenMain,
    Quit,
}

struct TrayPanel {
    app: Callback<AppMessage>,
    status: StatusView,
    connected: bool,
    paused: bool,
    error: Option<String>,
    logs: Vec<String>,
}

impl Component for TrayPanel {
    type Input = TrayInput;
    type Message = FlyoutMessage;

    fn create(input: &TrayInput, context: &ComponentContext<Self>) -> Self {
        context.spawn_background(|_| FlyoutMessage::Wake(wait_for_signal(700)));
        context.spawn_background(|_| FlyoutMessage::Status(fetch_status()));
        context.spawn_background(|_| FlyoutMessage::Logs(fetch_logs()));
        Self {
            app: input.app.clone(),
            status: StatusView::default(),
            connected: false,
            paused: false,
            error: None,
            logs: Vec::new(),
        }
    }

    fn update(&mut self, message: FlyoutMessage, context: &ComponentContext<Self>) {
        match message {
            FlyoutMessage::Wake(signal) => {
                context.spawn_background(|_| FlyoutMessage::Wake(wait_for_signal(700)));
                match signal {
                    Some(tray::Signal::ShowMain) => {
                        self.app.call(AppMessage::ShowMain);
                    }
                    Some(tray::Signal::ShowFlyout) => {
                        self.app.call(AppMessage::ShowFlyout);
                    }
                    None => {
                        context.spawn_background(|_| FlyoutMessage::Status(fetch_status()));
                    }
                }
            }
            FlyoutMessage::Status(result) => match result {
                Ok(status) => {
                    self.connected = true;
                    self.error = None;
                    self.paused = !status.running;
                    self.status = status;
                }
                Err(message) => {
                    self.connected = false;
                    self.error = Some(message);
                }
            },
            FlyoutMessage::Logs(result) => match result {
                Ok(logs) => self.logs = logs,
                Err(message) => self.error = Some(message),
            },
            FlyoutMessage::Refresh => {
                context.spawn_background(|_| FlyoutMessage::Status(fetch_status()));
                context.spawn_background(|_| FlyoutMessage::Logs(fetch_logs()));
            }
            FlyoutMessage::TogglePause => {
                let paused = !self.paused;
                self.paused = paused;
                context.spawn_background(move |_| {
                    FlyoutMessage::Paused(
                        client::call(&Request::SetPaused { paused })
                            .and_then(client::ok_from_response),
                    )
                });
            }
            FlyoutMessage::Paused(result) | FlyoutMessage::AutostartDone(result) | FlyoutMessage::ActionDone(result) => match result {
                Ok(_) => {
                    context.spawn_background(|_| FlyoutMessage::Status(fetch_status()));
                }
                Err(message) => self.error = Some(message),
            },
            FlyoutMessage::SetAutostart(enabled) => {
                context.spawn_background(move |_| {
                    FlyoutMessage::AutostartDone(
                        client::call(&Request::SetAutostart { enabled })
                            .and_then(client::ok_from_response),
                    )
                });
            }
            FlyoutMessage::OpenMain => {
                self.app.call(AppMessage::ShowMain);
            }
            FlyoutMessage::Quit => {
                context.spawn_background(|_| {
                    let _ = client::call(&Request::Shutdown);
                    FlyoutMessage::ActionDone(Ok("已请求后台退出".into()))
                });
                self.app.call(AppMessage::Exit);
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

        let status = &self.status;
        let device = if status.device_name.is_empty() {
            "（后台未上报设备名）".to_string()
        } else {
            status.device_name.replace(" (simulated)", "")
        };
        let mut log_lines: Vec<View> = Vec::new();
        for line in self.logs.iter().rev().take(6).rev() {
            log_lines.push(TextBlock::new().text(line.as_str()).font_size(11.0).into());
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
                    if status.simulated { "模拟设备" } else { "实机" },
                    if status.firmware.is_empty() { "固件未读" } else { &status.firmware }
                )),
                TextBlock::new().text(format!(
                    "{} · {} · {:.1} FPS",
                    if self.connected { "已连接" } else { "未连接" },
                    if status.source_name.is_empty() { "—" } else { &status.source_name },
                    status.fps
                )),
                ToggleSwitch::new()
                    .is_on(status.autostart)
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
                card("最近日志", StackPanel::new().spacing(2.0).children(log_lines)),
                TextBlock::new().text(
                    if let Some(error) = &self.error {
                        error.as_str()
                    } else {
                        "700 ms 轮询后台状态"
                    },
                )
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
        // Another copy owns the windows: forward the request to it and leave.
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

// Keep the Response import meaningful for future response variants.
#[allow(dead_code)]
fn _response_is_the_wire_type(response: Response) -> Response {
    response
}




