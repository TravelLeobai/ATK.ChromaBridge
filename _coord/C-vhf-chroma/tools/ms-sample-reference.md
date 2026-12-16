# 微软官方 LampArray 示例——C 线阳性对照准备（2026-12-16 17:20）

ChatGPT 指定 P0 对照：`Windows-universal-samples/Samples/LampArray`。已 sparse-fetch 到
`D:\lab\ms-lamparray-sample\Samples\LampArray\`（cs/ 与 cppwinrt/ 两版，depth 1，仅该目录）。
构建需 UWP  workload（cs 版用 .NET/UWP；cppwinrt 版用 C++/WinRT），运行需部署进 VM——待 UAC 放行后做。

## 官方打开设备的标准链路（cs/Scenario1_Basics.xaml.cs，逐字核对）
1. `DeviceInformation.CreateWatcher(LampArray.GetDeviceSelector())` —— **用官方 `LampArray.GetDeviceSelector()`，不要手拼 AQS**。
2. `m_deviceWatcher.Added += Watcher_Added; .Start()`。
3. `Watcher_Added`（后台线程）里 `await LampArray.FromIdAsync(args.Id)`，再 `Dispatcher.RunAsync` 回 UI 线程。
4. **`FromIdAsync` 返回 null = Windows 无法初始化该设备（device error）**，官方 UI 报 "Problem with LampArray {name}"。
   —— 我们的 Rust 探针是**挂起超时**而非返回 null，与官方失败模式不同；对照时重点看官方是 null 还是也挂。
5. `lampArray.AvailabilityChanged += ...`；`IsAvailable` 表示**本进程是否拿到 RGB 控制权**。
   虚拟设备可能枚举得到但 IsAvailable=false（动态照明服务/他进程占用）——探针应读 IsAvailable 与 AvailabilityChanged。
6. 写色：`SetColor(Colors.Green)` 整板；`SetColorsForIndices(colors, indices)` 按索引；`SetColorsForKeys(colors, virtualKeys)` 按键（需 SupportsVirtualKeys）。
7. **BoundingBox / LampInfo.Position 单位是米**（line 164 注释明示），描述符里是微米，投影返回米——与既有结论一致。

## 对照实验判读（ChatGPT 决策表）
- Rust 探针挂 / 官方示例成 → 查 Rust WinRT 初始化、异步调用、应用身份、线程模型（尤其是否用 GetDeviceSelector + DeviceWatcher 而非手拼 AQS 直接 FromIdAsync）。
- 两者都挂 / 设置页能显示设备 → 查 WinRT 调用环境与设备打开流程。
- 两者都挂 / 设置页也不显示 → 查 Windows LampArray 管理组件、设备接口属性、服务状态。
- 已知正常实体 LampArray 在同 VM 也挂 → 优先 guest build 26300 系统/组件环境。
- 实体成 / 虚拟挂 → 优先 VHF 实现、描述符语义、设备身份属性。
- **暂不深入逆向 SIPC/ALPC**（成本高），先用对照缩小范围。raw HidD_GetFeature 成功只证明部分 HID 路径正常，不等于满足 LampArray 管理器全部初始化要求。

## 待 UAC 放行后的执行顺序
1. 交互会话前台跑 Rust 探针（Invoke-CVmForeground.ps1，已修正设置 URI 为 ms-settings:personalization-lighting）。
2. 构建/部署官方 cs 示例进 VM，跑 Scenario1_Basics，看 FromIdAsync 是 null 还是挂、IsAvailable 真假。
3. 开 ms-settings:personalization-lighting 看设备是否显示。
4. 按上表判读，再决定是否查 SIPC。

## V3 构建可行性（2026-12-16 17:26 实测）
- Windows SDK 10.0.22621.0 **已装**（Include+bin 在 C:\Program Files (x86)\Windows Kits\10）。
- **UWP 工作负载未装**：MSBuild WindowsXaml targets 在 VS/BuildTools/EWDK 各路径均未找到；
  C:\Program Files\Microsoft Visual Studio\2022 无实例（只有 F:\ EWDK BuildTools，供驱动用）。
- cs 版是 UWP AppContainerExe（TargetPlatformIdentifier=UAP，ProjectTypeGuids UWP，.NET Native），
  cppwinrt 版同样需 UWP targets。**故 V3 官方示例当前无法离线构建**，需装 VS+UWP 工作负载（管理员、大下载）——属用户授权项。
- 可构建替代：SDK 22621 在，可用 CsWinRT 投影 Windows.Devices.Lights 写一个最小 C# 控制台复现官方
  DeviceWatcher+await 链路（非 UWP），作为 V3 等价阳性对照；待 V1/V2 结果出来再决定是否值得做。
- **主对照 V1/V2 已就绪**（lamp-probe.exe，359bc00）：V2 已用官方 GetDeviceSelector+MTA，足以检验 apartment 假设；
  V1 主线程实测 CO_E_NOTINITIALIZED（首次 WinRT 调用自动初始化），host count=0 正常完成（无设备不触发 FromIdAsync 挂起）。

## ★ 关键实测：V1 主线程是隐式 MTA，STA 死锁假设被削弱（2026-12-16 17:28）
V1 补记三处 apartment（GetDeviceSelector 前/后、FromIdAsync 前）+ qualifier 解码后，宿主冒烟实测：
```
before any WinRT call : CoGetApartmentType failed CO_E_NOTINITIALIZED(0x800401F0)
after GetDeviceSelector: apartment=MTA(1) qualifier=IMPLICIT_MTA(1)
before FromIdAsync     : apartment=MTA(1) qualifier=IMPLICIT_MTA(1)
```
**主线程首次 WinRT 调用后被系统隐式初始化为 MTA（CoIncrementMTAUsage 机制），不是 STA。**
→ 经典「STA 无消息泵 → join() 自阻塞」假设在宿主上**不成立**（MTA 不需要消息泵）。
→ 按 ChatGPT 决策表「隐式 MTA」分支：重点比较 V1 隐式 MTA 与 V2 显式 MTA 的行为差异；
   若 VM 里两者均 MTA 且均挂，则问题不在 apartment，更可能在 LampArray 管理器服务/会话/设备初始化层，需 V3（异语言异异步）区分 Rust 投影 vs 系统。
→ 仍非定论：宿主无设备不触发 FromIdAsync 挂起；guest 交互会话的 apartment 与挂起表现待 UAC 后实测。
windows-core/windows-future 均 0.101.0；join() 的等待实现（是否泵消息）待核，但 apartment 实测已先排除 STA。

## UAC 批准前核验（2026-12-16 17:35，ChatGPT 唯一前置项，已通过）
ChatGPT 提醒：待批提权请求发起于多轮脚本更新之前，批准前须确认它跑的是最新脚本（V1/V2/V3）而非旧 V1-only。
实测核验：待批提权进程 PID 3752 命令行 `-Verb RunAs` + `-File …\C-vhf-chroma\tools\Invoke-CVmForeground.ps1`；
该脚本以 `-File <路径>` 方式调用，elevated pwsh 在用户点「是」后才启动并**从磁盘 fresh 读取**该路径 →
读到的是最新版（af7284c，含 V1/V2/V3 + 330s 扩展）。磁盘脚本实测含 lamp-probe.exe(V1/V2)、V3DesktopAsyncProbe.exe、
--mta、330、wrapper done；两个探针二进制均在（lamp-probe.exe 0.2MB 17:29:55 含 apartment 补记；V3 93MB 17:32:23）。
**结论：待批提权将执行最新三探针实验，无需重新发起提权（也不重复弹）。**

## 冻结状态（ChatGPT 2026-12-16 17:34 最终指令）
认可冻结，无新增离线开发。保留三探针/实验脚本/日志准备。UAC 授权后确认跑最新脚本依次 V1/V2/V3：
- 若成功打开虚拟 LampArray → 直接推进标准灯光写入 / VHF 帧接收 / Rust Host 验证。
- 若全失败 → 按实际日志重新定位，不预先认定系统服务或虚拟驱动缺陷（仍需 Windows 设置 + 正常 LampArray 设备对照）。
判读决策表（隐式 MTA 实测后修正）：V1败V2成V3成→WinRT初始化/线程上下文差异；V1败V2败V3成→Rust投影/同步等待/枚举时序；
V1败V2败V3败→系统组件/用户会话/虚拟设备兼容性；V1成V2成V3成→此前实验环境/会话状态异常。
用户授权前保持待机：不增 Agent、不重复调研、不新增代码、不反复提权；中继无状态变化时仅简短报告等待授权。

## 本仓库探针 vs 官方模式（2026-12-16 17:40 离线核对）
`native/crates/lamp-probe/src/main.rs` 已用**官方枚举链路**：`LampArray::GetDeviceSelector()` →
`DeviceInformation::FindAllAsyncAqsFilter(&selector).join()` → `LampArray::FromIdAsync(&id).join()`。
**AQS 不是 bug**（用的是官方 GetDeviceSelector，非手拼）。差异在**线程模型**：
- 官方：DeviceWatcher.Added 后台线程 `await FromIdAsync`，再 Dispatcher.RunAsync 回 UI；全程异步不阻塞调用线程。
- 本探针：主线程对 IAsyncOperation 直接 `.join()`（阻塞 GetResults）。若主线程是 STA 且异步完成需回投该线程，
  join() 阻塞消息泵 → 死锁挂起（经典 WinRT STA 自阻塞）。这是「Rust 挂/官方成」时的头号嫌疑。
- 待对照实验坐实后再改（不先验改码）：若官方成而探针挂，把 FromIdAsync 放独立 MTA 线程跑、或改 DeviceWatcher+await
  模式、或显式 RoInitialize(MTA) 并用 MsgWaitForMultipleObjects 泵消息。lamparray_cmd.rs 另用手拼 AQS（@252 声称与
  GetDeviceSelector 逐字一致），对照时以 lamp-probe 的官方 GetDeviceSelector 为准。