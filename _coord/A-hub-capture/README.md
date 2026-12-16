# A-hub-capture — Agent A 产出目录

状态（2026-12-15T20:56:41+08:00）：**READY / NEEDS USER，未捕获任何报文。**
子 agent A 无浏览器桥（扩展未连接），WebHID 授权需用户手势 → 按 BRIEF 走交接。

## 目录内容

| 文件 | 说明 |
|---|---|
| `observer.js` | WebHID 被动观察脚本（只观察，零主动写设备）。注入方法与捕获流程见 `..\A-observer-ready.md` |
| `analysis-PLAN.md` | 数据到手后的分析计划与 0x20 判定标准（**不是结果**） |
| `raw\` | 原始报文 jsonl/json 落盘处（当前为空，等用户导出后放入） |
| `analysis.md` | 尚未创建——抓到数据并分析后才会出现 |

## 相关标记（_coord\ 根）

- `A-observer-ready.md`：给用户的详细接手步骤（注入→授权→音乐律动捕获→导出→断开→写标记）。
- `A-needs-user.done`：已写。B 见此标记不得抢写设备。
- `A-firstbatch.done`：**未写**（没抓到首批，绝不伪造）。用户完成捕获并断开 HUB 后由接手者写。

## 安全边界

观察脚本 wrapper 只记录并透传站点自己的调用；A 全程未向设备发送任何报文。禁固件/未知命令/改键map；G:\ 严禁访问；不冒充雷蛇、不改 Devices.xml。