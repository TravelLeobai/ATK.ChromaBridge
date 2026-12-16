# M2 / M3 阻塞分析（C 线，截至 2026-12-15 21:20）

状态标记：✅ 已实证 / 🔶 强证据假设（待 VM 确认）/ ⬜ 待实验。
本文件随 VM 实验结果更新；不伪造未跑出的结论。

## M2 — 虚拟 LampArray 被 Windows 接受（FromIdAsync 成功）

### 现象（前序会话 VM 实证 ✅）
- 驱动 vhf4 在 guest 安装成功：PnP Status=OK，CM_PROB_NONE（deploy-vhf4b.txt）。
- HID 层正常：Col01 UsagePage 0x59 Usage 1，FeatureLen=51，62 个 FeatureValueCaps
  （m2-hidcaps.txt）；raw `HidD_GetFeature(report1)` 能触发 VHF 回调
  （positive-control2.txt：GetFeature=1 LastReportId=1 LastLen=51 LastCompletion=0
  VhfReturn=259 LastStage=3）。
- 但 `LampArray.FromIdAsync` 挂起（Rust lamp-probe）或在旧驱动上快速返回 null
  （m2-winrt3.txt）。挂起期间 GET_DIAGNOSTICS **全零** —— WinRT 的请求从未到达驱动。
- cdb 挂点（cdb-hang2.txt）：Windows.Devices.Lights.dll 内 SleepEx 轮询
  1200×250ms≈300s + CoreMessaging dispatcher 循环。

### 已排除的原因 ✅
- **描述符不合规**：排除。ATK 描述符与微软官方参考（TinyUSB
  TUD_HID_REPORT_DESC_LIGHTING，RP2040MacropadHidSample 用它且能在 Windows DL 工作）
  逐字段一致；六报告全 FEATURE、multi=8槽 grouped、FeatureLen=51=report4。
  见 [06-descriptor-comparison.md](06-descriptor-comparison.md)。
- **驱动没加载 / HID 通路断**：排除。raw HidD_GetFeature 能打到 VHF 回调。
- **vhf.sys 拒绝 Feature-only 描述符**：已用 Vendor 0xFF00 Output TLC（report7/Col02）
  规避，驱动加载 OK。

### 领先假设 🔶（待 VM 确认）
FromIdAsync 卡在 Windows.Devices.Lights 的 **LampArrayDeviceManager** 层，而非 HID 层：
- 宿主 Windows.Devices.Lights.dll（28000.2113）strings 显示内部流程：
  `LampArrayDeviceManager::FindLampArray` → "Requesting LampArray creation" →
  "Retrying to find LampArray devices" + `sleepExMilliseconds` 轮询（= cdb 看到的循环）。
- 它经 **SIPC/ALPC**（端口 `com.microsoft.windows.lighting`，AmbientLightingServer，
  `OnSipcEndpointStatus`/`OnSipcBufferStatus`）与一个**环境光服务**通信，由该服务
  真正打开 HID、读属性、建 lamp 缓存。strings 含 `reason::service_disabled`、
  "No enabled devices available, returning nullptr"。
- 宿主上 `DevicesFlowUserSvc_bb632`（svchost -k DevicesFlow，**每用户**服务）Running，
  `DeviceAssociationService`（系统）Running；真实 Huntsman 能被 razerwdl 枚举。
- **假设**：VM 用 PS Direct 是**非交互登录**（network logon），每用户
  DevicesFlowUserSvc 未实例化 → 环境光服务端点缺失 → FromIdAsync 永远 retry → 挂起，
  且请求到不了 HID（diag 全零），而 raw HidD_GetFeature 绕过该层直达 hidclass 故能通。
  这能统一解释全部现象。
- 备选假设：环境光服务是系统级但在 guest 被禁用/未启动（`reason::service_disabled`）；
  或 guest build 26300 的 WDL 组件与宿主 28000 不同。

### 验证步骤（VM 脚本已含）⬜
1. guest Windows.Devices.Lights.dll 版本（对比宿主 28000.2113）。
2. guest `DevicesFlowUserSvc*` / `DeviceAssociationBrokerSvc*` / `DeviceAssociationService`
   状态；`query session` 看有无交互会话；当前探针进程 SessionId。
3. HKCU/HKLM `SOFTWARE\Microsoft\Lighting` 键。
4. 带看门狗的 FromIdAsync 探针 + 前后 GET_DIAGNOSTICS。

### 若假设成立的修复方向 ⬜
让探针跑在**交互登录会话**且环境光服务在位：
- VM 设 autologon（DefaultUserName/DefaultPassword/AutoAdminLogon）+ 重启 → 交互会话 →
  DevicesFlowUserSvc 起来；探针经"仅在用户登录时运行"的计划任务在该会话执行。
- 或确认并启动承载环境光服务的系统服务。
- 这些只动 VM，不碰宿主安全设置。驱动描述符本身无需改（已合规）。

### M2 宿主侧硬阻塞 ✅（与 VM 假设无关，独立存在）
宿主 HVCI 强制 + 驱动仅测试签名 → **无法在宿主加载**。宿主验证只能靠 VM。
要在宿主跑通需 EV 代码签名 + 微软 attestation/WHQL（M2 签名阻塞），或关闭 HVCI
（**硬约束禁止**）。故"宿主 + Synapse 端到端环境光"实验当前无解，如实记录。

## M3 — 虚拟设备被 Razer Chroma 识别/接管

### 已实证 ✅（详见 [04-chroma-analysis.md](04-chroma-analysis.md)）
- Chroma Studio 的"Razer 设备列表"只来自 RzDeviceManager + Devices.xml **PID 白名单**
  （全 Razer PID）。虚拟设备 VID 0x0000 不能以 Razer 键盘身份原生出现；唯一手段
  （冒充 VID/PID、改 Devices.xml、注入）全被硬约束禁止。**此路不通。**
- 但发现两条合法通道（均以 M2 成功为前提）：
  - **razerwdl.exe**（Synapse 的 WDL Ambient Controller）：用 WinRT DeviceWatcher +
    FromIdAsync 枚举**所有** LampArray，strings 无 VID/厂商过滤；JSON-RPC 支持
    环境光同色 / 逐索引 / 逐键（SetColorForVirtualKey + System_GetVKAndVSCMap）。
    Synapse 以 MSIX 包 RazerDynamicLighting 注册为 Windows DL provider。
    → Synapse 环境光/逐键色写进虚拟设备 → 驱动 GET_FRAME 截获 → 桥接转发 FUZZY63。
  - **RzWDLDeviceManager.dll**（Chroma SDK Core 4.0.1 的 WDL 设备管理模块）：读
    `Software\Razer Chroma SDK\Devices\WDL\<ContainerId>`，把 WDL 设备以
    **chromalink/chromamodule** 类接入 Chroma SDK（共享内存
    Global\{42CF9272-6711-4255-813C-032EFC944D80}）。宿主当前 Devices\WDL 不存在
    （无 WDL 设备在线）。

### 待实验 ⬜（缺实验条件，不伪造）
- Devices\WDL 的写入者是谁（RzSDKService 探测 / Synapse / razerwdl）。
- Razer 上层是否按厂商过滤 WDL 设备；Studio 是否显示 chromamodule。
- 逐键映射对 LampPurposes/位置描述符的要求。
- 端到端：需"驱动能加载 + 有 Synapse"的机器。VM 无 Synapse；宿主驱动加载被 M2 签名
  阻塞。两边都缺条件 → 当前只能做到"通道定位 + 机制文档"，端到端阳性实验待 M2 解决。

### M3 结论
- 不冒充、不改表、不注入的前提下，**虚拟设备进 Chroma Studio 的 Razer 列表 = 不可能**；
  但**经 Windows DL → razerwdl 环境光 / RzWDLDeviceManager chromamodule** 是合法可行
  方向，胜负手仍是 M2（Windows 接受该设备）。
- 可选输出后端：RzChromaSDK64.dll 写 API（can_write_effects=true 已实测）驱动用户
  自己的 Razer 设备，与虚拟输入线解耦。

## 证据索引
- [06-descriptor-comparison.md](06-descriptor-comparison.md)、[ref/tinyusb-hid_device.h](ref/tinyusb-hid_device.h)
- [07-lights-dll-strings.txt](07-lights-dll-strings.txt)、[07-lights-server-infra.txt](07-lights-server-infra.txt)
- [04-chroma-analysis.md](04-chroma-analysis.md)、04-host-chroma.txt、04-*-strings.txt
- VM 前序：D:\lab\{m2-hidcaps,m2-winrt3,positive-control2,diag-after-probe,cdb-hang2,deploy-vhf4b}.txt
- VM 本轮：03-vm-run.txt / 03-guest-winrt-probe2.log（待 UAC 点击后生成）