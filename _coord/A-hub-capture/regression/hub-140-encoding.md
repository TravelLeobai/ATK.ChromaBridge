# HUB 官方 0x20 编码回归参考数据（A 线冻结留存，2026-12-16 17:25）

来源：HUB v3.2.36 `static_useDevice-DCF5R_1-.js` 的 `li.getRGBCommands`（Velota/FUZZY63 V2，
PID 0x12A6，versionCode≥100），经 `mock-webhid-capture.js` 在 Node 离线实跑截获（无真机）。
生成命令：`node _coord/A-hub-capture/mock-webhid-capture.js`（输出同 D:\lab\mock-webhid-result.txt）。
矩阵：10 行 / 140 位 / 70 个 mt:0 下平面键；每行键数 14,14,14,14,13,13,14,14,15,15。
**这是「HUB 如何编码」的参考真值，不是「物理 LED 数」的确认**——物理 LED 126 还是 140、
填充位是否点亮，仍待真机。WriteGate 全帧写入保持关闭。

## 编码规则（已坐实）
- 报文头 `[0x20, mode, row, col, count]`，后接 count 个 RGB 三元组；mode=0（静态）。
- row = 矩阵行号 y（0..9）；col = 行内列号 x（0..14）；count = 本包 LED 数。
- 单包上限 125 LED（HUB lightsPerPacket）；超出按行边界续包，**col 续包归 0、row 进到下一非空行**。
- 隐藏键（hide && !keepInProtocol）跳过；FUZZY63 V2 全部 keepInProtocol，故 140 位全发。

## 参考输出（全白帧，逐字）
```
matrix rows: 10 totalKeys: 140 kept(non-hide||keepInProtocol): 140 plane1(mt:0): 70
per-row key counts: 14,14,14,14,13,13,14,14,15,15
per-row kept counts: 14,14,14,14,13,13,14,14,15,15

=== 126-color frame (project assumption 2x63) (input colors=126) -> packets=2 ===
  pkt0: row=0 col=0 count=125 bytes=381 rgbTriples=125
  pkt1: row=9 col=0 count=1 bytes=9 rgbTriples=1
  TOTAL LEDs addressed: 126

=== 140-color frame (full matrix positions) (input colors=140) -> packets=2 ===
  pkt0: row=0 col=0 count=125 bytes=381 rgbTriples=125
  pkt1: row=9 col=0 count=15 bytes=51 rgbTriples=15
  TOTAL LEDs addressed: 140

=== 63-color frame (single plane) (input colors=63) -> packets=1 ===
  pkt0: row=0 col=0 count=63 bytes=195 rgbTriples=63
  TOTAL LEDs addressed: 63

=== 70-color frame (one plane incl fillers) (input colors=70) -> packets=1 ===
  pkt0: row=0 col=0 count=70 bytes=216 rgbTriples=70
  TOTAL LEDs addressed: 70
```

## 关键回归断言（未来真机/编码器对照用）
1. 140 色全帧 → 2 包：pkt0(row0,col0,125) + pkt1(**row9,col0**,15)。第二包 col 必为 0、row 必为 9，
   **绝不是 col=125**（本仓库 rgb_stream.rs 线性分包占位与此矛盾，已标 known-wrong）。
2. 126 色 → pkt1(row9,col0,1)；第 126 个 LED 落在矩阵 row9 col0。
3. 单包 count ≤ 125；bytes = 6 + 3*count（头 6 字节含 0x20/mode/row/col/count + 1）。
4. deviceBlocks=140（v 含隐藏键 opacity0 仍 push，g=surround=0），故 HUB 实发 140 位。

## 状态
protocol-source-verified / framing-verified / topology-unverified（物理 LED 数与填充位语义）/
hardware-write-unverified。A 线冻结，不再扩业务代码；本数据留作回归参考。