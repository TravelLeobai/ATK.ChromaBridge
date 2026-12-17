# ATK 客机接管实验 · 2026-12-17

测试环境为 ATKLampLab25H2，User 控制台会话 1。沿用 M3 检查点之后的虚拟驱动，未重启、未切换会话，未操作宿主 Razer 或实体键盘。首次启动客机 Razer Chroma 后另下载了 28 MB 组件。SDK Server、SDK Service、RzWDLDeviceManager 与 razerwdl 均已运行。

## 分层结果

- Windows 动态照明识别到 ATK FUZZY63 V2 键盘。设置最初无响应，仅重开客机设置应用后显示。未激活提示可见，个性化控件呈灰色。设备名中间的破折号显示乱码，后续可检查 INF 编码。C-M2 已验证枚举，尚未验证设置页直接写色。
- Razer 日志中 device_open 命中 ContainerId {F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02} 和 HID_DEVICE_SYSTEM_VHF。LampCount=63、IsConnected=true、IsEnabled=true、IsAvailable=false。lighting-engine.log 出现 addDevicesToChromaStudioEngine 和 Keyboard。
- HKLM 下 32 位视图的 Razer Chroma SDK 已存在。没有在 Devices 下读到对应 WDL 注册表子键，但 SDK 已在 C:\Program Files (x86)\Razer Chroma SDK\WDL\F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02.json 写入 AddDevice、Keyboard 和 enabled=true。不能仅凭缺少该注册表键判定枚举失败。
- 只读采样时，Razer 日志有 Effect 记录，驱动却维持 #0078D4。回归前 4 次采样的帧号均为 23，DIAG 201，SetFeature 137。回归后另 4 次均为帧 32。两组之间的帧增长包含 CLI 写入和 Windows 恢复背景色，不能用来证明接管。

## 独立 M3 回归

每组均执行 Run-M3.ps1 -Runs 3 并对存档重跑 Test-M3Result.ps1。每轮 63 颗灯逐通道相等，报告 4/51，WriteReport 为 0。

| 阶段与归档目录 | 三轮帧号 | 三轮 SetFeature |
|---|---|---|
| 首次加载 post-razer / AtkM3-3d84e48366ae42a7a2b66f1001c11092 | 15→16、18→19、21→22 | 108→116、118→126、128→136 |
| SDK 运行 post-sdk / AtkM3-72f56083c22244878a50bc86b37151d4 | 24→25、27→28、30→31 | 138→146、148→156、158→166 |

## 对照实验

在 Chroma App 的 Quick Effects 选择 Static Green 后，提示 “This effect can be applied to: No Device”。操作前一次、之后三次读取均为帧 32、DIAG 231、SetFeature 167，所有灯维持 #0078D4。

随后选择 Advanced Effects，应用显示 Chroma Studio (Advanced Effects) 正在使用。Studio 前台的 Spectrum Cycling 预览由紫红变橙色。切换前 1 次、预览中 10 次、之后 3 次，共 14 份快照仍为帧 32、DIAG 231、SetFeature 167。未出现新帧，C-M3 未通过。客机保留在 Studio 高级灯效页面。因未取得控制权，红、蓝、混色及有效绿色写入尚未验收。

## 接管与复测

Studio 的独立键盘画布有 5 行，灯点分别为 14、14、13、13、9，总计 63。Spectrum Cycling 预览可见。该结果修正了早期关于不能进入 Studio 画布的推测。设备以 WDL 键盘接入，不需要伪造 Razer VID/PID。

Windows 后台控制器有优先顺序，参见[微软动态照明说明](https://support.microsoft.com/en-us/windows/hardware/input-devices/control-dynamic-lighting-devices-in-windows)。未能读到实际优先顺序，不能断言未激活是唯一根因。下一步在具备有效授权、个性化设置可用的客机中展开 Background light control，核对 Razer 是否列出及其顺序。记录调整前后的 IsAvailable、帧号和 SetFeature。若没有 Razer 项，先查控制器注册。若仍不可用，排查其他控制器的占用。

仅有 Studio 预览不足以验收。取得控制权后，在 Chroma 设置纯红、纯绿、纯蓝和混色，逐色记录时间、应用色值、亮度、63 灯 DriverFrame、DIAG 与拒绝计数，再移交控制权复测。期间禁用任何主动写色的测试程序，只用 driver-snapshot。最终单独做 M3 三轮回归。

安全事项。旧交接台账曾包含客机凭据。本次已从当前文档移除，历史提交仍含旧值。需轮换并处理历史副本，不要将凭据写入日志或新提交。
