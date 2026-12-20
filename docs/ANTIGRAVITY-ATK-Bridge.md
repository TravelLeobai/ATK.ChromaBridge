# ATK Bridge 开发交接 · 给 Antigravity

请直接接手开发。先完成下方 P0，再并行准备 P1 的离线验证。没有 RP2040 实板也能完成 P0。以用户后续指令为准，旧文档中的分支、进度和临时授权不要沿用。

## 目标与边界

最终目标是让 Windows 11 实机上的雷云原生控制 ATK FUZZY63 V2 灯光。优先推进 RP2040-Zero USB LampArray，保留客机 VHF 作为对照。键盘和开发板分别接电脑。USB 路线成功后，日常运行不需要客机、自定义内核驱动、Python 或屏幕采集。

- 只允许改变临时 RGB。保留 Caps Lock 开启时的红灯，关闭后回到当前灯效。停止发送后由固件超时恢复原灯效。用户历史基线为固定紫色 #BA59FF、亮度 18、effect 2、两路指示灯红。每次以当次实测为准，禁止把历史值强写回去。
- 不改键位、磁轴、触发行程、回报率、板载配置或键盘固件。不要持久化灯光，不默认开机写色，不通过关闭 HVCI、绕过 UAC 或导入测试证书迁移。禁止访问 G 盘。保留用户现有设置。
- 此前用户仅同意可恢复的单键和短时整板颜色测试。新一轮必须明确当前设备与测试时段，先只读，确认人在场再短测。长期推流、开机运行、推送或部署到用户环境需另行授权。不要在仓库、日志或聊天中记录密码。旧交接历史曾包含实验凭据，请安排轮换。

## 工作区与证据

- 主仓库 E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge，GitHub TravelLeobai/ATK.ChromaBridge。交接时 master 和本地记录的 origin/master 同为 244e9016dd2ba239c8f782722daa884e7265726d。先检查 git status -sb、git log -3 --oneline 和 git diff。不要回到旧 main、覆盖新改动或重复应用 ATK-M3 补丁。
- packaging/windows 下 build.py、launcher.nsi、setup.nsi 是尚未跟踪的安装脚本。交接包附同路径副本，若已有文件先比较。整理为独立提交，保留其它工作区内容。没有要求推送。
- 本机输出根目录为 C:\Users\黎翱白Leobai\Documents\Codex\2026-12-17\atk\outputs。安装包 ATK-Bridge-Setup-x64.exe 为 0.1.0 未签名实验版，按用户安装，带运行库和启动器。已测试安装、覆盖、开始菜单、前后台启动、卸载、用户设置保留。没有内核驱动或自动烧录。测试副本已卸载。
- 安装包采用 RP2040-Zero\Reactor 内客机验证版，当前 native\target\release 中同名文件哈希不同。复现时先核对 SHA256.txt，重编后按新版本重测，不要混用。固件为 RP2040-Zero\ATK-Zero-Lab.uf2。交接包不含程序和固件二进制。
- 以前的验证记录见 docs/C-line/Native-Relay-20261217.md、docs/calibration/Velota-Plane-Gamma-20261217.md、输出目录 RP2040-Zero\Reactor 下的 guest-final.log、first-round.log、second-round.log、tests-final.log。

| 环节 | 已确认的范围 |
|---|---|
| 客机原生控制 | ATKLampLab25H2 上做过 Razer → Windows → Razer 对照。WinRT → VHF → GET_FRAME 最终连续三轮 63/63 匹配，序号 4973→5028、5078→5081、5082→5125，拒绝为零。结束后帧 5146→5188，SetFeature 5260→5302。单靠增长不能判定来源。 |
| 实体输出 | 客机原生帧经中转交给宿主 velota-test live，四次短测发送 74/75/74/75 组。用户确认颜色变化、Caps Lock 红灯及停发恢复。此结果仅覆盖 CLI 路径。 |
| Reactor | 已接入本机驱动、模拟驱动、USB 等九种来源。客机界面点 Apply 验证 USB 缺席时停帧、切回驱动恢复。输出端用模拟设备。Rust 工作区 347 通过、1 忽略。 |
| 固件 | Waveshare RP2040-Zero 2 MB。C 测试、ARM 回调模拟、UF2 校验及 Rust 解码通过。尚无实板枚举、雷云接管、热拔插或端到端输出证据。 |
| 实机驱动 | 宿主 HVCI 开启，尚无可部署的微软签名包。继续保留 VHF 测试环境。 |

## P0 · 先修后台实体输出与安全停发

安装版启动测试中 UI 自动选中了实体键盘，日志出现 lighting output is disabled reason=no lighting command is known for this device。识别设备不代表已经获得写权限。先追踪以下代码，再提交最小改动。

1. 检查 native/crates/bridge-ui/src/main.rs 的 auto_select_hardware、bridge-host/src/worker.rs 的 SelectDevice、bridge-core/src/engine.rs 构造 WriteGate 和 tick、assets/devices/velota-fuzzy63-v2.json。当前真实会话多项验证字段固定为 false。核对设备模型、固件、HID 接口、报告长度和协议选择。不要猜 PID、改 JSON 冒充实测或直接把 gate 全设为 true。
2. 对照 native/crates/atkbridge-cli/src/velota.rs 与 atk-protocol/src/velota.rs，抽出可共用的临时颜色编码、发送节奏、超时和停止逻辑。先做内存模拟传输测试。区分通用 RGB 输出与 Velota 两报告路径，逐字节验证双灯位顺序。不要在 UI 启动脚本调用 CLI 循环推送。
3. 新增明确的只读检查和用户触发的限时测试。仅对已核验设备、当前连接和协议生效，重连后重新核验。先单键再整板，单次最长 5 秒。分别记录用户授权、握手结果、发送帧数、停止原因和恢复观察。保持普通使用的长期写入门禁关闭。关闭窗口可能只进入托盘，必须有显式停止按钮和独立超时。
4. 修复来源失效时的输出风险。bridge-core/src/sources.rs 中驱动缺席曾返回黑帧，重复帧会刷新 last_new_at。分别记录最后成功读取时间与最后序号变化时间。静态色允许序号不变。读失败、无效帧、切源、暂停、休眠或断开时停止发送，避免黑帧和跨连接旧帧。USB 当前已有 250 ms 读回超时及约 2 秒重试，检查阻塞读、恢复和拒绝计数变化。验证设备恢复后不会自行恢复已结束的测试。
5. UI 分别显示来源在线、帧有效、控制方是否验证、输出设备、写入许可及原因。模拟必须明确标记。增加故障注入用例，覆盖错误设备、双板、截断、自治模式、序号不变、拔插、授权过期、Caps Lock 和退出。验收时无授权或来源失效后，模拟传输不得再收到灯光包。先交付离线测试结果和修改清单。

## P1 · RP2040 实板验收

1. 对照 firmware/ATK.UsbLampArray/{main.c,lamp.c,probe.py} 与 native/crates/bridge-core/src/usb_lamp.rs。灯阵使用无填充描述符、63 灯、IntensityLevelCount=1。强度 0 熄灯，非零保持 RGB。Windows 走 Feature 4，含 ID 51 字节，每批最多 8 灯，Complete 时提交。支持 Range 5。WriteReport 为零不构成失败。
2. 实验标识 CAFE:A763，产品 ATK Chroma USB Bridge，读取接口 Usage Page FF42、Usage 1。Feature 8 总长 210 字节。偏移 0 为 ID，1–4 为 ATK1，5 为 63，6 有效，7 自主模式，8 保留，9/13/17 为小端 u32 的提交序号、更新数、拒绝数，21 起 189 字节 RGB。接口不提供键盘输入。公开发行前解决合法 VID/PID。
3. 无板时继续补跨语言契约测试，让 C/ARM 生成的原始快照经过 Rust 解码。实板到手确认型号及备份后按 BOOT 插线，仅把 UF2 复制到开发板 RPI-RP2，绝不刷键盘。板载 RGB 未实现显示。先关闭实体输出，通过 Windows 动态照明和只读 probe 验证绿、橙、青及非满亮度混色，再做 63 个不同颜色验证映射。
4. 雷云动态效果 → Windows 固定色 → 雷云动态效果，各记录 10 秒原始快照及优先级，结束恢复原设置。若失败，按 USB 枚举、HID 报告、Windows 动态照明、razerwdl、Rust 接收顺序定位。不得用屏幕取色或 mock 冒充。最后关闭客机复测，经 P0 安全验证后才进行实体短测。用户确认 Caps Lock 红灯、关闭后跟随当前色及停发恢复，才记为通过。

## P2 · 回归与发行

在仓库根目录用 PowerShell 执行。工具路径为本机约定，先检查是否存在。默认运行离线项，最后的 probe 仅在插板后运行。

~~~powershell
$env:Path="$HOME\.cargo\bin;$env:Path"
Push-Location native
cargo test --workspace --locked --offline
cargo build --release --locked --offline -p bridge-host -p bridge-ui
Pop-Location
Push-Location firmware\ATK.UsbLampArray
.\build.ps1
.\test.cmd
$env:PYTHONPATH='E:\atk-pico\emu'
python -B arm_check.py
Pop-Location
# 插板后
$env:PYTHONPATH='E:\atk-pico\py'
python -B firmware\ATK.UsbLampArray\probe.py --seconds 30 --json
~~~

- 客机优先使用已授权的 PowerShell Direct。不要硬编码旧 IP。旧版位于客机 C:\atk，新版测试放在 C:\atk-lab\Zero1219。使用独立 --settings-dir 和相同 --instance-id 隔离前后台。注意 UI 可能自动选真机，测试必须验证实际输出设备及门禁。使用 scripts/Run-M3.ps1 时明确传入已验证的 CLI 和 -Runs 3，先检查其凭据参数。前台焦点失败要保留日志，隐藏控制台启动器并保留测试程序前台校验。若设备序号卡死，先只读诊断，客机重启需当次确认。
- 重新打包前检查版本、图标、文件占用、启动与退出、卸载残留。运行下面命令生成新目录，避免覆盖已验收安装包。对比 EXE 哈希、安装测试及模拟配置后再考虑签名发行。

~~~powershell
python packaging\windows\build.py --nsis E:\atk-pico\setup\nsis\makensis.exe --app native\target\release --crt E:\VSBuildTools\VC\Redist\MSVC\14.44.35112\x64\Microsoft.VC143.CRT --out E:\atk-pico\candidate
~~~

每轮交付列出代码变更、运行命令、证据路径、失败与回滚结果、尚未验证项。分别汇报模拟、客机、USB 实板、实体键盘四种证据。没有板时先完成 P0 和 P1 离线项，不要停下来等待硬件。
