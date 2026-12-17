# C 线技术负责人路线图（Captain / Tech Lead）

> 第一验收指标：ATK FUZZY63 V2 作为独立设备出现在 Razer Chroma Studio，接受雷云现有 Profile、逐键编排、Ambient Awareness，与其他雷蛇设备原生同步。不是独立灯控软件，不是 WGC 采样。
> 当前最高优先级：定位 WinRT `LampArray.FromIdAsync` 对虚拟 VHF LampArray 长期超时的根因。

## 已知事实基线（不再重复验证）
- 驱动已编译/测试签名/部署 VM；ROOT 虚设 + HID 子设备枚举正常。
- LampArray UsagePage=0x59 Usage=0x01；HID 解析器识别 Feature Report；FeatureReportByteLength=51。
- ABI v2 GET_INFO / GET_FRAME / GET_DIAGNOSTICS 均实测成功。
- WinRT LampArray 类型存在；GetDeviceSelector 正常；FindAllAsync 能发现虚设。
- **FromIdAsync 长期超时**（曾返 0x80070490 ERROR_NOT_FOUND）；Report 3 游标已修但未解决超时。
- FromIdAsync 前后 VHF 三类回调计数全 0；已取得用户态挂起转储 D:\lab\lamp-probe-hang.dmp。
- 宿主机未装虚拟驱动。

⚠ 零回调只是当前观测：必须审查诊断计数器正对照、设备实例匹配、驱动版本真实性，不得未经验证宣布内核驱动无问题。

## 驱动哈希基线（实验步①对照用，离线已算）
| 包 | .sys SHA256 | 时间 |
|---|---|---|
| package | D461B3099470ED229F73730DEAA3AF2950D4F170F35090636C556DDB400FB1B7 | 12-14 04:18 |
| package-abi-v2（最新，疑似已部署） | B9E4E8E3E245A782CEBAFAFBC95C46A75B8127A0E4E2B1FBE53E834B48DDFAFA | 12-14 19:32 |
| package-abi-v2-output-baseline | 73769282C0E28AF258818A3B11635B132E3B0CC0A63444BDBAC172268EADBB60 | 12-14 16:30 |

INF DriverVer = 12/13/2026,1.0.0.0。.sys 无嵌入版本资源（FileVersion 空）→ 步①必须靠哈希 + DriverStore OEM INF 绑定核对，不能靠文件版本号。VM 实际加载哈希须等于上表之一，否则是旧驱动残留。

## 端到端故障定位实验（一次只改一个变量，严格按序）
| 步 | 实验 | 判据 | 需 UAC |
|---|---|---|---|
| ① | 核对 VM 实际加载驱动哈希 / 绑定的 OEM INF / DriverVersion | 与构建产物一致，排除旧驱动残留 | 是 |
| ② | 读 GET_DIAGNOSTICS | 计数器基线 | 是 |
| ③ | 对 COL01 执行 HidD_GetFeature(1) | 返回 Report 1 原始字节 | 是 |
| ④ | 确认 VHF 计数器真增长 | 正对照：直接 HID 请求应使计数 +1，否则计数器本身没接好 | 是 |
| ⑤ | 确认诊断 IOCTL 与 HID Collection 属同一设备实例 | 实例路径/ContainerID 一致 | 是 |
| ⑥ | 验证 Report 1 原始响应 | 字节符合规范 | 是 |
| ⑦ | 验证 Report 2/3 完整属性查询 | 游标遍历全部灯位属性 | 是 |
| ⑧ | 释放直接 HID 测试句柄 | 排除句柄占用导致 FromIdAsync 独占失败 | 是 |
| ⑨ | 正常交互式桌面跑独立 WinRT 探针 | FromIdAsync 是否成功 | 是 |
| ⑩ | 同时记录 VHF 计数 + 用户态日志 + 系统调用 | 请求是否到达 VHF | 是 |
| ⑪ | 超时则捕调用栈与必要转储 | 定位阻塞组件 | 是 |
| ⑫ | 按真实证据定第一个失败阶段 | 根因 | — |

**分支决策**：
- 若零回调被可靠验证（④正对照通过 + ⑩请求未到 VHF）→ **停止改 VHF 报告响应逻辑**，转查请求到达 VHF 之前的 Windows 初始化（设备代理 / HidP 语义预检查 / HID 接口打开 / ContainerID）。
- 若回调确实进入但失败 → 按具体报告与 NTSTATUS 修。

## 里程碑验收（严格按序，不得跳）
- **C-M1** WinRT 初始化通过：FromIdAsync 成功、LampCount 正确、LampArrayKind 正确、全部灯位属性可读、独立 Rust 或 C++/WinRT 探针验证。
- **C-M2** Dynamic Lighting 控制通过：设置页显示虚拟设备、能实际控色、颜色进 VHF、GET_FRAME 得真实快照。
- **C-M3** Chroma App 接管通过：实际识别/接管、Chroma 输出进 VHF、靠诊断 + ABI v2 确认数据来源、禁 Mock 伪造。
- **C-M4** Studio 独立设备通过：Studio 里有独立设备、拓扑正确、可独立编排、Profile 可存可恢复、重启后身份稳定。
- **C-M5** 真实 Ambient Awareness 通过：用 Studio 自带 AA、关掉项目自有 WGC、画面变化产生真实 Chroma 输出、经虚拟 LampArray→ABI v2→Rust Transport 到实体键盘、与其他雷蛇设备同步。

某项做不到必须明确限制来自哪个组件并给证据。不得跳过 C-M1..M4 只拿 WGC 效果宣布成功。

## 五条并行线（文件所有权独立）
- C1 驱动独立审计 → docs/C-line/C1-driver-audit.md（只读驱动源码）
- C2 HID 规范四层比对 → docs/C-line/C2-hid-spec-audit.md
- C3 FromIdAsync 挂起转储分析（最高优先级）→ docs/C-line/C3-fromidasync-hang.md
- C4 最小标准参考实现（隔离分支，不替换生产驱动）→ docs/C-line/C4-minimal-reference.md
- C5 Chroma 兼容性 A/B/C/D 四级研究 → docs/C-line/C5-chroma-compat.md

## 交叉审查与根因判断（技术负责人职责）
- C1/C2 的缺陷发现与 C3 的挂起判定交叉验证：若 C2 发现 Vendor Collection 改变上层识别，与 C3「请求未到 VHF」互证。
- C4 正对照是裁决实验：最小合规驱动若过 FromIdAsync → 生产驱动某特性引入失败；若不过 → VHF 配置/Windows 环境/WinRT 路径问题。
- C5 决定产品上限：若官方限制第三方无法进 Studio 独立画布，立即汇报证据 + 替代路线（如 ChromaControl/OpenRGB 桥接），不浪费 C-M3..M5 工时。
- 某 agent 陷入重复检查立即调整任务；长期无解另派独立审查，不让原 agent 无限重复同一假设。

## 硬约束
- G:\ NAS 绝对禁止任何直接/间接访问。
- 不改宿主安全策略（HVCI/Secure Boot/BCD/测试签名）；不未经授权装宿主内核驱动。
- 不冒充雷蛇 VID/PID、不改 Devices.xml/白名单、不注入雷云进程、不绕过设备认证。
- 真实 FUZZY63 V2 WriteGate 锁定。
- 不同 agent 明确文件所有权/独立分支；保留已知可运行版本与 ABI v2 基线回滚。
- 所有驱动部署核对 DriverStore + 实际绑定 OEM INF + 实际版本与哈希 + 新功能实际运行结果。

## 每份 C 线报告必答八问
1. 本轮解决了什么真实问题？2. 哪个具体根因？3. 有什么源码或运行证据？4. FromIdAsync 是否通过？5. DL 是否实际控制了虚拟设备？6. Chroma App 是否实际接管？7. Studio 是否已出现独立设备？8. 当前最关键剩余阻塞是什么？
## 验收口径修订 · 2026-12-17（M3 虚拟灯阵往返）

**已通过**：WinRT → VHF → DriverFrame 三轮 63/63 灯 RGB 逐通道相等（`D:\lab\intensity-runs3\AtkM3-9e71cb1a47224fdbb136aebd48271653\run-{1,2,3}`，host.log：三行 PASS；567 通道值一致，Test-M3Result.ps1 独立校验）。

**Feature 路径判据**（Windows 对本设备用 Feature 报告 4 发更新时）：前台/进程/session 匹配；`available=true`；同一 `device_epoch` + 拓扑下出现完整新帧（frame_valid，flags=3），63 灯 RGB 逐项等于写入值；`rejected` 不增长；DIAG 的 `sequence` 与 `SetFeature` 随报告增长（本轮 142→150 / 152→160 / 162→170；78→86 / 88→96 / 98→106），末次报告 ID 4、51 字节（lastStage=3、lastCompletion=0）。

**WriteReport 不属本判据**：它是 Output 路径计数，本设备上 Windows 走 Feature 报告，故三轮均为 0→0。若要验证 Output 路径，需另立验证项，不能把 Feature 结果记成 Output。

修复：`IntensityLevelCount` 255→1（HUTRR84 3.2.5 RGB-only：255/255/255 + Intensity=1 = 16,777,216 色）；intensity 0 → 熄灭、非零 → unity；C 与 Rust 同步（`ATK-M3-intensity.patch`）。详见 `outputs\M3-intensity-fix-20261217.md`。
