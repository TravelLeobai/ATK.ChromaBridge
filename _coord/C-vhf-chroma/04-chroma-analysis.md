# Step 4 — Chroma 接管路径调查（只读，无注入）

日期：2026-12-15（宿主实测 + 二进制 strings + 公开文档）
调查人：C 线子代理。所有宿主操作均为只读：注册表读取、文件列举、字符串提取、
`atkbridge chroma` 只读诊断、共享内存 OpenFileMapping(FILE_MAP_READ)。
**没有**向任何 Razer 进程注入、没有改 Devices.xml、没有改任何 Razer 注册表键。

## 0. 问题

虚拟 LampArray（ROOT\ATKChromaLampArray，VID/PID=0x0000）能否被 Razer Chroma
识别/接管？Chroma SDK 如何发现设备？RzChromaSDK64.dll 提供什么接口？

## 1. 宿主 Chroma 生态实测状态

`atkbridge chroma --json`（完整输出见 [04-host-chroma.txt](04-host-chroma.txt)）：

- SDK 已安装：`C:\Program Files (x86)\Razer Chroma SDK\bin`（Core/DeviceComponents
  版本 4.1.0，注册表 `HKLM\SOFTWARE\WOW6432Node\Razer Chroma SDK\CoreComponents`
  ProductVersion=4.1.0.10151444）。
- 服务运行中：Razer Chroma SDK Service（RzSDKService.exe）、Razer Chroma SDK
  Server（RzSDKServer.exe）、Razer Chroma SDK Diagnostic Service。
  Razer Chroma Stream Server 停止。
- Synapse 4 运行中：RazerAppEngine app-4.0.896（10 个进程）+ 一族设备管理器子进程：
  RZDEVICEMANAGER、RzDeviceManagerEx、RzIoTDeviceManager、RZSMARTLIGHTINGDEVICEMANAGER、
  **RzWDLDeviceManager**、RzBTLEManager、RzChromaConnectServer/Manager、RzAppManager。
- `bestRoute=experimental-shared-memory`：keyboard 环（29688 字节）可打开，但颜色字段
  混淆（未加载 ATK_CHROMA_KEYSTREAM），`can_read_keyboard_matrix_decoded=false`。
- `can_write_effects=true`：RzChromaSDK64.dll 写 API 可用（见 §3）。
- AppID 白名单存在：`C:\Program Files (x86)\Razer\ChromaBroadcast\broadcast.dat`
  （19209 字节）。Broadcast/ChromaLink 路线需要 Razer 签发的 AppID，本项目不伪造。
- 宿主 PnP：VID_1532 设备中 PID_00E6（鼠标）与 PID_0C02 在线（Status OK），
  PID_02A7（Huntsman V3 Pro TKL）全部 Unknown = 已拔出。razerwdl.log 证实
  2026-12-15 10:07:38 Device removed。所以宿主当前 **0 台 LampArray**
  （与 `lamparray list` 一致）。

## 2. Chroma 的设备发现机制（四条独立通道）

设备管理器模块都在 `C:\Program Files (x86)\Razer Chroma SDK\bin`，由
RzSvcHost/RzSDKService 按注册表 `Services\RzSDKService.exe\RzSvcHost\<模块名>`
装载（RzWDLDeviceManager → Filename=RzWDLDeviceManager.dll，实测存在）。

### 2a. Razer 自有硬件：RzDeviceManager.dll（Core 4.1.0）

strings 证据（[04-chroma-devicemgr-strings.txt](04-chroma-devicemgr-strings.txt)）：
`[DeviceManager] Acquiring HID devices`、`Razer HID Device found: %s`、
`\Devices.xml`、`eHid.dll`、`CM_Register_Notification`、HidD_GetFeature/SetFeature。

- **Devices.xml 是 PID 白名单**：`C:\Program Files (x86)\Razer Chroma SDK\Devices.xml`
  每行 `<keyboard pid="515" file="{GUID}.dll" mapping="keyboard"/>` —— 十进制 Razer
  PID → 布局 DLL（bin 下 30+ 个 GUID 命名 DLL）+ 设备类别。bin 下还有按 PID 命名的
  `.dat`（如 820C02.dat）。**没有任何非 Razer VID/PID 条目。**
- 每实例状态写 `HKLM\...\Razer Chroma SDK\Devices\HID\VID_1532&PID_xxxx&MI_xx\<实例>`
  （Edition/ContainerId/Layout，实测有 PID_02A7&MI_03 与 PID_0C02&MI_00 的历史键）。
- 结论：这条路只认 Razer USB/BT 硬件。虚拟设备 VID=0x0000 不经过它；
  让它认账需要冒充 Razer VID/PID 或改 Devices.xml —— **两者都被硬约束禁止**。

### 2b. Windows Dynamic Lighting 设备：RzWDLDeviceManager.dll（Core 4.0.1）★关键发现

strings 证据（78KB 小 DLL，465 条唯一字符串）：

```
Razer Chroma SDK WDL Device Manager Module
CWDLDeviceManager::Init / DetectWDLDevice / AddDevice / UpdateDevices / RemoveDevice / ClearDevices
%d WDL devices detected.
%s | Rejected invalid ContainerId: %s
%s | Skipping invalid WDL subkey name: %s
Unable to init WDLDevice DLL for containerId: %s
Software\Razer Chroma SDK
Software\Razer Chroma SDK\Devices\WDL
Global\{42CF9272-6711-4255-813C-032EFC944D80}
chromalink / chromamodule
```

- 它按 **ContainerId** 从 `Software\Razer Chroma SDK\Devices\WDL` 读 WDL 设备，
  为每个容器初始化一个 "WDLDevice DLL"，把设备以 **chromalink / chromamodule**
  类别接入 Chroma SDK，并有自己的共享内存段
  `Global\{42CF9272-6711-4255-813C-032EFC944D80}`（不在 chroma-backend 现有
  KNOWN_SECTIONS 六个 GUID 里，是新发现）。
- 宿主实测：`Devices` 键下目前只有 `HID` 子键，**`Devices\WDL` 不存在** ——
  当前没有 WDL 设备被注册（Huntsman 已拔；FUZZY63 不是 LampArray）。
  只读打开该共享内存段失败（OpenFileMapping err=6），与"无设备/段未创建"一致。
- **谁写 Devices\WDL 尚未定位**（候选：RzSDKService 的 WDL 探测、Synapse 引擎、
  或 razerwdl）。这是下一步要在"有 LampArray 设备在线"的机器上观察的点。
- 含义：**非 Razer 的 Windows LampArray 设备存在一条进入 Chroma 生态的合法通道**
  （ChromaLink/ChromaModule 类，而不是 Studio 的 Razer 键盘列表）。我们的虚拟设备
  若被 Windows 接受为 LampArray，理论上可经此路被 Chroma SDK 客户端看见/控制。
  是否出现在 Chroma Studio UI、Razer 上层是否按厂商过滤，**未验证**（宿主现在
  没有任何 LampArray 在线，无法做阳性实验；VM 里没有 Synapse）。

### 2c. 智能照明伙伴：RzSmartlightingDeviceManager.dll

Philips Hue 桥发现/连接（`discovered bridge id/name/ip`、
`Devices\SmartLighting\PhilipsHue`、合成 ID `Rz0x1532Hue0x0301`）。
宿主 ChromaBroadcast\logs 里有 CB_YeeDaemonService.exe.log（Yeelight）与
CB_ZEERAYChromaConnector.exe.log —— 伙伴集成真实在用。这是**专有伙伴协议**
（云/桥接），没有公开的"注册我的 HID 设备"API。

### 2d. 应用侧：Chroma Connect / Broadcast

RzChromaConnectServer/Manager + RzChromaBroadcastAPI64.dll：给**应用**同步
Razer 设备灯效（5 区 ChromaLink），需要 Razer 签发 AppID（broadcast.dat 白名单）。
这是"读环境光给别的设备用"的出口，不是设备注册入口。chroma-backend 已实现
只读探测（broadcast.rs），本项目不借用 AppID。

## 3. RzChromaSDK64.dll 客户端接口（写 API）

chroma-backend `sdk.rs` 已对 shipped 二进制核实：**恰好 15 个导出**：

```
Init InitSDK UnInit CreateEffect SetEffect DeleteEffect QueryDevice
RegisterEventNotification UnregisterEventNotification
CreateKeyboardEffect CreateMouseEffect CreateHeadsetEffect
CreateMousepadEffect CreateKeypadEffect CreateChromaLinkEffect
```

- `ChromaSDKVersion/SetEventName/GetEventName` 不在此 DLL（属 RzChromatic64.dll
  引擎层），绑错会运行时失败。全部 `__stdcall`，按名加载。
- 设备类别是**固定枚举**（keyboard/mouse/headset/mousepad/keypad/chromalink，
  device_bits 0x01..0x20）。`QueryDevice` 查询的是 SDK 服务已连接的设备
  （§2 各通道的产物），**没有"注册新设备"导出**。
- DLL 必须从签名校验接受的目录加载（System32 / Razer Chroma SDK\bin），
  拷到 exe 旁边会 RZRESULT_DLL_INVALID_SIGNATURE。
- 对本项目的用途：作为**可选输出后端**驱动用户自己的 Razer 设备
  （can_write_effects=true 已实测），与虚拟 LampArray 输入线互不依赖。

## 4. Synapse 侧的 WDL 桥：razerwdl.exe（环境光方向）★关键发现

位置：`%LOCALAPPDATA%\Razer\RazerAppEngine\User Data\Apps\Common\LampArray\`
（razerwdl.exe 4.2MB + rz_lamp_array_v1.0.46.0.dll 1.8MB；PDB 路径
`rz-lamp-array_master`，2023 Razer Inc.）。strings + 日志证据
（[04-razer-wdl-strings.txt](04-razer-wdl-strings.txt)、04-host-chroma.txt 日志段）：

- 自称 "Razer WDL Ambient Controller" / "Razer WDL Ambient Lighting"。
- 用 WinRT `DeviceWatcher` + `LampArray.FromIdAsync` 枚举 LampArray 设备，
  读 `System.Devices.ContainerId`、vid/pid、lampKind、LampCount。
  **两个二进制的 strings 里都没有 VID/厂商白名单过滤**（rz_lamp_array.dll 是薄
  RPC 封装；选择策略若有，在 Synapse 引擎层，未证实）。
- 命名管道 `\pipe\rzwdl_<session>` + 共享内存 `Global\rzwdl_`，JSON-RPC 面：
  `device_get_all / device_open / device_close / device_get_brightness /
  device_set_brightness / effect_set_all_lamps_same_color /
  effect_set_colors_for_indices`，内部还有 SetColorForIndex / SetColorsForIndices /
  SetColorForPurposes / **SetColorForVirtualKey(s)** / **System_GetVKAndVSCMap**
  （虚拟键↔虚拟扫描码映射 → 支持逐键上色）。
- 日志实证（razerwdl.log）：2026-12-13 19:03:57 Device added =
  `HID#VID_1532&PID_02A7&MI_04#...{4d1e55b2-...}`（Huntsman 的 LampArray 接口），
  device_get_all 返回 name/vid/pid/containerId/enabled；12-15 10:07 Device removed。
- 注册表实证：`HKCU\SOFTWARE\Microsoft\Lighting\Providers` =
  `{1: RazerDynamicLighting_qemfkr3nbbywc, 2: WindowsLighting}` ——
  Synapse 以 MSIX 包（manifest name=RazerDynamicLighting，publisher CN=Razer USA Ltd.）
  注册为 Windows Dynamic Lighting **provider**；
  `HKCU\SOFTWARE\Microsoft\Lighting\Devices\<HID接口实例>` 存每设备
  DL 设置（AmbientLightingEnabled/EffectType/Brightness/...，宿主留有 Huntsman
  四个历史实例键）。全局键有 ControlledByForegroundApp/UseSystemAccentColor 等。
- 方向：**Synapse（环境光/逐键）→ razerwdl → WinRT LampArray 写色 → 任意
  Windows DL 设备**。这正是"接收真正 Ambient Awareness"的合法入口：
  不冒充 Razer、不改 Devices.xml、不注入。

## 5. 结论（对 M3 架构）

1. **Chroma Studio 的 Razer 设备列表**：只来自 §2a（Razer 硬件 + Devices.xml PID
   白名单）。虚拟 LampArray（VID 0x0000）**不能**以"Razer 键盘"身份原生出现；
   唯一手段是冒充/改表/注入，全部被禁止。此路不通，如实记录。
2. **两条合法通道已定位**（都以"Windows 接受该设备为 LampArray"为前提）：
   - §4 razerwdl：Synapse 环境光/逐键色写进虚拟设备 → 驱动 GET_FRAME 截获 →
     桥接转发 FUZZY63（B 线 HID 协议）。
   - §2b RzWDLDeviceManager：WDL 设备以 chromalink/chromamodule 进入 Chroma SDK
     生态（能否上 Studio UI、谁写 Devices\WDL，待有设备在线时验证）。
3. **共同的第一环阻塞**：VM 里 `LampArray.FromIdAsync` 对 VHF 设备挂起/返回 null，
   且 GET_DIAGNOSTICS 全零（请求从未到达驱动；挂点在 Windows.Devices.Lights.dll
   内部 SleepEx 轮询，见 D:\lab\cdb-hang2.txt）。不修好它，§2b/§4 都无从谈起。
   微软文档明确 VHF 是 Dynamic Lighting 兼容路径
   （[dynamic-lighting-devices](https://learn.microsoft.com/en-us/windows-hardware/design/component-guidelines/dynamic-lighting-devices)），
   所以这是实现缺陷而非架构死路。
4. **验证计划**（FromIdAsync 修好后）：
   a. VM：Windows 设置页 DL 出现虚拟设备 + inbox 效果写色 → GET_FRAME 有帧。
   b. 有 Synapse 的机器（VM 装 Synapse 或宿主 M2 签名解决后）：观察
      razerwdl.log Device added 是否含虚拟设备、`Devices\WDL` 是否出现
      ContainerId={F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02} 子键、
      `Global\{42CF9272-...}` 段是否创建；开 Synapse 环境光看 GET_FRAME 帧率/颜色。
   c. Chroma SDK 客户端 QueryDevice 是否列出 chromamodule/chromalink 设备。
5. **诚实的不确定点**：Devices\WDL 的写入者；Razer 上层是否按厂商过滤 WDL 设备；
   Studio 是否显示 chromamodule；逐键映射对 LampPurposes/位置描述符的要求。
   这些只能靠阳性实验回答，目前宿主无 LampArray 在线、VM 无 Synapse，两边都缺
   实验条件 —— 不伪造结论。

## 6. 证据文件索引

- [04-host-chroma.txt](04-host-chroma.txt) — chroma --json、服务/进程/注册表、
  Lighting 键、razerwdl/rz_lamp_array 日志尾、SDK bin 清单、Devices.xml 位置。
- [04-razer-wdl-strings.txt](04-razer-wdl-strings.txt) — razerwdl.exe / rz_lamp_array.dll 关键 strings。
- [04-chroma-devicemgr-strings.txt](04-chroma-devicemgr-strings.txt) — RzWDLDeviceManager / RzDeviceManager / RzSmartlightingDeviceManager strings。
- strings-razerwdl.exe.txt / strings-rz_lamp_array_v1.0.46.0.dll.txt / strings-Rz*.dll.txt — 全量字符串 dumps。
- 参考：[VhfAsyncOperationComplete](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/vhf/nf-vhf-vhfasyncoperationcomplete)（回调内同步完成合法）、
  [Dynamic lighting devices](https://learn.microsoft.com/en-us/windows-hardware/design/component-guidelines/dynamic-lighting-devices)（VHF 是官方兼容路径）、
  [microsoft/Dynamic-Lighting-AutoRGB](https://github.com/microsoft/Dynamic-Lighting-AutoRGB)（官方 LampArray 客户端样例）、
  [microsoft/RP2040MacropadHidSample](https://github.com/microsoft/RP2040MacropadHidSample)（已知可用的 LampArray 固件描述符参照）。