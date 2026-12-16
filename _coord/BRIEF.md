# ATK.ChromaBridge 并行任务共享简报（2026-12-15 20:51）

三个子 agent（A/B/C）共用本简报。主对话负责汇总。所有产出落盘到仓库或 D:\lab\。

## 仓库与环境
- 仓库：`E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge`
- Rust 构建：先 `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"`，cd native，`cargo build --release -p atkbridge-cli`
- CLI：`native\target\release\atkbridge.exe`
- 证据目录：`D:\lab\`（已建）；协调目录：仓库 `_coord\`
- shell 用 pwsh（Windows）。bash 是 WSL 会乱码，别用。

## 真实设备（已实测确认）
- ATK VELOTA FUZZY63 V2，VID=0x373B PID=0x12A6，MI_01，usage page 0xFF60 usage 0x0061
- HID 路径：`\\?\HID#VID_373B&PID_12A6&MI_01#9&2f097294&0&0000#{4D1E55B2-F16F-11CF-88CB-001111000030}`
- Report ID=0，Windows 输入/输出报告各 385 字节（payload 384，零填充）
- 协议版本 1，固件 2.20（firmware_v2=true），manufacturer Velota，回报率 8000Hz
- 当前整板灯效：effect=14, brightness=50, color=0xFF0000(红), speed=127, colorful=false
- 单键基线（只读已存 D:\lab\real-keylight-20261215.jsonl）：key0=#000000, key1=#ff0000, key2=#ff0000, key3/4/5=#000000
- 全量只读状态：D:\lab\real-inspect-20261215.json

## 协议事实（来源 OpenMouse-Project/keyboard-protocol，AGPL-3.0，只参考事实不抄代码）
- 帧格式：byte0=命令，payload 从 byte1，零填充进 384。回复 echo 命令；0x02/0x03 还 echo byte1，custom id 0x96 时 byte2=channel。
- 命令：0x01 协议版本；0x02/0x03 get/set keyboard value（byte1=0x96 时 byte2=custom channel）；0x07/0x08 set/get 背光块(channel 0x41)；0x12 keymap；0xFE tap-dance。
- 单灯：channel 0x4B，`03 96 4B [key, r, g, b]`（custom_set）。读回 `02 96 4B [key]`。
- 区域灯：channel 0x53（logo240/side241/front242/button243），fw2.1+ 走这个。
- channel 0x20 = 高级按键(RS/SOCD/OKS/AKS)，不是灯光！
- 顶层命令 0x20 = 候选全帧灯光（rgb_stream.rs COMMAND_LIGHT_BUFFER），与 channel 0x20 不同命令空间，未在本板验证，禁止未验证实发。
- LED 映射是假设：Esc=ledUpper0/ledLower1，vertical-dual upper=2i/lower=2i+1，63键×2=126 LED。需对板校准。

## CLI 命令
- `probe --timeout-ms 2000`：只读协议/固件查询
- `inspect --json --timeout-ms 2000`：只读全量状态（含灯效）
- `key-light <index> [--json] --timeout-ms 2000`：只读单键颜色
- `light <index> <rrggbb> --allow-write --timeout-ms 2000`：写单键颜色（0x4B），需 --allow-write

## 硬约束（全部 agent 必须遵守）
- WriteGate 默认锁定；只有 B 在用户授权范围内做单键写入。
- 禁止固件/Flash/EEPROM 保存/Bootloader/未知命令。
- 禁止改键map/磁轴参数/回报率/其他设备设置。
- 禁止冒充雷蛇、改 Devices.xml、注入雷云进程。
- G:\ 是用户 NAS，严禁任何直接/间接访问。
- 不动宿主 HVCI/Secure Boot/BCD。
- 不伪造硬件测试结果；模拟设备测试不得标为真实适配完成。

## A/B 设备隔离（关键）
真实键盘的 HID 配置集合是单一共享资源。官方 HUB（A）和我们的 CLI（B）不能同时连接——
固件无事务 id，两个控制器并发会交错报文、错配响应。所以时间分片：
1. A 先连官方 HUB 抓首批 384 字节实时报文，存证。
2. A 抓完后断开 HUB（关闭 HUB 标签页/断开设备），写标记文件 `_coord\A-firstbatch.done`（内容含时间戳+首批报文路径+已断开声明）。
3. B 轮询等待该标记（有界等待），确认设备空闲后才写。
4. C 完全不碰真实键盘（只做虚拟 LampArray 驱动/WinRT/Chroma），与 A/B 无冲突，全程并行。
若 A 无法访问浏览器（子 agent 无用户标签页上下文），A 写就绪观察脚本+说明到 `_coord\A-observer-ready.md` 并写标记 `_coord\A-needs-user.done`，主对话/用户接手点击 WebHID；B 见到 A-needs-user 标记时不得抢写，等主对话协调。

## 各 agent 产出落盘
- A：`_coord\A-hub-capture\`（观察脚本、原始报文 jsonl、分析）+ 标记文件
- B：`_coord\B-key-calibration\`（写前/写后/恢复 readback、命令日志、用户视觉确认记录）
- C：`_coord\C-vhf-chroma\`（诊断输出、调用栈、进展）