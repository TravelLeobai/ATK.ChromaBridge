# B 就绪说明：单键校准写入（未执行，等待设备隔离解锁）

- 状态：**READY / NOT EXECUTED**（B 未向真实键盘发送任何报文，含只读报文）
- 时间：2026-12-15T20:56+08:00
- 阻塞原因：轮询等到的是 `_coord\A-needs-user.done`（2026-12-15T20:56+08:00），不是 `A-firstbatch.done`。
  A 的浏览器桥接未连接，需用户手动在 Chrome/Edge 跑 `_coord/A-hub-capture/observer.js` 抓 HUB 首批报文。
  用户接手后 HUB 随时可能连接键盘 —— 此刻 B 写入会与 HUB 并发争用 HID 配置集合（固件无事务 id，报文会交错错配）。
  按简报 A/B 隔离规则第 2 条与任务指令：不抢写，写就绪说明返回，等主对话协调。

## 解锁条件（缺一不可）
1. 用户按 `_coord\A-observer-ready.md` 步骤完成 HUB 首批报文捕获。
2. 用户**断开 HUB 设备 / 关闭 HUB 标签页**（释放设备）。
3. 主对话写 `_coord\A-firstbatch.done`（含时间戳 + 首批报文路径 + 已断开声明）。
4. 重新派遣 B（或 B 重新轮询该标记），确认设备空闲后执行下方计划。

## 已完成的只读准备（全部不碰设备）
- CLI 已编译存在：`native\target\release\atkbridge.exe`（Test-Path = True，无需重新 build）。
- 源码核对（atk-protocol/src/lib.rs:597-616、atkbridge-cli/src/main.rs:1094-1165）：
  - `key-light 0` → `02 96 4B 00`（custom_get，只读，WriteGate 保持锁定）；回复 byte2=key，byte3/4/5=R/G/B。
  - `light 0 000040 --allow-write` → `03 96 4B 00 00 00 40`（custom_set，单灯，一帧一灯）。
  - 无 `--allow-write` 时 light 直接拒绝："lighting writes need --allow-write. Nothing was sent."
- **陷阱（执行时必须检查）**：`cmd_light` 在找不到硬件时会**静默落到模拟器**，输出
  "No hardware found; writing to the simulator instead." / "simulator accepted LED ..."。
  真机验收只认 "wrote LED 0 = #000040" 且读回寄存器一致；模拟器输出不得标为真实结果。
- 基线（D:\lab\real-keylight-20261215.jsonl，A/主对话先前只读所存）：key0 = r0,g0,b0 = **#000000**，firmware 2.20。
  执行时仍须现读确认（步骤 1），恢复色以现读值为准。
- CLI 支持 `--record <file>`：把每次 HID 交换追加成 JSONL，执行时用于原始帧证据。
- 当前整板灯效（简报）：effect=14, brightness=50, color=#FF0000, speed=127, colorful=false。

## 执行计划（见到 A-firstbatch.done 且设备空闲后，严格按序）
环境：`$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"`；cd `E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\native`。
产出目录：`_coord\B-key-calibration\`。每步输出 tee 到 `commands.log`。

1. 写前只读：`.\target\release\atkbridge.exe key-light 0 --json --timeout-ms 2000 --record readback-pre.jsonl`
   → 存 `readback-pre.json`（原始色，预期 #000000）。
2. 测试写入（仅一次）：`.\target\release\atkbridge.exe light 0 000040 --allow-write --timeout-ms 2000 --record write-test.jsonl`
   → 输出必须是 "wrote LED 0 = #000040"（真机路径）；若出现 simulator 字样立即停止并报告。
3. 写后读回：`.\target\release\atkbridge.exe key-light 0 --json --timeout-ms 2000 --record readback-post.jsonl`
   → 存 `readback-post.json`，预期 r=0,g=0,b=64（#000040）。这是协议写入成功的寄存器证据。
4. 保持约 5 秒（≤5s），让用户肉眼观察哪颗物理 LED 变蓝 → LED 索引校准（Esc 上半假设）。
   视觉确认由主对话/用户记录到本目录；B 只负责读回证据。
5. 恢复写入（仅一次）：`.\target\release\atkbridge.exe light 0 <步骤1原始色> --allow-write --timeout-ms 2000 --record write-restore.jsonl`
   （原始色预期 000000；若步骤 1 读到别的值，用实际值）。
6. 恢复读回：`.\target\release\atkbridge.exe key-light 0 --json --timeout-ms 2000 --record readback-restore.jsonl`
   → 存 `readback-restore.json`，确认等于步骤 1 原始色。
7. 汇总 `RESULT.md`：写前/写后/恢复颜色、全部命令输出、LED 索引校准结论（待用户视觉确认）、是否需切模式。

## 授权边界（执行时不得超出）
- 仅 key index 0；仅 0x03/0x96/0x4B 单灯命令；测试色 #000040（低亮蓝）。
- 写入次数：1 次测试 + 1 次恢复，共 2 次；不连续写、不写其他键、不做全帧（顶层 0x20 未验证，禁止）。
- 蓝色保持 ≤5 秒。
- 不改键map/磁轴/回报率/固件/其他设置；不碰 Flash/EEPROM/Bootloader/未知命令；不永久解锁 WriteGate。
- 不访问 G:\（用户 NAS）。
- **模式风险**：若读回成功但物理 LED 不亮，或发现必须切换整板灯效模式（如 custom/FN+INS 类）才能显示单键色：
  **立即停止，不擅自切模式**，写说明返回，需重新申请授权。
- 验收 = 读回证据 + 用户视觉确认；WriteFile 返回成功不算灯光验收；不伪造结果。

## 给主对话的协调请求
用户完成 HUB 捕获并断开后，请写 `A-firstbatch.done` 并重新派遣 B 执行上述计划。
B 本次未发任何设备报文，设备状态与 B 接手前完全一致。