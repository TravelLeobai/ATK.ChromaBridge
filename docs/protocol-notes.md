# 协议笔记

这份文件只回答一个问题：**每一条实现依据是从哪来的，可信到什么程度。**

等级定义（与 `device-models` 的 `Evidence` 一致）：

| 等级 | 含义 |
| --- | --- |
| `measured` | 在这块板子上实测过 |
| `family-reference` | 同系列其它型号的实现，推测可沿用 |
| `vendor-bundle` | 从厂商网页驱动的压缩包里读出来的 |
| `assumed` | 我们自己定的建模选择，没有外部依据 |

---

## 1. ATK 键盘：两代协议，不要混

| | 现代（本项目的目标） | 旧版 |
| --- | --- | --- |
| 集合 | usage page `0xFF60` / usage `0x61`（与 VIA 相同的 raw-HID 集合） | usage page `0xFF01` |
| 帧长 | 32 字节，report id 0，零填充 | 64 字节，report id 0 |
| 帧格式 | `[cmd, payload…]` | `[cmd, len, selector/data…]`，回复的 byte 2 是 resultCode |
| 校验和 | 无 | 无（feature report 超时） |
| 厂商 ID | `0x373B`（ATK / EDGE / RS / Velota / MADLIONS 共用） | Holtek `0x1A81`（ATK68 等） |
| 依据 | OpenMouse `keyboard-protocol` 的 `atk` 编解码，逐字节对照 OpenATK 网页驱动的请求帧 | `bsdrop/atk68` 的 `PROTOCOL.md`（固件 1.25 实测） |

**本项目只实现现代协议。** FUZZY63 V2 属于现代这一代（与 `VELOTA FUZZY 63`
同系列，后者在上游目录里是 `0x12A6`，矩阵 5×15）。旧协议仅作对照，避免误用。

参考：<https://github.com/OpenMouse-Project/keyboard-protocol>（MIT）、
<https://github.com/bsdrop/atk68>（MIT）。

### 事务匹配

帧里没有事务 ID。回复靠回显字节匹配：

- 所有命令：byte 0 回显；
- `0x02` / `0x03`（get/setKeyboardValue）：byte 1 也回显；
- 当 byte 1 是自定义标记 `0x96` 时：byte 2（通道）也回显。

因此必须串行化请求。`atk-protocol::reply_matches` 就是这个规则，有测试覆盖。

### 命令与通道（本项目实现的子集）

| 命令 | 用途 | 等级 |
| --- | --- | --- |
| `0x01` | 协议版本（大端 u16） | measured（上游在 MAD68 HE 上读过） |
| `0x02` / `0x03` | get / set 键盘值 | measured（读）、vendor-bundle（写） |
| `0x07` / `0x08` | 背光灯效块（通道 `0x41`） | vendor-bundle |
| `0x12` | 读键位表（偏移 u16、长度 ≤28） | measured |

| 通道 | 用途 | 等级 |
| --- | --- | --- |
| `0x24` | 行程上下限 | measured |
| `0x0B` | 死区 | measured |
| `0x11` | 特性块（RGB 区域、WASD 交换、Mac 模式、Win 锁、NKRO） | measured |
| `0x46` | 轮询率（0=8k, 1=4k, 2=2k, 3=1k） | vendor-bundle |
| `0x4B` | **逐键灯效 `[key, r, g, b]`** | vendor-bundle |
| `0x41` | 背光灯效块 | vendor-bundle |
| `0x53` | 装饰灯区（logo 240 / side 241 / front 242 / button 243） | vendor-bundle，固件 ≥2.1 |
| `0x03` / `0x07` | 逐键触发点 / 逐键 RT | family-reference（写一律被策略拒绝） |

### 为什么不存在「实时 RGB 流」

翻遍协议能拿到的只有：

1. 逐键灯效 `0x4B`，一个报文一颗 LED；
2. 整块灯效配置 `0x41`（效果 id + 颜色 + 亮度）；
3. 装饰灯区 `0x53`。

没有「上传一整帧」或「进入流模式」的命令。所以：

> 126 颗 LED × 每颗一个报文 = 一帧 126 个报文。以 60 FPS 输出需要 7560 报文/秒。

这是 `lighting-engine::Scheduler` 自适应降帧、`write_budget` 差分预算存在的
**唯一原因**，不是可选的优化。

### 安全门控

`atk-protocol::SafetyPolicy` 默认只允许 `WriteIntent::Lighting`：

- 触发点 / RT / 死区 / DKS → `KeyFeel`，拒绝；
- 键位映射 / 高级键 / 特性块 → `KeyMapping`，拒绝；
- 轮询率 / 重启 → `PollingRate`，拒绝（会重新枚举 USB，句柄失效）；
- Flash 与 bootloader → 从不连接。

另有一道基于证据等级的闸门：`FamilyInference` / `Unverified` 的通道即使
`allow_unverified_writes` 打开也需要显式配置。测试覆盖了这两道闸门。

---

## 2. FUZZY63 V2 的未知项

| 参数 | 现状 | 怎么确认 |
| --- | --- | --- |
| USB 产品 ID | **未知**。上游 108 个已编目 ID 里没有 FUZZY 63 V2（只有 `FUZZY 63` `0x12A6` 与 `FUZZY 60 V2` `0x125D`/`0x1267`） | `atkbridge devices --json` |
| 矩阵 | 5×15（沿用 FUZZY 63 的编目值），`family-reference` | 逐键校准 |
| 按键数 | 63（厂商公布的配列），键位坐标是建模选择 | 对照实物 |
| LED 数 | 126 = 63 × 2（厂商公布「上下双灯位」） | 逐颗点亮 |
| `ledUpper` / `ledLower` | 假设按 `2i` / `2i+1` 顺序分配，`assumed` | 逐颗点亮 |
| 逐键写入的 `key` 参数语义 | 假设是 LED 序号，`assumed` | `atkbridge light 0..125` |
| 灯效是否落盘 | 未知 | 写一次，拔插，看是否恢复 |

程序不会把这些当成已知：`atkbridge capabilities` 逐条打印证据等级，
`atkbridge validate` 统计 `assumed` 条目数，界面上未验证项直接列出来。

---

## 3. 雷蛇侧

### 3.1 能做什么

| 方向 | 机制 | 需要什么 |
| --- | --- | --- |
| 写 | `RzChromaSDK64.dll`（`__stdcall`，15 个导出） | 装了 SDK 且服务在跑 |
| 读 5 区 | `RzChromaBroadcastAPI64.dll` `Init(GUID)` + `RegisterEventNotification` | **雷蛇签发的 AppID**，白名单在 `broadcast.dat` |
| 读键盘矩阵 | Chroma 4.x 共享内存 `Global\{74164FAD-…}` | 无（同用户权限即可），但**未公开** |
| 读 Ambient 输出 | 只有通过 5 区那条路 | 同上，且只有 5 个色块 |

官方 SDK 里**没有**任何 `GetEffect` / `GetColors`。`QueryDevice` 只返回
`{DeviceType, Connected}`。所以「读回 Synapse 渲染的完整矩阵」没有受支持的接口。

### 3.2 共享内存布局（逆向）

键盘段 `74164FAD-E73C-4FA1-A9AA-70813315ED9C`：

```text
stride 0xB98, ring depth 10, record0 offset 8
每记录：effect @0x04, tick @0xB90, grid @0x4C (6×22 DWORD, 0x00BBGGRR)
```

本机实测：段打开成功（29688 字节），读到递增 tick 与真实颜色。
**这条路径读到的是「应用程序请求渲染」的帧，不是 Synapse 自己的合成结果**，
界面上是这样标的。

参考格式描述来自 RazerSdkReader 与 OpenSynapse 的公开笔记；OpenSynapse 是
AGPL-3.0，这里只参考格式说明，没有复制其代码。

#### 3.2.1 结构校验与失效降级（雷云版本韧性）

- **已知布局指纹**：`chroma4-keyboard-6x22-v1` = 29688 字节、stride `0xB98`、
  depth 10、record0 8、grid 6×22 @+0x4C、tick @+0xB90。`Probe`/诊断会输出
  `LayoutFingerprint`（布局 id、尺寸、head、保留头字、各偏移）；段尺寸不等于
  29688 即报告 `UnsupportedLayout`（疑似不同 Synapse/共享内存版本），不再按旧
  偏移硬读。
- **时间戳/序号**：任一槽 tick 超过 `0x7FFF_FFFF_FFFF_FFFF` 视为损坏
  （`ImplausibleTick`）；读色路径要求头部指向的 live 槽有帧（`NoFrameInLiveSlot`），
  且不得有其他槽 tick 比它更新（`HeaderTickMismatch`）。全零环在能力探测里是
  「可读但空闲」，在读色路径里是「无帧」而不是黑色。
- **ChromaSource 降级**：结构校验失败、颜色混淆（无 keystream）、矩阵形状不符、
  tick 回退都会把源标为 `available=false` 并带 `reason`；1 秒内保持上一有效帧，
  之后返回 `Unavailable`，engine 走 `Deferred` 停止写入，键盘保持最后画面。
  不切换到模拟源，也不发明 fallback 设置。

### 3.3 颜色打包

雷蛇用 `0x00BBGGRR`（低字节是 R）。`chroma-backend::RazerMatrix::to_rgb`
负责换成项目统一使用的 `0xRRGGBB`，有测试。

### 3.4 已知的加载限制

雷蛇会校验 DLL 签名与加载路径（`System32`、`SysWOW64`、
`Program Files\Razer Chroma SDK\bin` 等）。**把 DLL 拷到程序目录旁边不行**，
所以检测只在这些目录里找，不去尝试加载副本。

---

## 4. 屏幕采样

- 契约：`capture-backend::Sampler`，输入归一化矩形，输出每区平均色。
- 归一化是为了分辨率变化后不需要重新校准。
- 当前实现：模拟采样器（动画色场）+ 不可用采样器。
- GPU 路径（WGC + D3D11 compute）**尚未接上**：`windows-capture` 依赖
  `windows 0.62`，本仓库其余部分用 `0.101`，需要一层转换。这属于明确的
  未完成项，不是「已完成待优化」。
- 屏幕内容只在内存中处理：不落盘、不上传、不录制。

独立环境感应模式与雷蛇 Ambient Awareness 的思路一致（约 5 Hz、主色 + 对比色、
饱和度与亮度提升），但颜色由本地采样计算，**不是 Chroma Studio 的输出**。
