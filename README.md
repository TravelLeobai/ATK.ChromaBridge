# ATK.ChromaBridge

让 **ATK VELOTA FUZZY63 V2**（Hall-effect 键盘，VID `373B` / PID `12A6`，usage `FF60:0061`，63 键，8K）通过 **RP2040-Zero USB HID LampArray（推荐免驱）** 或可选虚拟 HID LampArray 驱动，接入 Windows 动态照明与 Razer Chroma（`RazerAppEngine` / `razerwdl`），并将灯光实时同步至实体键盘。

不冒充 Razer 的 VID/PID，不改 Synapse，不改 `Devices.xml`/白名单，不注入 Synapse，不绕过驱动签名，不动宿主 HVCI / Secure Boot / testsigning。

## 当前版本亮点（2026-12-22）

- **Home Assistant / 米家灯效联动（v0.3.0）**：
  - 新增 **米家联动** 页，纯 std WebSocket 客户端直连 Home Assistant（HTTP/WS），按能力筛选 light.* 实体与分组（rgb / rgbw / rgbww / hs / xy）。
  - 最新帧合并（transition: 0）+ 变化阈值，自动亮度（按处理后峰值发 1..255 动态亮度并归一回 gb_color），可选 	urn_off_on_black。
  - 用 HA 注册表补全区域/平台信息，支持按房间/筛选一键全选；接管前快照每盏灯原状态，停止、禁用或关闭时自动还原。
- **低光过滤**：lower_gain（0.0–2.0x，平衡上下灯位亮度）、lack_floor（0–60 截断后线性重映射）、denoise（0–20 低彩度折叠），抑制近黑画面的杂光。
- **高刷与色彩增强**：120 FPS 目标帧率、sRGB 输出增益 0–6x、饱和度上限 4.0、纯黑熄灭（移除 dark_boost 0.02 底噪）、配置文件导出/导入。
- **Velota 顶/底双平面输出**：按 led_upper / led_lower 读满 126 颗灯，移除写死黑灯槽，保留 Caps Lock 红色覆写；RP2040-Zero 一键烧写（设置 → 硬件调试与固件工具）。
- **中文精简界面 + 4 步首次运行向导**：总览只留「一键核验并同步 / 暂停·恢复同步 / 停止并恢复原厂灯效」；虚拟驱动选项合并到一页；新增可重启的首次运行向导。
- **Windows 安装包 ATK-Bridge-Setup-x64.exe（含 SHA256 校验文件）**。

- **RP2040-Zero 免驱方案已实板打通**：
  - 无需在宿主机安装未签名的虚拟内核驱动，也无需关闭内存完整性（HVCI）。
  - Windows 原生识别 `ATK Chroma USB Bridge`（`VID_CAFE&PID_A763`），Rust 后台通过自定义 HID Feature 8 读取 63 键实时 RGB 帧并转发给实体键盘。
  - **内置一键烧写**：已集成 RP2040-Zero `ATK-Zero-Lab.uf2` 自动检测与烧写功能（位于 **设置 → 硬件调试与固件工具**），严格校验 `RPI-RP2` 与 `INFO_UF2.TXT`（仅适配 RP2040-Zero，自动跳过 `G:\` 与非 RP2040 设备）。
- **Velota 临时 RGB 双包协议正式接入**：
  - 复用 `atk_protocol::velota::velota_reports_planes`（`125 + 15 = 140` 槽位、每包 `384` 字节）。
  - **顶灯 + 底灯全控**：按模型实际的 `led_upper`（平面 0）和 `led_lower`（平面 1）逐键读取全部 126 颗 LED。
  - **无写死黑灯槽**：原硬编码为 `[0, 0, 0]` 的空格键左右 6 颗灯槽（`54, 3..=5`、`54, 7..=9`）已改为镜像空格键 `plane[57]`；第 3 行右侧多出的 1 颗灯槽（`41, 13`）改为镜像相邻键 `plane[53]`；保留 Caps Lock `(28, 0)` 红色指示灯覆写。
- **中文精简界面与安全控制**：
  - 侧边栏与 **总览 / 灯光 / 设置** 全面中文化；**灯光 → 灯光来源** 将 **RP2040-Zero · USB 灯阵（63 灯 · 推荐免驱）** 置顶，并支持卡片内直接应用光源与色彩调节。
  - **总览** 页精简为 3 个主操作按钮：**一键核验并同步**、**暂停同步 / 恢复同步**、**停止并恢复原厂灯效**；调试测试与固件烧写收纳至 **设置** 页。
  - 默认保持写入门控关闭；首次核验通过后记住当前 `VID:PID`，**同一把键盘拔插重连会自动执行只读复核并恢复同步**（不同设备仍会拦截）。
  - 修复 `LampArray` 数据源断流/无效时返回黑帧或陈旧缓存帧的问题，以及 `LightApply` 未同步刷新内存配置文档的问题。
- **高刷新率与色彩/配置增强（v0.2.0-rp2040）**：
  - **120 FPS 支持**：`velota-fuzzy63-v2` 帧率上限提升至 `120 Hz`，新增 `120 FPS` 目标帧率选项；RP2040-Zero 后台读取间隔由 `30 ms`（约 33 Hz）缩短至 `8 ms`（约 125 Hz）。
  - **输出增益（sRGB 直乘）**：新增 `0.0x – 6.0x` 滑块，在转回 sRGB 后直接放大通道值并钳制到 `255`，暗色桌面下也可拉满键盘硬件亮度。
  - **饱和度上限放宽至 `4.0`**：配置限幅与界面滑块同步放宽。
  - **纯黑熄灭修复**：移除 `dark_boost` 中 `0.02` 强制底噪下限（仅在 `luma > 0.001` 时抬亮），源头纯黑时键盘保持完全熄灭。
  - **配置导出与导入**：**设置 → 配置导出与导入** 支持一键导出/导入 `Documents\ATKBridge-settings.json`。
- **Windows 安装包（`ATK-Bridge-Setup-x64.exe`）**：
  - 内置 `atkbridge-host.exe`、`atkbridge-ui.exe`、`ATK Bridge.exe`、`vcruntime140.dll`、`firmware\ATK-Zero-Lab.uf2`。
  - 同时打包可选的 `driver\`（`ATK.VirtualLampArray.inf/.sys/.cat`），在安装组件页默认不勾选，仅供已开启测试签名的实验环境按需安装。

## 快速使用（RP2040-Zero 免驱路线）

1. 从 GitHub Releases 下载并运行 **`ATK-Bridge-Setup-x64.exe`**（默认安装到 `%LOCALAPPDATA%\Programs\ATKBridge`）。
2. 如 RP2040-Zero 尚未烧录固件：拔掉开发板，按住 **`BOOT`** 键重新插入 USB，待出现 `RPI-RP2` 盘符后打开 ATK Bridge → **设置 → 硬件调试与固件工具 → 烧写 RP2040-Zero 固件**。
3. 在 **Windows 设置 → 个性化 → 动态照明 → 背景光控制** 中，将 **Razer / RazerAppEngine** 拖至列表最顶部，并在雷云中启用目标灯效。
4. 在 **ATK Bridge → 灯光** 中选择 **`RP2040-Zero · USB 灯阵（63 灯 · 推荐免驱）`** 并点击 **应用灯光来源**（如需顶底灯完全一致，将 **双灯位映射** 设为 **上下同色**，并将 **平滑度** 设为 `0.00`）。
5. 回到 **总览** 页点击 **一键核验并同步**（若此前开着 ATK Hub 且出现写入冲突，请先退出 ATK Hub）。

## 目录结构

```text
native/crates/
  bridge-core       IPC 协议、引擎、Velota 双包输出、RP2040 烧录、USB/LampArray 数据源
  bridge-host       atkbridge-host.exe（托盘与命名管道后台 \\.\pipe\ATK.ChromaBridge.v1）
  bridge-ui         atkbridge-ui.exe（rust-reactor 中文桌面界面）
  bridge-cli        atkbridge.exe（devices / inspect / probe / velota-test …）
  atk-protocol / atk-hid / device-models / lighting-engine / chroma-backend / lamparray
firmware/ATK.UsbLampArray   RP2040-Zero USB HID LampArray 实验固件源码、检查与测试脚本
drivers/ATK.VirtualLampArray   可选 KMDF + VHF 虚拟驱动源码、INF 与打包文件
packaging/windows/          NSIS 安装包脚本（setup.nsi / launcher.nsi / build.py）
docs/                       阶段交接与设计文档
```

## 构建与打包

```powershell
# Rust 工作区测试与 Release 构建
cargo test --manifest-path native/Cargo.toml --workspace --locked --offline
cargo build --manifest-path native/Cargo.toml --release --locked --offline -p bridge-host -p bridge-ui

# 打包 Windows 安装程序（需 Python 3 与 Unicode NSIS）
python packaging\windows\build.py --nsis "E:\atk-pico\setup\nsis\makensis.exe" --crt "C:\Windows\System32" --out dist
```

## 文档

- `docs/ANTIGRAVITY-ATK-Bridge.md` — 正式后台集成与 RP2040-Zero 联调交接规范
- `firmware/ATK.UsbLampArray/README.md` — RP2040-Zero 固件构建、校验与首次烧录说明
- `docs/C-line/Native-Relay-20261217.md` — 虚拟机 VHF 路线实验记录

