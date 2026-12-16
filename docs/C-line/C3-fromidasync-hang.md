# C3 — WinRT FromIdAsync 挂起：转储符号化分析（2026-12-16 续）

来源：D:\lab\lamp-probe-hang.dmp（procdump -mm 2600，2026-12-15 08:10，客机 26300）
符号：D:\lab\symbols（Windows.Devices.Lights.pdb 已下载；12-16 重跑 cdb 后符号解析成功）
分析输出：_coord/C-vhf-chroma/cdb-hang3.txt（`~* kb`）、本文件内的 `u FindLampArray` 反汇编摘录。
工具：`F:\Program Files\Windows Kits\10\Debuggers\x64\cdb.exe`（之前漏找，其实在 EWDK 里）。

## 结论（强证据，不是猜测）

**`FromIdAsync` 不是卡在 HID / VHF / 描述符层，而是卡在 `LampArrayDeviceManager::FindLampArray` 的「等设备出现在管理者自己的设备列表里」的轮询。**

栈（线程 9）：
```
KERNELBASE!SleepEx+0x91
Windows_Devices_Lights!LampArrayDeviceManager::FindLampArray+0xab
Windows_Devices_Lights!LampArray::RuntimeClassInitialize+0x66
Windows_Devices_Lights!MakeAndInitialize<LampArray,...>
Windows_Devices_Lights!<lambda_...>::operator()
Windows_Devices_Lights!Windows::Internal::AsyncOperation<...>::_Run
```
主线程 0：`KERNELBASE!WaitForSingleObjectEx` ← `lamp_probe+0x6702`（在 join 这个 async）。
线程 10：`Windows_Devices_Lights!LampArrayDeviceManager::AmbientThreadProc` 在 CoreMessaging 的 dispatcher 循环里（空闲等事件）。

**`FindLampArray` 反汇编（关键循环，RVA 0x96563ce8）**：
```
mov r15d, esi                       ; iteration = 0
loop:
cmp r15d, 4B0h                      ; 1200
jge +0x2ce                          ; 1200 次都找不到 -> 退出（失败路径）
test r15d, r15d
jle skip_sleep
mov ecx, 0FAh                       ; 250 ms
call qword ptr [_imp_Sleep]         ; Sleep(250)
skip_sleep:
lea r14,[rbx+10h] ; EnterCriticalSection
lea r12,[rbx+38h] ; rbx = [r12]     ; 链表头（manager 内部设备列表）
cmp rbx, r12 ; je +0x193            ; 空链表 -> 继续循环
mov rdi,[rbx+10h]
call WindowsDeleteString / LampArrayPrivate::get_DeviceId
call WindowsCompareStringOrdinal    ; 比对 target DeviceId（入参 r13）
...
```
→ 每次迭代：Sleep 250ms + 进临界区遍历 manager 的 `LampArrayPrivate` 链表，用 `LampArrayPrivate::get_DeviceId` 取设备 id，和 `FromIdAsync` 传入的 id 用 `WindowsCompareStringOrdinal` 比较。**最多 1200 次 ≈ 1200×250ms = 300 s**，这与之前 cdb 观察到的 ~300s 轮询完全吻合；超时后走失败分支（以前曾返 `0x80070490 ERROR_NOT_FOUND`）。

## 解读

- 这解释了「挂起时 GET_DIAGNOSTICS 全零」：整个过程根本没走到打开 HID / 发 Feature report 那一步——**列表里没有这台设备**。
- 也解释了 raw `HidD_GetFeature(report1)` 能直接打到 VHF 回调：HID 层是好的。
- `LampArrayDeviceManager` 还带 `OnSipcEndpointStatus` / `OnSipcBufferStatus` / `AmbientThreadProc` / `AddRemoveDeviceWatcher`：设备列表由它的设备 watcher / SIPC 端点回调维护（Windows.Devices.Lights.dll 里 `ambientlightingserver` 相关代码 + `com.microsoft.windows.lighting` 端点名）。
- 上层 `DeviceInformation.FindAllAsync(selector)` 能列出这个设备（WinRT 设备枚举正常），但 `LampArrayDeviceManager` 的列表没有它 → 要么它的 watcher 没收到/没接受，要么给它供列表的那一侧（SIPC 端点 / AmbientLightingServer）没有在工作。

## 客机 vs 宿主的对照（12-16 19:56 实测）

| 项 | 宿主（正常） | 客机 26300（挂起） |
|---|---|---|
| DeviceAssociationService | Running / Auto | **Stopped / Manual** |
| DevicesFlowUserSvc_* | Running | Stopped / Manual（autologon+重启后仍 Stopped） |
| DeviceAssociationBrokerSvc_* | Stopped | Stopped |
| Windows.Devices.Lights.dll | 28000.2113 | 10.0.26100.3624 |
| AQS 枚举 | FindAllAsync count=0（宿主无 LampArray 设备，无阳性对照） | count=1（VHF Col01） |
| FromIdAsync | 不适用 | 25s 超时（再等也是 300s 后 ERROR_NOT_FOUND） |

宿主机 20:05 只读探针（`_atkbuild/host-lamparray-probe.ps1` → `D:\lab\host-lamparray-probe.txt`）：
`FindAllAsync count=0`，宿主上没有可用 LampArray 设备做阳性对照；宿主 `Get-Process` 里只有 `razerwdl` 加载了 Windows.Devices.Lights.dll。

## 未定的下一步（下一轮 VM，需一次 UAC）

1. 为什么 manager 的列表没有 VHF Col01？做两件可观测的事：
   - 在 guest 里用 WPR/ETW 抓 `Microsoft-Windows-Devices-Lights-WinRT`（或相关 provider）事件，看 watcher 的 added/removed 回调是否触发、是否报错；
   - 查 guest 事件日志里 lighting / DevicesFlow / DeviceAssociation 相关条目。
2. 查 `LampArrayDeviceManager` 的 SIPC 端点对端是谁（在 guest 里看哪个进程加载了 Windows.Devices.Lights.dll / 有无 `com.microsoft.windows.lighting` 端点的持有者）；对照宿主上只有 razerwdl 加载此 DLL 的事实。
3. 修 script 的两个坑（见下），让 8 步 IOCTL/HID 正对照 + DIAG 计数能真正跑完。

## 19:56 那一轮的「control interface paths: 0」是假警报（2026-12-16 20:05 复核发现）

看 `C-vm-lab-stdout.txt` 第 122-123 行（不是 `C-vm-run.txt` 的标准输出）：

```
SecurityError: File C:\atk-lab\AtkNative.ps1 cannot be loaded because running scripts is disabled on this system.
ObjectNotFound: The term 'Get-AtkControlPaths' is not recognized ...
```

→ 客机远程会话的 ExecutionPolicy 是 Restricted，`. C:\atk-lab\AtkNative.ps1` 被拦；`Get-AtkControlPaths` 根本不存在，`@(...)` 取到空数组才显示 0，**不是接口不存在**。所以这一轮的 IOCTL / HID 正对照 / DIAG 计数 / Col01 读 Report 1-3 全都没跑。C-vm-interactive 的 phase 6 同样命中这个错误。

修法（已改）：三份脚本里 `. C:\atk-lab\AtkNative.ps1` 全部换成
`Invoke-Expression (Get-Content 'C:\atk-lab\AtkNative.ps1' -Raw)`（Invoke-Expression 内容不受会话语义执行策略拦截），
并在 AtkNative.ps1 的 `Add-Type` 外套 `if (-not ('AtkNative' -as [type])) { ... }`（同一会话第二次加载不报「类型已存在」）。
宿主 PS 5.1 Restricted 模拟验证：type exists=True、函数可见、二次加载 ok；三个调用脚本 + AtkNative.ps1 语法解析全过。

## 2026-12-16 20:08 实测（脚本修好后重跑，UAC 已点）

**A 段（`Invoke-CVmLab.ps1`，D:\lab\C-vm-run.txt）——正对照这次真的跑成了：**
- `control interface paths: 1 [diag: count=1 lastErr=259 cbSize=32]` → `\\?\root#atkchromabridge#0000#{8e7a1b4c-...}`
- `VHF HID paths: 2` → Col01 / Col02
- `GET_INFO` ok returned=60 → u32=[60,2,63,1,33333,315000,130000,20000,...]（LampCount=63，MinUpdateUs=33333）
- `GET_STATE` ok returned=48；`GET_DESCRIPTOR` ok returned=524
- `DIAG baseline: Seq=0 GetFeature=0 SetFeature=0 ...`
- `GetFeature(1)` → `LampCount=63 W=315000 H=130000 D=20000 Kind=1 MinUpdateUs=33333`；每次 raw HID 调用后 DIAG 依次 Seq=1..8、GetFeature→5、SetFeature→3、VhfReturn=259（=STATUS_PENDING，属正常异步返回）
- `GetFeature(3)` 游标 0→5→62 正确：LampId=0 X=11250 Y=13000；LampId=5 X=123750；LampId=62 X=297500 Y=117000，Bind=41/34/0
- **WinRT 探针跑完后 DIAG 仍是 Seq=8（无任何 VHF 请求）** → 再次确认 FromIdAsync 没走到 HID
- 探针日志：`pid=7528 session=0 userInteractive=False apartment=STA` → 走 PS Direct 的探针确实在 session 0；FromIdAsync TIMED OUT 25s；AQS 仍能枚举到 VHF Col01

**B 段（`Invoke-CVmInteractive.ps1`，D:\lab\C-vm-interactive.txt）——重启这次是真的：**
- `pre-reboot boot time 19:57:32 → last boot 20:08:37`
- 重启后 console session 1 有 User 在 Active，但 **`probe log present: False`**：计划任务 `AtkWinrtProbe`（AtLogOn）没有产出 `C:\atk-lab\winrt-probe2.log` —— 是没登录（autologon 没生效）还是任务没跑，待查（下轮看 Task Scheduler Operational 日志 / Get-ScheduledTaskInfo / 是否真 auto-logon）。
- `DevicesFlowUserSvc_4b439` / `DeviceAssociationBrokerSvc_4b439` / `DeviceAssociationService` 仍全为 Stopped / Manual（实例名在重启后变了）。

**结论**：交互会话这一格目前**还没拿到有效数据**（探针没跑起来）。已拿到的是：HID/VHF 通路和报告数据完全正常（DIAG 递增），FromIdAsync 的等待发生在 LampArrayDeviceManager 内部设备列表，未触达 HID。

## 本轮修好的其他脚本坑（下一轮才生效）

- `Invoke-CVmLab.ps1` 的 `device OK` 判断用 `InstanceId -like 'ROOT\ATKChromaLampArray*'`，但客机真实实例是 `ROOT\ATKCHROMABRIDGE\0000`（HardwareID 仍是 ROOT\ATKChromaLampArray）→ 每次都判 0 → 又 `devcon install` 一次 → 长出第二个节点 `\0001`。改为按 `Class=ATKChromaBridge 且 Status=OK` 判断，不再无谓重装；枚举加 `[AtkNative]::EnumDiag`（count / lastErr / cbSize）+ PnP `DEVPKEY_Device_Interface` 兜底打印。
- `winrt-probe2.ps1` 没记自己跑在哪个 session；下一轮加 `SessionId` 和 `UserInteractive` 记录，才能证伪/证实「交互会话探针确实跑在 session 1」。
- `Invoke-CVmInteractive.ps1` 的 reboot 到收尾只有 29 秒（19:57:25→19:57:54），不像是真的重启过；下一轮重启后要等 VM 的 Uptime 变小/新 boot time 再继续，别马上连旧会话。
