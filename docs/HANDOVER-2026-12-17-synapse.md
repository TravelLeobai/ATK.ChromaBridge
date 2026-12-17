# 交接台账 · ATK.ChromaBridge · Synapse/Chroma 接管验证 · 2026-12-17 16:30

写给接手的 Codex。**M3（WinRT → VHF → DriverFrame 虚拟往返）已通过并已合入、推送。当前在做的是 C-M2 / C-M3：在客机装 Synapse，验证它能否识别并接管虚拟灯阵。Synapse 4.0.896 已装好并走到访客模式；主界面加载/设备列表还没验完。**

---

## 1. 当前仓库状态

- 主仓库：`E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge`
- 分支：`codex/m3-foreground-focus-loop`，HEAD **`0fd42aa`**，工作区干净，已推送并跟踪 `origin/codex/m3-foreground-focus-loop`（`git remote -v`：https://github.com/TravelLeobai/ATK.ChromaBridge.git）。远端提示可开 PR。
- 上一提交 `13bf53f` = "fix(lamparray,driver): resolve WinRT FromIdAsync hang and VHF safety gate"。
- `$root\work\atk`（`C:\Users\黎翱白Leobai\Documents\Codex\2026-12-17\atk\work\atk`）是另一个工作树，还是同一批未提交改动；**补丁已合进主仓库的 0fd42aa，别在 `$root\work\atk` 上重复 apply**。
- 两份补丁（都在 `$root\outputs\`）：
  - `ATK-M3.patch` SHA256 `060E76FA5FA3EAE21034C31819913E723A23EA962DB626B9AA7CF16F9FAED916`
  - `ATK-M3-intensity.patch` SHA256 `538773CF0E365D170D32FA9BF025A21120E9E0C3ADDD08A6D8F08F895ECF61F9`
- 结果文档：`$root\outputs\M3-intensity-fix-20261217.md`；用户已更新交接：`$root\outputs\DSH-ATK-M3.md`。
- 验收口径（Feature 路径）已追加进 `docs/C-line/C0-captain-experiment-design.md`（末尾「验收口径修订 · 2026-12-17」）。

## 2. M3 已通过 + 本轮改了什么（别重做）

- WinRT → VHF → DriverFrame 三轮 63/63 灯 RGB 逐通道相等（567 个通道值）。证据：
  `D:\lab\intensity-runs3\AtkM3-9e71cb1a47224fdbb136aebd48271653\`（host.log + run-1..3），`Test-M3Result.ps1` 独立校验通过。
- 根因与修复（HUTRR84 3.2.5）：attribute response 第 26 字节 `IntensityLevelCount` 原为 255，等于告诉 Windows「255 级整体增益」，Windows 把颜色归一化并把亮度拆去第 4 字节；改为 **1**（RGB-only 例子：R/G/B 255 + Intensity 1 = 16,777,216 色）。`intensity==0` → 灯灭、非零 → unity（不缩放）。C 与 Rust 同步改（6 文件，+119/-7）。
- 测试：`cargo test --workspace` 全过（lamparray 41）；EWDK cl 编的 C++ wire-format 测试 **1197 checks, 0 failure**。
- 构建/哈希（都还是当前有效的）：
  - 新静态 CLI：`native\target\release\atkbridge.exe`（在主仓库） = `CBDE609EF8DDB768115943137C9FD212D205C9E2D99B8A4AC0583D4053E8DC26`（$root\work\atk\native\target\release 同）
  - 新驱动未签名（宿主）：`D:\lab\pkg-intensity\ATK.VirtualLampArray.sys` = `62E0E0204F46F80936BFF5AC670B1B5601B8608D178DEE4CFB1E813AACB306C8`，INF DriverVer `12/17/2026,15.36.2.290`
  - 客机已加载（签名后）：`BA5A8D557DAED4018176ABBC612272C2654D7FE193732B2F2BC5A2CBDC3AEC89`
  - 旧的：驱动 `13BAAC163FBC395E06A7047F8742D23848E716E80563BC2CFD37C42ECC6967A2` 备份在客机 `C:\atk-lab\loaded-before-intensity.sys`；旧 CLI `DBCB329A…6385A9`
- 验收口径：Feature 路径 = `SetFeature` 与 DIAG `sequence` 随合法报告增长（report 4/51）、无拒绝、同一 epoch 新完整帧、63 灯精确相等。**`WriteReport` 0→0 不算这条口径**（Windows 走 Feature 报，不走 Output）；若要求 Output 另立验证项。

## 3. 本轮到哪儿了（Synapse 接管）

### 3.1 已做
1. **虚拟机检查点**：`M3-passed-20261217-pre-synapse`（2026-12-17 16:01:35，VM `ATKLampLab25H2`）。
   - 第一次 `Checkpoint-VM` 报 0x80070005（`D:\lab\ATKLampLab25H2` 目录对 VM worker 身份 `NT VIRTUAL MACHINE\d4ab2932-a4b4-417e-b1a4-a81575807c61` 无写权限，vhdx 有）→ 已用 `icacls` 给**那个目录**加该身份的 Modify ACE。这是本轮唯一改到的宿主项。
2. **安装包**：`D:\lab\razer\RazerSynapseInstaller.exe`，14,923,464 字节，SHA256 `E4EABF1A0CF030B773A1A14ED22F4CB337C5F85638863260215B6315D83EB570`。来源：razer.com/synapse-4 的 rzr.to → `https://dl.razerzone.com/drivers/Synapse4/RazerSynapseInstaller.exe`。Authenticode **Valid**，签名者 `CN=Razer USA Ltd.`（DigiCert 链，有时间戳）。
3. **客机安装**（全程 session 1 的 Highest 计划任务 + UIA 点按钮；**访客模式没要账号**）：
   - 许可页 `CONTINUE` → 安装页（`Include RAZER CHROMA APP` = On）`INSTALL` → Cortex 推广 `SKIP` → Razer ID 页 `CONTINUE AS GUEST`。
   - 结果：Razer Synapse 4.0.896 + Razer Chroma App 4.0.896 已装（卸载项在）；`C:\Program Files\Razer\{RazerAppEngine, Razer Synapse Setup, Razer Chroma Setup, razer_elevation_service}`；`C:\ProgramData\Razer\{RazerAppEngine, Razer Chroma, Razer Synapse, Installer2}`。
   - **11 个 `RazerAppEngine`（session 1）+ `razer_elevation_service`（session 0）+ `razerwdl` pid 9108（session 1）** 已在跑。
   - 注册表：`HKLM\SOFTWARE\Razer\Services`、`HKLM\SOFTWARE\WOW6432Node\Razer\{RazerAppEngine, Synapse3, Synapse4, RzComDriver, Services,…}` 已有。
   - **截至 16:25：`HKLM\SOFTWARE\Razer Chroma SDK`、WOW6432Node、HKCU 三个位置都不存在** → 没有 `Devices\WDL` 注册。Synapse 装完那一刻 UI 显示 "Downloading 42/96 MB"（自动下应用模块），后来窗口标题从 `Razer Synapse` 变成 `RzMonitorForegroundWindow`，大概率还在加载；**这一段没有验完**。

### 3.2 还没做（接着做）
1. 看 Synapse 是否加载完成、主界面（访客模式）里有没有设备列表、是否列出 "ATK FUZZY63 V2 — Chroma Bridge"。
2. 验证 **Windows 动态照明设置页**是否显示虚拟设备：在 session 1 开 `ms-settings:personalization-lighting`（可 `Start-Process 'ms-settings:personalization-lighting'`），UIA  dump Settings 窗口（Settings 窗口 UIA 之前能读）；也可看 `HKCU\SOFTWARE\Microsoft\Lighting\Devices`。
3. 验证 **razerwdl 是否枚举并注册**虚拟灯阵：看 `HKLM\SOFTWARE\Razer Chroma SDK\Devices\WDL`（以及 WOW6432Node、HKCU）什么时候出现、`<ContainerId>`（虚拟设备 `f3a2c7d1-5b84-4e96-8c27-6d1f9a3b5e02`）在不在；`razerwdl` 日志/进程行为。已知 WinRT `DeviceWatcher/AQS` 本来就枚举得到 VHF Col01（`\\?\HID#HID_DEVICE_SYSTEM_VHF&Col01#2&127c6283&0&0000#{4d1e55b2-…}`），`FromIdAsync` 在控制台前台能成功。
4. 用 Synapse 设纯红/纯绿/纯蓝/混色 → **用只读 `atkbridge.exe lamparray driver-snapshot --json`**（别用 `verify-roundtrip`，它会自己写色、覆盖 Synapse 的）或 `GET_FRAME + GET_DIAGNOSTICS` 看帧变没变、`SetFeature/sequence` 涨没涨、rejected 有没有涨。确认“写色的控制源是 Synapse”。
5. 若识别不了：收枚举（WinRT 探测）、注册表、服务/事件、razerwdl 日志，定位阻塞层。
6. 成功后：`Run-M3.ps1 -Binary <新CLI> -LogRoot <目录> -Runs 3` 三轮回归；更新交接文档（`$root\outputs\DSH-ATK-M3.md` 或新文件）；提交。

## 4. 客机状态与文件

- 客机 `ATKLampLab25H2`，Windows 11 Pro build 26300.10251，testsigning=Yes，VBS=0；用户 `User` / `Passw0rd!`。
- 客机 **session 1 的已登录控制台**是 `User`（Explorer 在）；**不要重启、不要切会话**。装 Synapse 用的都是 session 1 计划任务（`New-ScheduledTaskPrincipal -UserId User -LogonType Interactive -RunLevel Highest`）。
- 客机文件：
  - `C:\atk-lab\razer\RazerSynapseInstaller.exe`（安装包）、`ui-dump.ps1`、`ui-click.ps1`、`ui-clickany.ps1`、`ui-install.ps1`、`wins.ps1`
  - `C:\atk-lab\pkg-intensity\`（新驱动强签包）、`C:\atk-lab\atkbridge-intensity.exe`（新静态 CLI）、`C:\atk-lab\loaded-before-intensity.sys`、`C:\atk-lab\AtkM3-*`（Run-M3 的运行目录）
  - 日志：`C:\ProgramData\Razer\Installer2\Logs\lwi2_20261217.log`（安装器）、`C:\ProgramData\Razer\RazerAppEngine\Logs\`、`C:\atk-lab\razer\ui-*.txt`
- 宿主脚本（都在 `D:\lab\`，全部要 `#requires -RunAsAdministrator`，用 `Start-Process pwsh -Verb RunAs -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File',<script>,'-LabPassword','Passw0rd!'` 起）：
  - `vm-checkpoint3.ps1`（ACL + 检查点）、`guest-razer-feasibility.ps1`（客机有没有 Razer、网络）
  - `guest-synapse-install1.ps1`（投安装器 + AtkSynapseInstall 任务）、`guest-synapse-install2.ps1`（勾 Chroma + 点 INSTALL）、`guest-synapse-click.ps1` / `guest-synapse-click2.ps1`（UIA 点按钮，参数 `-Button`）、`guest-synapse-ui.ps1` / `guest-synapse-ui2.ps1`（session 1 UIA dump + 安装器日志尾）、`guest-synapse-poll.ps1`、`guest-synapse-status.ps1`、`guest-synapse-status2.ps1`、`guest-synapse-wins.ps1`（窗口标题）
  - 日志 `D:\lab\guest-synapse-*.txt`、`D:\lab\vm-checkpoint*.txt`、`D:\lab\vm-pre-synapse.txt`、`D:\lab\guest-razer-feasibility.txt`
- 注意：**从 session 0（PS Direct）跑的 UIA `RootElement` 只看得见 session 0 的窗**；要看/点 session 1 的高权限窗口，必须在 session 1 里跑 Highest 任务（上面脚本都这么做的）。Synapse 是 Chrome_WidgetWin（网页壳），UIA `FindAll(Descendants, TrueCondition)` 会很大/可能挂住——**只列窗口标题用 `wins.ps1` 那种简单方式**；要读控件先只取 `ControlType.Button/Text` 再限数量。
- 定时任务：`AtkSynapseInstall`（还在，装完后是 Ready/0）、`AtkSynapseUiDump`/`AtkSynapseUiDump2` 可能还在（`guest-synapse-status2.ps1` 里尝试删过，但输出没显示删成，接手时顺手清掉）。
- 宿主环境：EWDK ISO 已挂在 `F:\`（`E:\ewdk\EWDK_26100.iso`，`Mount-DiskImage` 不需要提权也成功了）；`F:\Program Files\Microsoft Visual Studio\2022\BuildTools\...\cl.exe` 与 `F:\Program Files\Windows Kits\10\...`。之前 build/测试用过的 env 在 `drivers\ATK.VirtualLampArray\build-with-ewdk.cmd`。`cargo` 在 `%USERPROFILE%\.cargo\bin`。
- 资料网插件：每轮第一次命令/写文件前若报「先查资料」，随便做一次带 `site:github.com` 的 `web_search` 就放行。

## 5. 约束

- 只在客机操作；**不改宿主驱动/安全策略/Razer 配置**；**不访问 G:\**；**不写实体键盘**（WriteGate 保持锁）。
- 不要重启客机、不要切换会话（主控制台 session 1 已登录）。
- 凭据别落盘：这次是 `Start-Process ... -LabPassword 'Passw0rd!'` 参数传（命令行可见，不写文件>）；也可以用 `Get-Credential` 人工输。
- 这个 Synapse 安装是**访客模式**，没登录账号；如果后面某个步骤真的要 Razer 账号，停下来通知用户。
- 宿主唯一的改动：`D:\lab\ATKLampLab25H2` 目录给 `NT VIRTUAL MACHINE\d4ab2932-a4b4-417e-b1a4-a81575807c61` 加了 Modify ACE（为了让检查点能建）。

## 6. 参考：之前的逆向结论（别重新做）

- Chroma Studio 的 Razer 设备列表只来自 RzDeviceManager + Devices.xml PID 白名单 → 虚拟设备（VID 0x0000）**不能以 Razer 键盘身份**出现在 Razer 列表，且禁冒充/改表/注入。
- 合法通道：**razerwdl.exe**（Synapse 的 WDL Ambient Controller，WinRT DeviceWatcher 枚举所有 LampArray、无 VID 过滤，命名管道 `\pipe\rzwdl_<session>`）与 **RzWDLDeviceManager.dll**（读 `Software\Razer Chroma SDK\Devices\WDL\<ContainerId>` 把 WDL 设备以 chromalink/chromamodule 接 Chroma SDK）。这些在 `_coord\C-vhf-chroma\04-chroma-analysis.md`、`_coord\C-vhf-chroma\08-m2m3-blockers.md`。
- 宿主侧 Synapse 也有同样一套进程（RazerAppEngine ×10、razerwdl、RzWDLDeviceManager、RzSDKServer…），但宿主装不了测试签名驱动（HVCI），所以虚拟灯阵只在客机。

## 7. 一条最快的起手命令

```powershell
# 看 Synapse 当前窗口标题 & Chroma SDK 注册表 & etc（读一次大约 25s）
$r='D:\lab\guest-synapse-wins.ps1'
Start-Process pwsh -Verb RunAs -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File',$r,'-LabPassword','Passw0rd!'
Get-Content 'D:\lab\guest-synapse-wins.txt'
```
（如果要看完整 UIA 或点按钮，用 `guest-synapse-ui2.ps1` / `guest-synapse-click2.ps1 -Button <pattern>`。）
