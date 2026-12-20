> **历史记录**　请先阅读 [当前 Antigravity 开发交接](./ANTIGRAVITY-ATK-Bridge.md)。下文分支、提交及进度已过时。

# 交接 Prompt：ATK.ChromaBridge 开发移交

把下面整段内容作为首个 prompt 交给 Antigravity。它自带项目背景、进度、环境事实和坑，不需要再问一遍。

---

## 你是谁、要做什么

你在接手一个已经在进行中的 Windows 驱动 + Rust 后台项目，不是从零开始。仓库在：

```
E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge
```

远程：`https://github.com/TravelLeobai/ATK.ChromaBridge`（PRIVATE），分支 `main`，最新提交 `d247794`。

### 项目的最终目标

让一把 **ATK VELOTA FUZZY63 V2** 磁轴键盘（VID `0x373B`，PID `0x12A6`，63 键，**126 颗物理 LED**，上下双灯位）作为一台**独立兼容设备出现在 Razer Chroma Studio 里**，让用户直接沿用已有的 Chroma Profile 和 Ambient Awareness，而不是在第二个软件里重配一遍灯光。

### 预设路径

```
Razer Chroma Studio（现有灯效）
        ↓
Chroma App 作为 Windows Dynamic Lighting 环境灯光控制器
        ↓
Windows Dynamic Lighting
        ↓
ATK.VirtualLampArray.sys（KMDF + VHF 虚拟 LampArray 设备）
        ↓
WindowsDriverTransport（DeviceIoControl，6 个 IOCTL）
        ↓
Rust Lighting Engine
        ↓
0x20 FullFrameStream（384 字节批量报文）
        ↓
ATK FUZZY63 V2（真实键盘还没到手，目前打 Mock HID Transport）
```

WinUI 3 只做桥接管理器和诊断界面，正常使用不需要打开。

## 当前进度（2026-12-14 08:30）

| 里程碑 | 状态 | 证据 |
|---|---|---|
| **M1 驱动能编译、能打包** | ✅ **完成** | `.sys` 44032 字节，`dumpbin` 确认 `subsystem Native`（真内核驱动）x64；`InfVerif` 0 错误 0 警告；`Inf2Cat` Signability test complete |
| M2 驱动合法加载 | ❌ **阻塞** | 见下面「当前最大阻塞」 |
| M3 标准 LampArray 写入到达 Rust 引擎 | 未开始 | M2 的前置 |
| M4 Chroma App 把设备列为灯光目标 | 未开始 | 依赖 M2/M3 |
| M5–M7 Studio 画布 / 灯效 / 真机 | 未开始 | 依赖 M4 |
| ABI v2 | 进行中 | 版本号已升到 2，废弃命令已加错误类型；**线格式未改** |

数字：**240 项 Rust 测试通过**。WinUI 3 零警告零错误构建。

## 仓库结构

```
ATK.ChromaBridge/
├─ native/                       Rust workspace（13 个 crate）
│  ├─ crates/lamparray/          HID 描述符 + LampArray 协议（401 字节描述符）
│  ├─ crates/bridge-core/        引擎、灯光源、driver_ipc、windows_transport
│  ├─ crates/atk-hid/            ATK 键盘 HID 传输（Mock + Real）
│  ├─ crates/capture-backend/    WGC + D3D11 计算着色器屏幕采样
│  ├─ crates/bridge-host/        后台宿主（托盘、IPC、shutdown、实例隔离）
│  └─ crates/atkbridge-cli/      诊断 CLI，含 `lamparray list/inspect/status/monitor`
├─ drivers/ATK.VirtualLampArray/
│  ├─ driver/                    Device.c、VhfBridge.c、AtkLampProtocol.c、INF、vcxproj
│  ├─ descriptor/                生成的 HID 描述符头
│  └─ package/                   ★ 成品驱动包：.sys + .inf + .cat
├─ src/                          WinUI 3 前端（.NET 10/11 + XAML）
├─ docs/handover.md              ★ 上一轮写的交接记录，先读它
└─ build-with-ewdk.cmd           （在 drivers/ATK.VirtualLampArray/ 下）★ 能复现 .sys 的构建命令
```

## 当前最大阻塞：驱动无法合法加载

实测本机状态：

```
HVCI（内存完整性）     Enabled = 1        ← 测试签名驱动会被拒，即使开了 testsigning
当前进程权限           非管理员           ← 无法 pnputil、无法改 bcdedit
testsigning            关闭
atk.virtuallamparray.cat   NotSigned
```

**结论：这台机器上"开个 testsigning 试试"行不通，HVCI 会拦住。** 只有两条路：

1. **隔离测试虚拟机**：VM 内关 HVCI + 开 testsigning + 装自签证书。不碰宿主。代价是 VM 里的 Chroma 环境与真实主机不同，结论不能直接等同。
2. **微软正式签名**：Partner Center（免费但要审核）+ EV 代码签名证书（付费），Portal 提交后由微软签。周期以天计，但能在真实主机验证。

**这两条都需要用户提供资源，尚未决定。** 不要自己关 HVCI / Secure Boot / 内存完整性 / 开测试签名 / 绕过签名检查 —— 这是硬约束。

## 环境事实：构建工具链（不要重新推导）

EWDK for Windows 11 25H2（`ge_release_svc_prod1.26100.6584`），ISO 在 `D:\ewdk\EWDK_26100.iso`，挂载后为 `F:\`。

**第一件事：核对文件大小必须是 `20002537472` 字节。** 短文件能挂载、能列目录树（UDF 目录在文件头），但读任何可执行文件都报 "不是有效的 Win32 应用程序"。上一轮为此浪费了三个半小时。

关键路径：

```
cl.exe      F:\Program Files\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\
MSBuild.exe F:\Program Files\Microsoft Visual Studio\2022\BuildTools\MSBuild\Current\Bin\amd64\
KMDF 头     F:\Program Files\Windows Kits\10\Include\wdf\kmdf\1.33
VhfKm.lib   F:\Program Files\Windows Kits\10\Lib\10.0.26100.0\km\x64\
Inf2Cat.exe F:\Program Files\Windows Kits\10\bin\10.0.26100.0\x86\    ← 在 x86 目录下，不在 x64
InfVerif.exe F:\Program Files\Windows Kits\10\Tools\10.0.26100.0\x64\
```

### 四个会吃掉一轮的坑

1. **`Start-BitsTransfer -Asynchronous` 必须再调 `Complete-BitsTransfer`** 才会落盘。任务可以显示 18.6 GB 已传输，而目标是 1.3 GB 的残file。
2. **`SetupBuildEnv.cmd` 第一行是 `if defined WindowsSystemKit goto error`**，宿主 shell 继承了这个变量，整份脚本变空操作（无输出、无 PATH）。
3. **镜像里的 `vsdevcmd.bat` 本身是坏的**（`Cannot find 'ext' folder`）。`build-with-ewdk.cmd` 因此手工拼 PATH/INCLUDE/LIB。
4. **cmd 里 `"...\BuildTools\"` 的 `\"` 是转义引号**，路径会从空格处断开。变量不要带尾反斜杠——**例外**：`VCTargetsPath` 和 `WDKContentRoot` 必须带，因为属性表直接拼 `$(VCTargetsPath)Platforms\`，而且只能走环境变量、不能走 `/p:`。

### 构建脚本里两个**不可发布**的开关

`build-with-ewdk.cmd` 里有 `/p:SpectreMitigation=false` 和 `/p:EnableTestSign=false /p:SignMode=Off`。这两个只是为了让第一次构建跑通。**任何分发前必须开回来。**

## 编译器照出、测试永远碰不到的三个缺陷（已修，但要知道为什么）

1. `Device.c` / `VhfBridge.c` 里 20 处写成 `WdfSpinlockAcquire`，正确是 **`WdfSpinLockAcquire`**（大写 L）。C4013 只说"未声明，假定返回 int"——在驱动里意味着 20 处调用按错误约定工作。
2. `ATK.VirtualLampArray.vcxproj` 第 3 行 XML 注释里有 `--`，XML 禁止。MSBuild 直接拒绝加载工程。这份工程从写出来就没被打开过。
3. INF 的 `Signature` 变成了 `" NT$"` —— 用 PowerShell 双引号字符串改 UTF-16 的 INF 时，`$Windows` 被当变量展开吃掉了。**改 UTF-16 文件不要用 PowerShell 双引号字符串。**

## 关键技术决策（已冻结，不要重新讨论）

### 拓扑：`FrameLayout`
物理 63 键 × 2 LED = **126 颗物理 LED**。曾经有个 bug 让每帧产生 252 个颜色（把 `led_count=126` 又乘了 `planes=2`）。

现在 `lighting-engine::FrameLayout` 分开命名 `planes` / `leds_per_plane` / `key_count`，除不尽就报错；引擎只从 `for_layout()` 建帧，编码前核对数量，不等**拒绝写入**而不是截断。**这是类型层的不变量，不要退化成常量检查。**

### 安全门控：`WriteGate`
11 个独立能力位。核心规则：**连续输出需要 `allows_continuous_diff()`**，它比静态写多一条 `volatile_write_verified`。未验证的真机一个字节都不发——"不能流式"不等于"可以逐键循环写"。

Mock 的能力**绝不**能渗进真实设备会话。真实键盘到手前输出保持锁定。

### 驱动 ABI v2（已冻结）
- `ABI_VERSION = 2`，v1 驱动以 `RevisionMismatch` 拒绝，不维护兼容
- `GET_FRAME` 改**非破坏性快照**：驱动保存最新已提交帧，读不消耗、不多次递增序号；允许多个读取者
- 新增 `device_epoch`、`state_sequence`、`frame_valid`；`frame_valid=false` 表示"还没有有效颜色"，**不能用全黑帧表示无效**（全黑是合法灯效）
- **不新增** session/租约 IOCTL。控制者在 Rust 侧
- `SET_TOPOLOGY` / `SET_AUTONOMOUS` **废弃**，返回 `NotSupported`：拓扑安装期固定，AutonomousMode 归标准 HID 路径
- 已删除 `ReportLayout` 注册表项和 INTERLEAVED 布局，**GROUPED 是唯一布局**
- 驱动 SDDL：`D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;BU)` —— 普通用户只读

**线格式尚未改**，`driver_ipc.rs` 里目前只有版本号和 `NotSupported` 错误。这是下一步的主要代码工作。

### 描述符
401 字节，`descriptor.rs` 与 `drivers/.../descriptor/AtkLampArrayReportDescriptor.h` **逐字节一致**（用脚本 dump 两份二进制比对过，不是比长度）。零长度 padding 字段已删——那正是之前 406 vs 401 的全部差额。

## 最近一轮关于 Chroma 的调查（重要，含一次误判）

查到的：
- 本机装着雷云并运行，`RzChromaSDK64.dll`、`ChromaBroadcast`、Huntsman V3 Pro TKL 的驱动都在
- `Chroma SDK\Devices.xml` 是按雷蛇 PID 索引的白名单，每条配套一个雷蛇 DLL，无 LampArray 条目
- `RzChromaSDK64.dll` 导出只有 `Init/CreateEffect/SetEffect/QueryDevice` 一类，**没有任何读取接口**

我一度据此判定"Studio 路线走不通"，**这个结论被推翻了**：SDK 的设备表不等于 Chroma App 的全部枚举机制。雷蛇官方开发者门户把 **USB-HID LampArray Devices** 列为支持的设备类别，微软文档也明确 VHF 是 LampArray 的合法实现方式。

所以路径仍然成立，未解的问题收窄为：**雷蛇是否接受软件 VHF 虚拟 LampArray，而不只是真实 USB 硬件。** 这只能靠实测回答，不要再做静态分析。

**注意**：不得修改 `Devices.xml`、不得冒充雷蛇 PID、不得注入雷云进程、不得绕过授权。

## 建议的下一步（按优先级）

1. **拿到签名决定**（问用户：测试 VM 还是正式签名）。这是 M2 的唯一闸门，没有它 M3–M7 全是理论。
2. **ABI v2 线格式**：给 `DriverFrame` 加 `device_epoch` / `state_sequence` / `frame_valid`，`GET_FRAME` 改非破坏性，C 侧同步。Rust 侧可以立刻做并用测试验证。
3. **Overlapped / 取消路径**：`windows_transport.rs` 现在是同步 `DeviceIoControl`。首次 bring-up 可以接受（驱动空队列返回 `STATUS_NOT_FOUND` 而不是挂起 IRP），但**长期不能把灯光线程押在内核 I/O 上**。`CancelIoEx` 发出后不保证立即完成，必须等最终完成状态才能释放 `OVERLAPPED`。
4. **M3 的 Rust 侧**：`LampArrayFrames` 已经从 `DriverClient` 取帧并映射，但没有任何真实驱动给它喂数据。可以先做一个标准 LampArray 测试控制器。

## 工作方式要求

- **不要伪造硬件测试结果**。模拟设备的通过不能标记为真实设备适配完成。
- **不要把 Mock 能力当成真实能力**。生产分支在驱动缺失时必须如实报"未安装"，不能悄悄回退 Mock。
- **不要为了通过而改测试**。测试失败先怀疑代码。
- **不要用代码行数、测试数量、文档规模代替功能完成度**。
- **不要关闭 HVCI / Secure Boot / 内存完整性 / 开测试签名 / 绕过签名检查**。
- 改完必须真跑：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、`dotnet build src/ATK.ChromaBridge.App/...`。
- 提交按明确路径 `git add`，**不要 `git add -A`**。

## 环境细节

- Windows 11 build 29712，中文系统
- `cargo` 在 `%USERPROFILE%\.cargo\bin`；`.NET` 在 `D:\dotnet`，`NUGET_PACKAGES=D:\nuget`
- bash 是 WSL，**看不到 Windows 路径**，构建类命令一律用 pwsh
- PowerShell 里含 `$` 的字符串会展开——写 UTF-16 INF 或任何带 `$` 的文本时用单引号或 `[System.IO.File]::WriteAllBytes`
- 真实键盘**尚未到手**，`0x20` 批量协议（384 字节、`[0x20, mode, row, col, count, R,G,B…]`、126 灯）目前只对 Mock Transport 验证过

## 先读什么

1. `docs/handover.md` —— 上一轮的交接，含工具链配方
2. `native/crates/bridge-core/src/driver_ipc.rs` —— 驱动 ABI 的权威定义
3. `native/crates/bridge-core/src/windows_transport.rs` —— 唯一有 `unsafe` 的文件
4. `drivers/ATK.VirtualLampArray/driver/Device.c` 和 `VhfBridge.c` —— 内核侧
5. `drivers/ATK.VirtualLampArray/build-with-ewdk.cmd` —— 怎么编出 `.sys`
