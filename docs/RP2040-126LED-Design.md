# RP2040-Zero 126 灯位独立控制：离线描述符与 `usb_lamp` 扩展设计

> 状态：离线设计稿（**不修改当前稳定版 63 灯位固件 `firmware/ATK.UsbLampArray`**）。

## 1. 目标与边界

- 保持当前稳定版 **63 灯位固件**（`VID_CAFE:PID_A763`，Feature 8 = `210` 字节，`ATK1`）作为默认免驱回退方案不变。
- 为未来可选的 **126 灯位独立控制实验固件**（顶灯 63 + 底灯 63 在 Windows 动态照明 / Razer Chroma Studio 中各自拥有独立灯位）定义：
  1. USB 标识与 HID LampArray 描述符策略；
  2. Custom HID Feature 8 扩展帧格式（向后兼容 `ATK1`）；
  3. Rust 端 `usb_lamp.rs` 自动识别与双平面解码路径；
  4. TinyUSB 缓冲区约束与离线验证方案。

---

## 2. USB 设备标识与共存策略

| 项目 | 稳定版（63 灯位，现网） | 实验版（126 灯位，规划） |
|---|---|---|
| VID : PID | `0xCAFE : 0xA763` | `0xCAFE : 0xA764`（独立 PID，避免污染既有 Chroma Profile） |
| 产品字符串 | `ATK Chroma USB Bridge` | `ATK Chroma USB Bridge 126` |
| 接口 0 | HID LampArray（63 灯） | HID LampArray（126 灯） |
| 接口 1 | Vendor `FF42:0001`（Feature 8，`210 B`） | Vendor `FF42:0001`（Feature 8，`399 B` 或双包 `210 B × 2`） |

使用独立 PID 后，Chroma Studio 会将其视为独立设备，用户可随时重刷回 63 灯位稳定版而不会破坏原有配置。

---

## 3. HID LampArray 126 灯位描述符设计

沿用标准 Microsoft LampArray Feature Report（Report 1–6）：

- **Report 1 (`LampArrayAttributesReport`)**：`LampCount = 126`，`LampArrayKind = 1`（Keyboard），保持与 63 灯位一致的包围盒宽度与高度、`MinUpdateInterval` 对齐 `~8333 us`（120 Hz）。
- **Report 2/3 (`LampAttributesRequest` / `Response`)**：
  - `LampId 0..62`：**顶灯平面**（对应按键 `k = 0..62` 的 `ledUpper`），空间坐标 `(x_k, y_k, z = 0)`，绑定对应 HID 按键用途码。
  - `LampId 63..125`：**底灯平面**（对应按键 `k = 0..62` 的 `ledLower`），空间坐标建议与顶灯在 Y 轴微偏移（例如 `+6 mm`）或 Z 轴分层（`z = +10 mm`），确保在 Chroma Studio 画布中顶灯与底灯不会完全重叠而无法单独框选。
  - 全部 126 颗灯保持 `IntensityLevelCount = 1`、`Red/Green/BlueLevelCount = 255`、`IsProgrammable = 1`。
- **Report 4 (`LampMultiUpdateReport`) / Report 5 (`RangeUpdate`) / Report 6 (`AutonomousMode`)**：结构不变，仅校验 `LampId < 126` 与 `LampCount <= 8`。

---

## 4. Custom HID Feature 8 协议扩展（`ATK2`）

### 4.1 现网 `tusb_config.h` 约束

当前 `firmware/ATK.UsbLampArray/tusb_config.h` 定义：

```c
#define CFG_TUD_ENDPOINT0_SIZE 64
#define CFG_TUD_HID 2
#define CFG_TUD_HID_EP_BUFSIZE 256
```

126 灯位单包快照长度为：

$$1\text{ (Report ID)} + 4\text{ (magic)} + 1\text{ (count)} + 1\text{ (valid)} + 1\text{ (auto)} + 1\text{ (reserved)} + 12\text{ (3×u32)} + 126 \times 3 = 399\text{ 字节}$$

由于 **`399 > 256`**，实验版固件提供两种可行实现：

- **方案 A（推荐）：单包 `ATK2`（399 字节）**
  - 将实验版 `tusb_config.h` 的 `CFG_TUD_HID_EP_BUFSIZE` 提升至 `512`。
  - 优点：一次 `HidD_GetFeature(8)` 原子读取完整 126 灯帧，无跨包撕裂风险；与现网 `ATK1` 布局完全同构。
- **方案 B（备选）：双包 `Feature 8`（上层 63）+ `Feature 9`（下层 63）**
  - 每包仍为 `210` 字节，无需扩大 `CFG_TUD_HID_EP_BUFSIZE`。
  - 缺点：需要两次控制传输并核对 `sequence` 一致性以防撕裂。

### 4.2 `ATK2` 单包字节布局（小端，共 399 字节）

| 偏移 | 长度 | 字段 | 值/说明 |
|---:|---:|---|---|
| 0 | 1 | `report_id` | `0x08` |
| 1 | 4 | `magic` | `b"ATK2"` |
| 5 | 1 | `lamp_count` | `126` |
| 6 | 1 | `frame_valid` | `0` 或 `1` |
| 7 | 1 | `autonomous` | `0` 或 `1` |
| 8 | 1 | `reserved` | `0` |
| 9 | 4 | `sequence` | `u32 LE` 提交序号 |
| 13 | 4 | `updates` | `u32 LE` 更新报告计数 |
| 17 | 4 | `rejected` | `u32 LE` 拒绝报告计数 |
| 21 | 189 | `upper_rgb` | 63 × RGB（顶灯 0..62） |
| 210 | 189 | `lower_rgb` | 63 × RGB（底灯 63..125） |

---

## 5. Rust `usb_lamp.rs` 扩展设计（向后兼容）

1. **枚举匹配**：
   - `connect()` 同时匹配 `(0xCAFE, 0xA763, 0xFF42, 1)`（63 灯 `ATK1`）和 `(0xCAFE, 0xA764, 0xFF42, 1)`（126 灯 `ATK2`），若同时插入多块仍报错退出。
2. **解码分发**：
   - 读出 `Feature 8` 后按长度与魔数分发：
     - `len == 210 && &b[..5] == b"\x08ATK1" && b[5] == 63`：与现网完全一致，`bands = Some(per_key.map(|c| (c, c)))`。
     - `len == 399 && &b[..5] == b"\x08ATK2" && b[5] == 126`：
       - `per_key` 取 `upper_rgb`（`b[21..210]`，63 颗）；
       - `lower` 取 `lower_rgb`（`b[210..399]`，63 颗）；
       - `bands = Some(upper.into_iter().zip(lower).collect())`。
3. **与双灯位映射衔接**：
   - 当用户选 **`上下分割（按键内）`** 或 **`上下跟随屏幕条带`**（`VerticalSplit` / `ScreenBands`）时，`Mapper::apply` 会直接把 `bands` 中的 `(upper, lower)` 分别写入 `led_upper`（平面 0）和 `led_lower`（平面 1）；
   - 当用户选 **`上下同色`**（`SameColor`）时，即使插入 126 灯固件也可一键退回同色显示；
   - `lower_gain`（底灯亮度系数）对两条路径均直接生效。

---

## 6. 风险与离线/实板验证清单

1. **Chroma Studio 画布呈现**：126 灯在 Y 轴微偏移后，需实测确认 Razer Studio 是否把上下两层识别为两排可独立刷色的灯点而非报错或重叠。
2. **USB 控制传输耗时**：`399 B` 为 `7` 个 64B FS 包，在 RP2040 上单次 `GetFeature` 仍远低于 `8 ms` 轮询周期。
3. **离线测试要求**：
   - C 端：在独立分支/目录跑通 126 灯 `lamp_test`（`LampId 0..125`、越界 `126` 拒绝、原子 `UpdateComplete`、`ATK2` 399B 打包）。
   - Rust 端：在 `usb_lamp.rs` 增加 `snapshot_contract_atk2_126` 单元测试（覆盖 `ATK2` 解码、坏魔数/错误灯数/自主模式拒绝、上/下平面独立色值不串扰）。
   - 保持 `firmware/ATK.UsbLampArray`（63 灯位稳定版）原封不动。
