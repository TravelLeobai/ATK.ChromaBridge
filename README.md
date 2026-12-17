# ATK.ChromaBridge

让 **ATK VELOTA FUZZY63 V2**（Hall-effect 键盘，VID 373B / PID 12A6，usage FF60:0061，63 键，8K）以标准 Windows **HID LampArray** 设备的身份出现在 Windows 动态照明里，由 Razer Chroma 原生后台（RazerAppEngine / razerwdl）直接控制，再把灯光同步回实体键盘。

不冒充 Razer 的 VID/PID，不改 Synapse，不改 `Devices.xml`/白名单，不注入 Synapse，不绕过驱动签名，不动宿主 HVCI / Secure Boot / testsigning。

## 当前状态（2026-12-17，master）

- 前端：Rust + rust-reactor，8 页（Overview / Device / Lighting / Chroma / Screen mapping / Logs / Diagnostics / Settings），托盘、关窗进托盘、登录自启、真实设备数据。
- 后端：`atkbridge-host.exe`（命名管道 `\\.\pipe\ATK.ChromaBridge.v1`，4 字节 LE 长度 + JSON）+ `bridge-core` 引擎（源、驱动 IPC、Chroma 后端、照明引擎、Windows 传输）。
- 虚拟设备驱动：`drivers/ATK.VirtualLampArray`（KMDF + VHF，ABI v2，63 / 126 灯拓扑，从设备参数 `LampCount` 读取）。
- 客机实验室（ATKLampLab25H2）已验证：
  - Razer → Windows → Razer 控制权对照通过（Windows 阶段颜色 0,120,212，Razer 阶段 seq/setFeature 持续增长，rejected=0，epoch 不变）。
  - 原生 DriverFrame → 实体键盘（`atkbridge velota-test live`）通过 4 次，Caps Lock 红灯保持、用户确认。
  - `scripts/Run-M3.ps1 -Runs 3` 3/3 PASS；`cargo test --workspace --locked --offline` 292 passed / 1 ignored / 0 failed。
  - 虚拟设备开关（`pnputil /disable-device` / `/enable-device`）与拓扑切换（写 `LampCount` + `pnputil /restart-device`）实测生效。
  - 本机 LampArray 数据源（`source=lamp-array`，读 `GET_FRAME`）客机实测 available=true；`lamp-array-mock` 为模拟源并标 `simulated=true`。
- 驱动签名：**未完成**。宿主 HVCI 下只认微软签名；仓库里没有正式签名包。已产出 Release 构建、Inf2Cat、InfVerif、submission CAB、SHA256 清单与可重复构建脚本（见下）。

## 目录

```
native/crates/
  bridge-core       IPC 协议、引擎、源（lamp-array / chroma / screen / static / test-pattern / off）、driver_ipc、windows_transport
  bridge-host       atkbridge-host.exe
  bridge-ui         atkbridge-ui.exe（rust-reactor）
  bridge-cli        atkbridge.exe（devices / inspect / probe / velota-test …）
  chroma-backend / lamparray / atk-hid / atk-protocol / device-models / lighting-engine / capture-backend
drivers/ATK.VirtualLampArray   KMDF + VHF 驱动源码、INF、安装脚本、构建脚本
scripts/             Run-M3.ps1、Build-DriverRelease.ps1、native_relay.py（客机测试后端）、native_compare_winrm.py …
docs/C-line/         各阶段结果文档
_coord/              交接与对照记录
```

## 构建与测试

```powershell
# Rust 工作区
cd native
cargo build --release
cargo test --workspace --locked --offline

# 驱动（EWDK 挂载在 F:）
pwsh -File scripts\Build-DriverRelease.ps1
# → _atkbuild\pkg-release：INF + SYS + CAT + ATK.VirtualLampArray-submission.cab + SHA256SUMS.txt
```

## 运行

1. 启动 `atkbridge-host.exe`（提供命名管道）。
2. 启动 `atkbridge-ui.exe`；UI 与 host 需同一完整性级别（提权 host 配提权 UI）。
3. 在 Lighting 页选择灯光来源：
   - `lamp-array` — 读本机虚拟 LampArray 驱动 `GET_FRAME`（正式路径，需要已安装的签名驱动）；
   - `lamp-array-mock` — 合成帧模拟源（`simulated=true`，无驱动软件测试）；
   - `chroma` / `screen` / `static` / `test-pattern` / `off`。

## 已知限制

- 宿主上没有安装正式签名驱动，`lamp-array` 在宿主报告不可用（原因：`the virtual LampArray driver is not installed`）。
- 跨机测试需要 WinRM（`scripts/native_*.py`，pywinrm + NTLM）。
- 录制文件逐帧回放尚未实现；epoch / stale 只体现在 detail 文本里。
- `velota-test live` 短时写入需要用户授权与在场；长期自动写入未开放。

## 文档

- `docs/C-line/Native-Relay-20261217.md` — 第 1/2/4 步结果与复现
- `docs/C-line/Driver-Signing-20261217.md` — P0 发布准备与 P3 RP2040 方向
- docs/C-line/P1-LocalDriverSource-20261217.md — P1 本机数据源
- `docs/C-line/P2-Keyboard-Preservation-20261217.md` — P2 原有键盘功能保留
- `docs/C-line/P3-USB-HID-LampArray-20261217.md` — P3 RP2040 USB HID LampArray 评估
- `_coord/C-vhf-chroma/10-DSH-Native-20261217/` — 交接文档与取证脚本


