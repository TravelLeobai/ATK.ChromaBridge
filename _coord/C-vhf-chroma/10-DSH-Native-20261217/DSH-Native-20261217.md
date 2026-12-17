# DSH 交接｜ATK 原生后台接管与实机迁移｜2026-12-17

**先做第 1 步，不要重装驱动，不要重做 M3，不要重复应用补丁。** 客机已出现 Razer 原生后台写色，设备重新枚举后的持续性未过验收。实体键盘已通过三色测试和 Studio 画布中转。尚未验证原生后台帧直接到实体键盘，也没有在宿主安装虚拟驱动。

## 工作位置与现状

- DSH 主仓库为 E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge。收尾时 main 为 3f47d7c，已核对 9cd3d08 是其祖先。先看 git status -sb 和 git log -5 --oneline，保留并行 UI 工作。不要切回旧分支或在 work\atk 的旧副本继续改。
- 本说明及附件在 %USERPROFILE%\Documents\Codex\2026-12-17\atk\outputs。仓库 _coord\C-vhf-chroma\10-DSH-Native-20261217 另有同一份说明、复测脚本和节选证据。旧台账中的“未识别”“亮度不匹配”“未合并”和“0x4B 是普通单键灯”均已过时。
- ATKLampLab25H2，User，原控制台会话 1，Synapse / Chroma 访客模式。检查点 M3-passed-20261217-pre-synapse 是安装前状态，勿还原。不要连接增强会话、重启客机或切换会话。此次收尾未启动新的优先级切换实验，也没有保持实体写入进程运行。
- 正式 M3 采用 SetFeature 验收，见 docs/C-line/C0-captain-experiment-design.md。IntensityLevelCount 已由 255 改为 1。安装 Razer 之后两组三轮 63/63 逐通道匹配。WriteReport 属于独立 Output 路径，不作为此处失败依据。

## 原生接管证据与未决问题

客机 RazerDynamicLighting_qemfkr3nbbywc 1.0.3.0 已注册。实机的照明提供程序原本已有 Razer 优先。客机存在两个历史 VHF 设备记录，不能取第一个。必须通过在线 HID、Col01 和 ContainerId F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02 联合定位，实测实例尾部为 2&127C6283&0&0000。

只在客机 User 的 HKCU\Software\Microsoft\Lighting\Devices\<在线虚拟灯阵>\Providers 调换了原有两个 REG_SZ 值。现在 1 为 RazerDynamicLighting_qemfkr3nbbywc，2 为 WindowsLighting。全局仍是 Windows 第一，其他设备未动。原始备份在客机 C:\atk-lab\wdl-before-20261217-013157.reg。若需回到实验前状态，先确认设备实例仍完全匹配，然后在同一客机 User 下导入这份备份。正常接续请保持 Razer 第一。该操作只验证过当前客机版本，不要自动套用到宿主。

| 采样 | 帧号 | DIAG Seq | SetFeature | 首灯 RGB |
|---|---:|---:|---:|---|
| Windows 优先 | 173 | 372 | 308 | 0,120,212 |
| Razer 优先 | 217 | 416 | 352 | 9,60,127 |
| 随后 | 224 | 423 | 359 | 10,51,127 |
| 随后 | 230 | 429 | 365 | 12,44,127 |

客机日志 01:31:57.757，razerwdl PID 9108 报 IsAvailable=true、IsConnected=true、IsEnabled=true、LampCount=63。只运行只读 driver-snapshot，无 Studio 截屏中转或前台写色测试。末次报告 ID 5、10 字节，rejected=0。原始记录在 work\build\native-runs\20261217-173156.txt，节选在 ATK-Native-evidence.txt。客机和宿主显示时区不同，按 UTC 对齐。

**注意** 帧在重枚举前已经短暂停在 230。对客机虚拟灯阵 Col01 执行了一次设备重启后，后续 8 次仍是 230，不能据此断定重枚举是根因。画布实验也发生过约 5 秒的同色停留。不要把短时静止当作失控，不要循环重启设备。必须用长窗口和已知变色来区分。

## DSH 执行顺序

### 1. 先查原生链路，分离控制源

在宿主管理员 PowerShell 7 进入本文件目录。确认客机 Chroma Studio 仍在播放 Spectrum Cycling，关闭所有主动测试写入。不要启动 Run-Studio63.ps1、verify-roundtrip、studio-relay 或其他会抢前台的工具。只在凭据提示框输入，不从旧脚本提取密码。

~~~powershell
$cred = Get-Credential -UserName User -Message 'ATKLampLab25H2'
.\Test-ATK-Native.ps1 -Credential $cred
.\Test-ATK-Native.ps1 -Credential $cred -Compare
~~~

第一条默认只读，第二条只在目标设备为 Razer 第一且恰有两个提供程序时备份，然后按 Razer 5 秒、Windows 3 秒、Razer 14 秒采样，finally 写回 Razer 第一。输出在当前脚本目录 native-check-*.txt。脚本已做语法检查，**这组对照尚未执行**。如果因设备路径、哈希、用户或权限失败，先查差异，不放宽身份检查。若意外中止，核对两个提供程序及备份。不要运行 work\build 中的旧提权辅助脚本。

判定时，Razer 阶段看到新的可用性事件或对应后台效果日志，颜色实际变化时 VHF 完整帧、DIAG sequence 和 SetFeature 增长，epoch 不变、rejected 不增、lastStage=3、lastCompletion=0。Windows 阶段应失去 Razer 控制或切换到系统色，返回 Razer 后新帧再次增长。日志中历史事件不能代替本轮事件。若有疑问延长到 60 秒，并用官方 Studio 设绿、橙、青和一个分区图案，记录时间、预期与实际，随后恢复原配置。不要操作宿主鼠标。Razer 日志曾显示亮度 50，不能直接把预览像素等同于原生输出。

若卡住，依次核对在线实例及 Providers、Razer 包注册与进程会话、客机 %LOCALAPPDATA%\Razer\RazerAppEngine\User Data\Logs 下的 razerwdl.log 和 lighting-engine.log、C:\Program Files (x86)\Razer Chroma SDK\WDL\<ContainerId>.json、RzWDLDeviceManager.log。不能仅因 Devices\WDL 注册表为空判失败。区分 IsAvailable=false、可用但没有 Effect、Effect 变化但驱动无提交三类故障。

### 2. 把原生帧接入实体键盘，优先复用已验证的输出

- 参考 scripts/Run-Studio63.ps1 的数据校验、原子文件更新和退出清理，新建独立原生来源。**不要调用 studio-relay**。原生来源用客机 C:\atk-lab\atkbridge-intensity.exe lamparray driver-snapshot --json，或者复用 bridge-core 的 WindowsDriverClient 同句柄只读 GET_FRAME、GET_STATE、GET_DIAGNOSTICS。前三个采样要证明新提交和不同颜色来自第 1 步确认的 Razer 通路。
- 加入来源标识、单调时间、epoch 和序号。严格验证真实虚拟目标、63 组 RGB、有效完整帧、同一拓扑、无新增拒绝。正常同色时重新读设备确认，标记 hold，不伪造新提交。失焦不应阻止后台来源。失联、来源失控、错误帧或数据过期时停发。先做只读试跑，无需窗口采色或前台任务。
- 已验证的宿主程序在 outputs\ATK-Studio63.zip。其 live 输入是只有 63 个 RGB 三元组的 JSON 数组，UTF-8 无 BOM，文件须原子替换且小于 900 ms。写入程序在有效数据持续到达后独立启动一次，使用全新状态文件。只在用户在场、现有短时颜色授权范围内执行，禁止循环续跑。

~~~powershell
.\atkbridge.exe velota-test live .\rgb.json --require-real --allow-write --hold-ms 5000 --state-file ".\before-$([guid]::NewGuid()).json"
~~~

- 输出代码见 native/crates/atkbridge-cli/src/velota.rs、atk-protocol/src/velota.rs 和 atk-hid/src/session.rs。真机 Velota Fuzzy 63 V2，373B:12A6，MI_01，FF60:0061，输入输出 385，固件 2.20。只发临时 0x20 模式 1，140 位拆成 125+15，第二包 row=9、col=0。第 28 号逻辑键 Caps Lock 开启时两个灯位都保留红色。0x4B 是锁键指示灯配置，禁止写。停发后固件自行恢复，不补紫色帧。不能改键位、触发、灯效模式、速度、亮度或保存配置。
- 原状态是固定紫色 #BA59FF、灯效 2、亮度 18、速度 127。用户目视确认绿→橙→青共 76 组，红灯保留，结束恢复。另一次画布中转已验证 28 个新提交、18 个同色复核、75 组实体输出，详见 docs/C-line/Studio63-sync.md。这两次都不能替代原生同步验收。
- 第 2 步通过必须有无画布进程的来源证据、逐帧输入输出对应、用户确认变色与红灯、输出前后配置一致、停发恢复。仍依赖客机时写明“客机原生来源 + 实机输出”。

### 3. 完全脱离客机的实机迁移

实机内存完整性运行中。客机已加载 sys SHA256 为 BA5A8D557DAED4018176ABBC612272C2654D7FE193732B2F2BC5A2CBDC3AEC89，客机内 Valid 仅证明其测试信任。仓库中的 cat 在实机检查为 NotSigned。本轮没有安装宿主驱动、添加证书或降低安全设置。

先查匹配的微软签名包或硬件开发者签名渠道。没有就停在第 2 步并明确依赖。若有，先对 INF、CAT、SYS 做包一致性和内核策略签名验证，核对 ABI 2、63 灯、强度级别为 1、HVCI 兼容与回滚方案。获得宿主安装确认后再部署，只针对 ROOT\ATKChromaLampArray。不要从客机复制测试签名包当作正式包。保留宿主现有 Razer 设备和配置。

迁移后只在实机重新枚举新建 ATK 设备，重新解析设备路径，不复用客机实例。验证本机 razerwdl、无前台窗口和无 VM 连接时的背景帧，然后将第 2 步读取端切到本机。最后做退出恢复、Caps Lock 开关、超时、断开和重连测试。长期写入、开机启动及放开 WriteGate 均不在本次短时授权内。

### 4. 回归和交付

在独立构建目录执行 cargo test --workspace --locked --offline。9cd3d08 隔离基线为 290 通过、1 忽略，不能代替当前 main 的测试。在原生取证结束后再单独运行 scripts/Run-M3.ps1 -Credential $cred -Binary <已核验的程序路径> -LogRoot <新目录> -Runs 3。完成后确认后台能重新取得控制。归档版本、签名、来源、时序、逐帧结果与回滚记录。不推送凭据，不改写远端历史。旧台账曾包含明文凭据，需由所有者轮换并单独处理历史副本。

参考 [Windows 动态照明优先级](https://learn.microsoft.com/en-us/windows/apps/develop/devices-sensors/lighting-dynamic-lamparray)、[VHF 驱动架构](https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/virtual-hid-framework--vhf-) 和 [微软内核签名策略](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/kernel-mode-code-signing-policy--windows-vista-and-later-)。
