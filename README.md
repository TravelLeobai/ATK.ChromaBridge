# ATK.ChromaBridge

把 ATK / 梵塔磁轴键盘接入雷蛇灯光生态的 Windows 原生程序。首个目标设备是
**ATK VELOTA FUZZY63 V2 标准版（冰蓝，碳纤维定位板）**。

Rust 负责 HID、帧调度、Chroma 读取与屏幕采样；WinUI 3 负责界面与实时预览。
两半之间只有一条命名管道，关掉窗口后台灯效继续跑。

![Main window with a live keyboard preview](docs/screenshot-main.png)

托盘右键弹出的是真正的 WinUI 面板（不是 Win32 菜单）：设备实时状态、开机启动开关、
最近日志、暂停与退出。

![Tray panel](docs/screenshot-tray-panel.png)

---

## 现在到底跑通了什么

这张表是按实际运行结果填的，不是按设计意图。

| 能力 | 状态 | 依据 |
| --- | --- | --- |
| Rust 后台核心 + 帧调度（latest-frame-wins、差分、预算、背压） | **软件测试通过** | 100 个单元测试；`atkbridge benchmark --mock` 实测 |
| ATK 协议编解码（32 字节 VIA 帧、命令/通道、安全白名单） | **代码已完成，软件测试通过** | 与上游 `OpenMouse-Project/keyboard-protocol` 的 ATK 编解码逐字节一致 |
| HID 枚举 / 报表描述符读取 / overlapped 读写超时 | **代码已完成，软件测试通过** | 真机枚举逻辑已编译并运行（本机无匹配键盘，未点到键盘） |
| 模拟设备（协议级应答、丢包、延迟、断开、带宽上限） | **软件测试通过** | 模拟器回答真实请求帧；整条管线在模拟器上跑完 |
| WinUI 3 应用、六个页面、实时键盘预览 | **软件测试通过** | 实际启动、连上后台、预览随帧更新（上方截图） |
| 后台常驻 + 系统托盘 + 单实例 + 命名管道 IPC | **软件测试通过** | 托盘进程与 UI 进程实测同时运行，管道握手成功 |
| 托盘右键弹出 WinUI 面板（状态/自启/日志/暂停/退出） | **软件测试通过** | 面板实际渲染；用宿主同样的命名事件触发「打开主界面」，主窗口被正确唤起 |
| 开机自启（HKCU Run 项，由后台进程自己写） | **软件测试通过** | 面板开关走 IPC 到宿主，状态读回来；写的是宿主 exe，不是界面 |
| 实时设备状态（连接/固件/来源/帧率） | **软件测试通过** | 面板 700 ms 轮询一次宿主状态 |
| 日志记录（内存环形缓冲 + 文件 + 界面尾随） | **软件测试通过** | 宿主同时写 `%LOCALAPPDATA%\ATK.ChromaBridge\logs\host.log` 与 2000 行环形缓冲；Logs 页可按级别过滤、导出、打开目录 |
| 诊断 CLI（devices/inspect/capabilities/hid-descriptor/probe/replay/validate/benchmark/chroma） | **软件测试通过** | 全部子命令实际执行 |
| Chroma 写入（RzChromaSDK64） | **代码已完成** | 15 个导出全部在本机确认存在；未调用 |
| Chroma 键盘矩阵读取（共享内存，逆向） | **软件测试通过（非官方通道）** | 本机读到了真实颜色 `0247c6` 与递增 tick |
| Chroma 5 区接收（Broadcast 回调） | **代码已完成，等待授权** | 需要雷蛇签发的 AppID；本机未配置 |
| GPU 屏幕采样（WGC + D3D11 compute） | **明确阻塞** | 见下方「没做完的」 |
| 双 LED 映射逻辑 | **软件测试通过（硬件未验证）** | 上下同色/分割/条带/点缀四种模式，模拟设备上可跑 |
| KMDF/VHF 虚拟 LampArray 驱动（ABI v2） | **VM 内核实测通过** | 已通过 EWDK 26100 编译、`InfVerif /v /w` 与 `Inf2Cat /os:10_GE_X64`；在 Hyper-V VM 中加载成功，6 个标准 HID Feature Report（8 槽位）→ `GET_FRAME` 逐灯位读写实测通过 |
| Windows Dynamic Lighting / WinRT `LampArray` | **等待 26H2 VM 实测** | 旧版 22621.3880 评估镜像缺少 `LampArray.dll`（返回 `0x80070490`）；正准备 Windows 11 26H2 测试 VM 验证 `FromIdAsync` 与 Chroma Studio 原生发现 |
| 实机灯效 | **等待硬件** | 键盘未到手，一条写命令都没发过 |

**本机 Chroma 探测的真实输出**（`atkbridge chroma`）：
SDK 已装、服务在跑、15 个导出齐全、`RegisterKeyboardEventNotification` 存在，
共享内存键盘环打开成功并读到颜色。这条读取路径是**逆向**的，不是雷蛇公开接口。

---

## 一个必须先说清楚的硬约束

ATK 的配置协议**每颗 LED 需要一个 32 字节报文**，没有整帧写入命令。
FUZZY63 V2 有 126 颗 LED，所以：

- 一整个全亮帧 = 126 个报文；
- 单报文往返按 0.9 ms 估算，一帧约 113 ms；
- 想要 60 FPS，需要 7560 报文/秒，配置端点给不了。

因此程序不是「以 60 FPS 刷全部 LED」，而是：按实测写入成本自适应降帧、
每帧只发预算内的差分 LED、剩下的留到下一帧。界面上的
`LED writes per frame` 就是这个预算，下面的提示行会直接算出它对应的上限帧率。

这不是优化没做完，是协议本身的上限。等实测到真实报文耗时后，这个数字会更新。

---

## 快速开始

```powershell
# 依赖：Rust stable (MSVC)、.NET 10 或 11 SDK
./scripts/build.ps1              # 编译 Rust 核心 + WinUI 应用
./scripts/run.ps1                # 启动后台 + 界面

./scripts/test.ps1               # 跑全部软件测试，并列出哪些需要硬件
./scripts/run.ps1 -HostOnly      # 只有后台 + 托盘，不打开窗口
./scripts/run.ps1 -AppOnly      # 只开界面（界面会自己拉起后台）
./scripts/run.ps1 -Stop          # 退出
```

### 托盘面板

托盘图标在**后台进程**里（关掉窗口它还在）：

- 左键：打开主界面
- 右键：弹出面板

面板里能改「随 Windows 启动」——它写的是宿主的 HKCU Run 项，不是界面的。
登录后先起来的是后台，灯效立刻恢复；界面要不要开随你。

如果面板起不来（界面被删了、或者崩了），宿主会退回一个极简 Win32 菜单，
至少留一个「退出」的出口。

没有键盘时程序默认使用**模拟设备**：界面右上角常驻
`Simulated device — No USB traffic leaves this process`，并且预览、调度、
差分、限速走的都是真实代码路径。

### 诊断工具

```powershell
atkbridge devices                     # 列出匹配 0xFF60:0x61 的 HID 集合与模拟设备
atkbridge inspect                     # 读设备状态块（协议版本、固件、行程、死区、灯效）
atkbridge capabilities                # 设备模型声明了什么，证据等级多高
atkbridge hid-descriptor              # 导出并解析报表描述符
atkbridge probe                       # 逐个尝试厂商集合，看哪个会应答
atkbridge chroma                      # 雷蛇栈状态与真正可用的读取通道
atkbridge benchmark --mock            # 模拟链路上的管线耗时与上限帧率
atkbridge replay <file.jsonl>         # 把录下的请求重放并比对响应
atkbridge light 7 ff8800 --allow-write   # 写一颗 LED（默认拒绝）
```

所有写命令默认拒绝，必须显式 `--allow-write`。

---

## 架构

```text
src/ATK.ChromaBridge.App         WinUI 3 + MVVM（CommunityToolkit.Mvvm）
src/ATK.ChromaBridge.Contracts   命名管道上的消息类型
src/ATK.ChromaBridge.Interop     管道客户端
native/crates/atk-protocol       协议编解码 + 安全白名单（纯函数，无 I/O）
native/crates/atk-hid            枚举、真实 HID、模拟设备、录制回放
native/crates/device-models      设备定义（JSON，可改，无需重编译）
native/crates/lighting-engine    颜色处理、映射、双 LED、调度、差分
native/crates/chroma-backend     Chroma 检测、SDK 绑定、共享内存读取
native/crates/capture-backend    屏幕采样契约 + 模拟采样器
native/crates/bridge-core        配置、颜色来源、帧循环、IPC 契约
native/crates/bridge-host        常驻后台：管道、托盘、单实例
native/crates/atkbridge-cli      诊断 CLI
native/crates/lamparray          HID LampArray 描述符与标准 Feature Report 编解码
drivers/ATK.VirtualLampArray     KMDF/VHF 虚拟 LampArray 内核驱动（ABI v2 + 打包基线 + C/C++ 协议测试）
tools/lab                        Hyper-V 隔离测试虚拟机部署与验证脚本
```

几个刻意的选择：

- **后台是常驻进程，不是 Windows 服务。** 屏幕采集、托盘、雷云会话都要求
  当前用户会话；Session 0 服务做不到这些。
- **UI 里的 Dispatcher 不参与帧调度。** 帧循环在后台线程，UI 只是定时拉一帧画出来。
- **设备参数写在 JSON 里。** 实机到手后改 LED 顺序是改文本，不是改代码。

---

## 没做完的，以及为什么

| 项 | 状态 | 原因 |
| --- | --- | --- |
| 面板在 150% 缩放下略软 | 已知瑕疵 | 进程是系统级 DPI 感知，OS 会把面板整体放大 1.5×。内容布局正确、不裁切，但字会比 Per-Monitor 渲染糊一点。主窗口初始尺寸同样被这个缩放影响（约 787×547 而不是 1180×820），可手动拉大。 |
| GPU 屏幕采样落地 | 明确阻塞 | `windows-capture` 锁 `windows 0.62`，本仓库其余部分用 `0.101`；同树两份 `windows` 需要一层指针桥接。采样契约、区域模型、时间域滤波、双 LED 条带映射都已实现并在模拟采样器上测过；**真机 GPU 路径尚未接上**。当前屏幕模式会退化为模拟采样器并在界面标注。 |
| ChromaLink 5 区接收 | 等待授权 | `RzChromaBroadcastAPI64.dll` 的 `Init` 需要雷蛇签发的 AppID，白名单在 `broadcast.dat`。绑定代码已写好，未配置 AppID 时不会启用。借用别家厂商的 GUID 是不被授权的，这里不做。 |
| 实机灯效 / 逐键校准 | 等待硬件 | 键盘未到手。见 `docs/verification-checklist.md`。 |
| 真机 PID | 等待硬件 | FUZZY63 V2 的 USB 产品 ID 不在上游 108 个已编目 ID 中，因此按「厂商 ID + 配置集合 + 产品字符串」匹配，并在界面标注为「按产品字符串匹配」。 |

`atkbridge validate` 会把每个设备定义里证据等级为 `assumed` 的参数统计出来，
`capabilities` 会逐条列出，不会把推断显示成已确认。

---

## 协议与许可证

- ATK 协议来自 [OpenMouse-Project/keyboard-protocol](https://github.com/OpenMouse-Project/keyboard-protocol)
  的 ATK 编解码（MIT）与 [bsdrop/atk68](https://github.com/bsdrop/atk68)
  的 `PROTOCOL.md`（另一代 64 字节协议，仅作对照）。细节与逐条证据见
  `docs/protocol-notes.md`。
- 雷蛇栈的检测与共享内存布局参考了公开的逆向成果
  （[RazerSdkReader](https://github.com/diogotr7/RazerSdkReader)、
  [OpenSynapse](https://github.com/A1mAssist/OpenSynapse)，后者是 AGPL-3.0，
  这里只参考了格式描述，没有复制代码）。
- 本项目自身：MIT，见 `LICENSE`。
