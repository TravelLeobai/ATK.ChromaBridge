# analysis-PLAN — 捕获报文分析计划（尚未执行，无捕获数据）

**状态：PLAN ONLY。** 截至 2026-12-15T20:56:41+08:00，A 未抓到任何报文（浏览器桥不可用，待用户接手，见 `_coord\A-observer-ready.md`）。本文件只定义数据到手后的分析步骤与判定标准，不是分析结果。禁止把本文件内容当成已证实的协议事实。

## 候选假设（待验证）

来源：本仓库 `native\crates\atk-protocol\src\rgb_stream.rs`（其注释称来自 ATK HUB 3.x 驱动编码，未在本板验证）：

```
byte 0   0x20      顶层命令（COMMAND_LIGHT_BUFFER）
byte 1   mode      0=整板, 1=流式帧
byte 2   row       起始矩阵行
byte 3   col       起始矩阵列
byte 4   count     后续 LED 数
byte 5.. R,G,B     count*3 字节，row-major
```

384 字节 payload → (384-5)/3 = 126 LED（63 键 × 2，与假设映射一致）。
注意区分：**channel 0x20（0x03 0x96 0x20 …）是高级按键，不是灯光**；这里说的是顶层命令字节 0x20，两个命令空间不同。

## 数据到手后的分析步骤

输入：`raw\atk-hub-capture-*.jsonl`（observer.js 导出，每行一条记录：dir/reportId/byteLength/cmdByte/data/hex/tMs/wallIso；meta 行含 mark 打点）。

1. **完整性检查**：记录数、时间范围、mark 打点齐全；确认 out 记录非零（若全零说明 HUB 不走 WebHID，分析终止并上报）。
2. **report id 与长度**：统计 out 的 (reportId, byteLength) 分布。预期 reportId=0、payload 384；若出现 385 且 data[0]=0x00，则真实命令在 data[1]，两种口径都算。
3. **顶层命令判定**：按 mark 分段（进入音乐律动 / 播放中 / 停止 / 退出恢复），列出每段 out 的 cmdByte 直方图。
   - 播放期间连续帧的 cmdByte 是否 = 0x20？
   - 若不是 0x20，如实记录实际命令字节，候选假设判为未证实/证伪。
4. **头部结构核对**（对每条候选全帧）：
   - byte1(mode)、byte2(row)、byte3(col)、byte4(count) 的实际取值；
   - count 与 (byteLength-5)/3 的关系；count 是否 126（或 63、75 等其他值——驱动注释提过 75 点/包）；
   - RGB 是否从 byte5 开始、count*3 之后是否零填充；
   - 相邻帧同位置 RGB 是否随音乐变化（取播放段前/中/后各一帧对比）。
5. **频率**：播放段 out 帧间隔（tMs 差）分布 → 帧率（预期几十 Hz 量级；8000Hz 是键回报率，不是灯帧率）。
6. **初始化/退出序列**：进入实时模式时 mark 之后的首批 out（可能有 0x03 0x96 <channel> 类设置命令）；停止/退出时是否回写整板 effect（对照基线 effect=14/brightness=50/color=FF0000/speed=127）。
7. **命令空间对照**：静态改色段是否走 `03 96 4B [key,r,g,b]`（单键）/ `07/08`（背光块）/ `03 96 53`（区域），与全帧命令区分。
8. **LED 映射线索**：若抓到整板静态单色帧，结合 B 的单键校准（key0=#000000, key1/2=#ff0000 基线）推断 index→键位；vertical-dual upper=2i/lower=2i+1 仍是假设，需对板校准，不得凭帧数据直接断言映射。
9. **回复核对**：in 记录是否 echo 命令字节（协议事实：回复 echo 命令；0x02/0x03 还 echo byte1）。

## 判定标准

- **0x20 证实**：播放段存在连续 out 帧，cmdByte=0x20（或 385 口径下 data[1]=0x20），头部 count/RGB 布局自洽，且 RGB 随时间变化。记录帧数、帧率、count、偏移作为证据。
- **0x20 证伪**：连续帧命令字节是别的值 → 如实记录实际协议，更新 rgb_stream.rs 的假设状态（由主对话决定改动，A 不改代码）。
- **无数据**：保持 PLAN 状态，不写任何"已证实"结论。

## 产出

分析结果写 `_coord\A-hub-capture\analysis.md`：每条结论附 jsonl 行号/seq 与原始 hex 摘录；区分「实测」与「推断」。