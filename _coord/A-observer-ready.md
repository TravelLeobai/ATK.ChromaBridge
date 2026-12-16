# A-observer-ready — ATK HUB WebHID 抓包已就绪，待用户/主对话接手

状态时间：2026-12-15T20:56:41+08:00
状态：**READY — NEEDS USER**。子 agent A 无浏览器桥（`browser_list_tabs` / `browser_navigate` 均返回 "no browser extension is connected to the bridge"），且 WebHID 设备授权必须由真实用户手势在浏览器设备选择器里点击完成，自动化无法代点。按 BRIEF.md 第 52 行规则走本交接，**未硬试、未抓到任何报文、未向设备发任何命令**。

- 观察脚本：`_coord\A-hub-capture\observer.js`（只观察，绝不主动 sendReport/sendFeatureReport）
- 分析计划：`_coord\A-hub-capture\analysis-PLAN.md`（抓到数据后照此分析，尚无结果）
- 原始报文落盘位置：`_coord\A-hub-capture\raw\`（当前为空）
- 标记文件：`_coord\A-needs-user.done` 已写。**B 见到该标记不得抢写设备**，等主对话协调（BRIEF 第 52 行）。

---

## 0. 前置条件（设备隔离，务必遵守）

1. 真实键盘（ATK VELOTA FUZZY63 V2，VID 0x373B / PID 0x12A6）已插好。
2. **我们的 CLI / B 的写入进程此刻不得连接设备**；官方桌面版 HUB 客户端也不要同时开。固件无事务 id，两个控制器并发会交错报文（BRIEF 第 45-52 行）。
3. 浏览器用 **Chrome 或 Edge**（WebHID 仅 Chromium 系支持），页面必须是 https。
4. 全程只观察：不点 HUB 里的固件升级/DFU/恢复出厂类按钮；不改键map/磁轴/回报率；G:\（NAS）严禁访问；不冒充雷蛇、不动 Devices.xml。

## 1. 打开 HUB 并注入 observer.js（二选一）

网址：https://hub.atk.pro/ （备选 https://desktop.atkgear.com/）

### 方法 A：DevTools Console 手工注入（最简单）

1. 打开 https://hub.atk.pro/ ，**先不要点「连接设备」**。
2. F12 → Console。若控制台禁止粘贴，先输入 `allow pasting` 回车。
3. 打开 `_coord\A-hub-capture\observer.js`，**整段复制粘贴进 Console 回车**。
4. 看到 `[ATK-OBS] installed (OBSERVE-ONLY)...` 即成功。
5. 注意：Console 注入只活在本页面文档里。**页面一旦整页刷新/跳转到新文档，补丁就没了，要重粘**。HUB 若是 SPA 内部路由切换则不受影响。注入后再点连接，`requestDevice`/`open` 包装会自动挂上监听。
6. 若设备在注入前就已连接过：脚本会通过 `navigator.hid.getDevices()` 补挂 input 监听，之后的 sendReport 也都能记到；但注入前已发生的报文无法追回——所以尽量先注入再连接。

### 方法 B：Tampermonkey 用户脚本（页面刷新也不丢，推荐长时间抓）

新建脚本，粘贴以下外壳，把 `observer.js` 全文放进标注位置：

```javascript
// ==UserScript==
// @name         ATK HUB WebHID Observer (observe-only)
// @namespace    atk.chromabridge.agentA
// @version      1.0
// @match        https://hub.atk.pro/*
// @match        https://desktop.atkgear.com/*
// @run-at       document-start
// @grant        none
// ==/UserScript==

/* ↓↓↓ 这里粘贴 _coord\A-hub-capture\observer.js 的全文 ↓↓↓ */

/* ↑↑↑ observer.js 全文结束 ↑↑↑ */
```

`@run-at document-start` 保证补丁先于站点代码执行，站点后续任何 sendReport 都逃不掉。

## 2. 用户手势授权（只有用户能做的一步）

1. 点 HUB 页面的「连接设备 / Connect」按钮。
2. 浏览器弹出 WebHID 设备选择器 → 选 **Fuzzy / VELOTA 字样**的设备（VID 373B、PID 12A6；若有多个条目，选带 Fuzzy/VELOTA 产品名的那个）→ 点「连接」。
3. Console 应出现 `[ATK-OBS] attached to ...`。执行 `__ATK_OBS__.stats()` 确认 `meta`/`out` 开始计数。
4. **若连接后随便改个灯效，stats() 的 out 仍为 0**：说明该网页可能不走 WebHID（例如引导下载桌面客户端、或经本地服务桥接）。立即停手报告主对话，不要硬试；备选取证路线是 USBPcap/Wireshark USB 抓包（需用户另行授权，A 未执行）。

## 3. 捕获序列（重点：音乐律动 / 实时灯效）

每个界面操作前后在 Console 打点，把操作和报文时间轴对齐：

```javascript
__ATK_OBS__.mark('baseline-连接后静置')        // 静置 ~5s，记基线
// → 界面进入 灯效/Lighting 设置页
__ATK_OBS__.mark('进入灯效页')
// → 选择 音乐律动 (Music Rhythm) / 实时模式，应用
__ATK_OBS__.mark('进入音乐律动')
// → 播放一段音乐 30~60 秒（系统里放歌即可，让 HUB 取到音频）
__ATK_OBS__.mark('音乐播放中')
// → 停止播放，静置 5s
__ATK_OBS__.mark('音乐停止')
// → 退出音乐律动，恢复原灯效（原状态：effect=14 红色 亮度50 速度127）
__ATK_OBS__.mark('退出恢复原灯效')
__ATK_OBS__.stats()                            // 看 out 频率与 cmd 分布
```

要抓的关键证据：
- 进入实时模式的**初始化命令**（mark 之间最前面的几条 out）。
- 播放期间**连续报告**：找 `byteLength=384`（或 385 含前导 0）且 RGB 随音乐变化的帧——顶层 0x20 全帧候选的真实依据。`__ATK_OBS__.frames0x20()` 可直接筛 cmd=0x20 的 out。
- **停止 / 退出恢复**时发了什么（是否回写整板 effect 参数）。
- 顺手对照：切一个静态单色/单键改色，看走的是不是 `03 96 4B`（单键）或别的命令，用于区分命令空间。

## 4. 导出原始报文（关页之前必须做！）

```javascript
__ATK_OBS__.downloadJSONL()   // 首选：每行一条完整报文（含全量字节+时间戳）
__ATK_OBS__.downloadJSON()    // 备用：带 meta 的整包
__ATK_OBS__.allowClose = true // 已导出，允许关页
```

把下载到的 `atk-hub-capture-*.jsonl` / `.json` **移动**到：
`E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\raw\`

脚本有未导出保护：有记录且未导出时关页会弹确认，别直接丢弃。

## 5. 断开 HUB + 写首批标记（B 的放行信号）

1. 导出完成后**关闭 HUB 标签页**（释放 WebHID 设备句柄）；若页面有「断开连接」按钮先点它再关页。确认没有其他 HUB 窗口/桌面客户端还连着键盘。
2. 写标记文件 `E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-firstbatch.done`，模板：

```
timestamp: <ISO8601 当前时间>
firstbatch: _coord\A-hub-capture\raw\<导出的 jsonl 文件名>
records: <条数，见 stats().totalRecords>
disconnected: true — HUB 标签页已关闭，WebHID 设备已释放，本人确认此刻无 HUB 连接
note: B 可以接手写设备（仍须遵守 WriteGate 与用户授权范围）
```

3. 通知主对话/父 agent：首批已落盘、设备已释放。**只有这个标记写出后 B 才允许写**；本文件（A-needs-user）存在期间 B 一律等待。

## 6. 后续分析

数据落盘后由 A（或主对话指派）按 `_coord\A-hub-capture\analysis-PLAN.md` 分析：顶层命令是否 0x20、头部 mode/row/col/count、RGB 偏移、实际 LED 数、帧率，结论写进 `_coord\A-hub-capture\analysis.md`。

---
硬约束重申：观察脚本与整个捕获过程零主动写设备；禁固件/Flash/EEPROM/Bootloader/未知命令；禁改键map/磁轴/回报率；禁冒充雷蛇/改 Devices.xml/注入雷云；G:\ 严禁访问；不伪造任何捕获数据。