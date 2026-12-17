# ATK FUZZY63 V2 颜色联动实验

此版只验证客机 Studio 画布与实体键盘的短时同步。宿主没有安装虚拟驱动，也没有改 Razer 配置或 Windows 激活状态。保留现有 UI 和长期写入门控。

## 三种结果要分开看

- 原生 WDL。Chroma Studio 已识别键盘并显示 63 个灯点。既有 razerwdl 记录为 IsAvailable=false。未证明原生后台控制权已移交。
- 画布中转。客机前台工具只在 1024×768、Studio 最大化、缩放 86% 的校准布局读取灯点。用 WinRT 写入指定 ATK 虚拟键盘，验证 VHF 的 epoch、完整新帧、63 颗逐通道相等、回调和拒绝计数。静止时重新核对画面和驱动，独立记录为 studio-hold，不增加写入数。宿主通过 PowerShell Direct 获取匹配后的 RGB。色值来自预览渲染，可能包含界面亮度和色彩处理。
- 真机验证。已单独发送纯绿、橙色、青色三段，用户确认颜色清晰、Caps Lock 保持红色、停发后恢复原紫色。该校准不属于原生 Chroma 输出。

## 硬件限制

目标为 Velota Fuzzy 63 V2，VID 373B、PID 12A6、MI_01、FF60:0061、385 字节输入输出、固件 2.20。校准限定于当前固定紫色 #BA59FF、灯效 2、亮度 18、速度 127、两个红色锁定指示器，若变更会拒绝测试。状态文件必须是新文件。

HUB 3.2.36 的 0x4B 槽 1/2 是 Caps Lock 与 Win 锁指示灯。旧的索引 0 校准未读回目标色，已自动恢复。新版禁止在该真实设备上经 0x4B 写像素。临时 RGB 使用 0x20、模式 1、125+15 两包，第二包从第 9 行第 0 列开始。第 28 号逻辑灯对应 Caps Lock，锁定时将上下两个位置设为红色。未绑定的 Delete 和空白填充位置在当前映射为黑色，未逐键校准。没有写灯效配置、亮度、速度、触发、键位或固件。

键盘依赖持续的临时帧。停发后交回固件，不补发紫色帧。测试受 5 秒限制，源文件超时 900 ms 停发。原生 Caps Lock 配置始终不变。建议后续逐键验证两层灯珠、空格和额外位置，再考虑长期运行。

## 最终测试记录

2026-12-17，Studio63-67bd8cd28db649c8828f1bccc4d84cfc。客机 12 秒内采集 46 次，28 次实际新帧（145 到 172），18 次静态复核。DIAG 从 343 到 371，SetFeature 从 279 到 307，末次均为 Report 5 / 10 字节，拒绝计数保持 0。实体端约 5 秒发出 75 组、150 个颜色包，可逐组按顺序匹配回读帧。该段预览停留在蓝色附近，共 4 种不同颜色，Caps Lock 关闭。USB 发送成功不能证明每个灯珠的实际亮度。另一次对比测试 Caps Lock 开启，共 76 组，用户确认红灯与恢复。两轮配置前后相同。

早期测试中，单独发送 Esc 会使其他灯暂时变暗，补发紫色又触发一次，因此最终版本用停发恢复。早期画布中转在静态画面和任务查询期间触发过数据过期，已加静态复核和空闲查询。不要把 46 次采样计作 46 个新帧。

## 按需复测

只在原测试环境中使用。在宿主 PowerShell 7 中进入解压目录。第一条命令是离线证据核验，无需键盘。第二条命令只测试真机三色，不依赖虚拟机。每次都会新建基线文件。第三组命令需要管理员 PowerShell、客机原控制台会话 1 及已显示的 Studio 画布。省去 -SyncKeyboard 时只验证客机虚拟灯阵。

~~~powershell
py -3 .\evidence\verify-evidence.py

.\atkbridge.exe velota-test contrast --require-real --allow-write --hold-ms 5000 --state-file ".\before-$([guid]::NewGuid()).json"

$credential = Get-Credential -UserName User -Message 'ATKLampLab25H2'
.\Run-Studio63.ps1 -Credential $credential -Binary .\atkbridge.exe -LogRoot .\runs -SyncKeyboard
~~~

本包没有安装器、账号或后台自启动。仅用于有限时长的测试。程序依据原机参数拒绝不匹配设备和状态。请勿在写入期间同时用其他软件改键盘配置。使用官方软件调色后不要为通过检查而手动改回配置。

## 源码和测试

见随包 ATK-Studio63.patch。隔离副本以 4682bd2 为基线执行 cargo test --workspace --offline --locked，290 项通过，1 项需要独立 86 灯 Razer 键盘的测试忽略。已单独验证此补丁能够应用于隔离基线。前端并行开发改动未纳入补丁。
