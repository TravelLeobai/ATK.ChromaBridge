# 实机验证清单

键盘到手后按顺序做。**每一步只在上一步通过后才继续**，并把结果填在「结果」列。
任何一步出现与预期不符的值，停下来记录，不要跳到下一步。

开始前：

```powershell
./scripts/build.ps1 -Release
atkbridge devices
```

`devices` 如果显示 `none matched`，先确认：键盘已插、ATK HUB 已退出（它可能占着配置集合）、
不是 2.4G 模式（该型号只有有线）。

---

## 阶段 1：识别（只读，安全）

| # | 动作 | 期望 | 结果 |
| --- | --- | --- | --- |
| 1.1 | `atkbridge devices --json` | 出现一条 `vendorId: 0x373b`、`usagePage: 0xff60`、`usage: 0x61` 的记录 | |
| 1.2 | 记下该记录的 `productId` | **这是 FUZZY63 V2 的真实 PID**，填进 `assets/devices/velota-fuzzy63-v2.json` 的 `transport.productIds`，并把 `productIdEvidence` 改为 `measured` | |
| 1.3 | 记下 `product` / `manufacturer` 字符串 | 用于确认产品字符串匹配规则是否需要调整 | |
| 1.4 | `atkbridge hid-descriptor` | 报表描述符里能解析出 `usage page ff60 usage 0061` 的顶层集合；`out` 长度应为 32（或 33，若带 report id 前缀） | |
| 1.5 | `atkbridge inspect` | 协议版本、固件版本能读出来；行程范围约 0.1–3.2 mm，步进 0.001 | |
| 1.6 | 对照 ATK HUB 显示的固件版本 | 与 1.5 读到的一致 | |

**1.4 若 out 长度不是 32/33**：`atk-hid` 里的 `report_id_prefix` 判定需要改，先记录实际值。

**1.5 若行程/死区读回全 0**：说明该固件在这个通道上不返回数据（上游在 MAD68 HE 1.06 上见过同样的行为）。
这不算失败，记下来，界面上会显示为「未读到」。

---

## 阶段 2：写入（需要 `--allow-write`）

先做一次**基线备份**，否则改坏了没有对照：

```powershell
atkbridge inspect --json > baseline-before-write.json
```

| # | 动作 | 期望 | 结果 |
| --- | --- | --- | --- |
| 2.1 | `atkbridge light 0 ff0000 --allow-write` | 某颗 LED 变红。**记下是哪一颗**（这一步同时在验证 LED 索引语义） | |
| 2.2 | `atkbridge light 1 00ff00 --allow-write` | 与 2.1 相邻位置变绿 | |
| 2.3 | 依次试 0–125，记录「LED 索引 → 物理位置」 | 得到完整的 LED 顺序表 | |
| 2.4 | 观察每个键是上灯先变还是下灯先变 | 确定 `ledUpper/ledLower` 的实际对应关系 | |
| 2.5 | 拔插键盘，看灯是否恢复原样 | 若是 → 写的是 RAM（`persistent: false` 正确）；若否 → **写进了 Flash**，立即停止高频写入 | |
| 2.6 | 把 2.3/2.4 的结果改到 `assets/devices/velota-fuzzy63-v2.json` 的 `ledUpper`/`ledLower` 与 `keys` 顺序，并把 `lighting.evidence` 改为 `measured` | — | |

**2.5 若结论是「写进 Flash」**：`maxUpdateRateHz` 必须保持很低，并在
`lighting.requiresExplicitSave` / 注释里写明，禁止把每帧写满。

---

## 阶段 3：速率（决定能不能做实时）

```powershell
atkbridge benchmark --mock          # 模拟器基线，仅作对照
```

然后写一个真实测量（需要一个临时脚本或直接改 `benchmark` 支持 `--hardware`）：

| # | 动作 | 期望 | 结果 |
| --- | --- | --- | --- |
| 3.1 | 连发 100 个 `light` 命令，量总耗时 | 得到单报文真实往返时间 `t_report` | |
| 3.2 | 计算上限：`1000 / t_report` = 每秒可写报文数 | 决定每帧预算与上限帧率 | |
| 3.3 | 用 3.2 的结论设置 `lighting.write_budget` | 界面「LED writes per frame」的提示会给出对应帧率 | |
| 3.4 | 检查键盘输入是否受干扰（打字、磁轴触发是否正常） | 无卡顿、无丢键 | |

**3.4 若出现输入干扰**：说明配置端点与键盘端点共享带宽，必须下调预算或改用更高帧率更低预算的组合。

---

## 阶段 4：矩阵与键位

| # | 动作 | 期望 | 结果 |
| --- | --- | --- | --- |
| 4.1 | 在设备页做逐键校准（按下某个键，记录它报告的 `row, col`） | 得到 63 个键的真实矩阵坐标 | |
| 4.2 | 把结果填进设备定义，`identity.matrixEvidence` 改为 `measured` | 布局图与实物一致 | |
| 4.3 | 对照实物检查按键数量是否为 63 | 若是 64 或 62，修正 `keys` 数组 | |

---

## 阶段 5：真实灯效

| # | 动作 | 期望 | 结果 |
| --- | --- | --- | --- |
| 5.1 | 后台 + 界面启动，源选「测试图案」 | 键盘跟随动画；预览与实物同步 | |
| 5.2 | 源选「Razer Chroma」 | 键盘跟随 Chroma 共享内存中的颜色 | |
| 5.3 | 对比雷蛇设备与本键盘的观感 | 颜色接近；位置映射是近似的（Razer 6×22 网格有空洞） | |
| 5.4 | 「Release to the board」 | 恢复连接时读到的灯效块；若不恢复，记录实际行为 | |
| 5.5 | 拔插键盘 | 后台自动重连并恢复输出 | |
| 5.6 | 关闭界面窗口 | 托盘仍在，灯效继续 | |

---

## 阶段 6：雷蛇侧（需要授权后才能做）

| # | 动作 | 期望 | 结果 |
| --- | --- | --- | --- |
| 6.1 | 向雷蛇申请 AppID（<https://developer.razer.com/contact/>） | 拿到 GUID | |
| 6.2 | 在设置里填入 AppID | `atkbridge chroma` 的 `Can read ChromaLink` 变为 true | |
| 6.3 | 开启雷蛇 Ambient Awareness | 五区颜色随屏幕变化；本键盘跟随 | |
| 6.4 | 记录该模式与「本地屏幕采样」的观感差异 | 五区只有 5 个色块，位置分辨率远低于本地采样 | |

**没有 AppID 时不要跳过这一节去做别的**：本地屏幕采样模式（源选「屏幕感应」）
是已经实现的替代方案，观感接近但不是 Chroma 输出，界面上也是这么标的。

---

## 已知的、不需要验证的结论

- 全亮 126 颗 LED 每帧 = 126 个报文，60 FPS 需要 7560 报文/秒，配置端点给不了。
  这是协议设计，不是实现缺陷。
- 没有找到任何「实时 RGB 流」命令。协议里只有逐键灯效与整块灯效配置。
  在实机上仍未排除，但**不要用高频循环写普通灯效配置来模拟**——那会磨损 Flash。

---

## 记录模板

```json
{
  "date": "YYYY-MM-DD",
  "firmware": "",
  "productId": "0x",
  "productString": "",
  "reportLengthOut": 0,
  "reportRoundTripMs": 0.0,
  "ledWriteRateMax": 0,
  "persistent": false,
  "ledOrder": [],
  "matrix": [],
  "notes": ""
}
```
