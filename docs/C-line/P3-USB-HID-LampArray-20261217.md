# P3 免自定义驱动方案：RP2040 USB HID LampArray 评估 2026-12-17

> 研究文档，未购买任何硬件。

## 想法

一块 USB 设备板（RP2040 类）接在 PC 与 ATK 键盘之间：

- **PC 侧**：枚举成标准 HID **LampArray**（usage page 0x59），Windows 动态照明的 Razer 后台把它当普通灯阵写颜色——不需要内核驱动，不碰签名，不冒充 Razer VID/PID。
- **键盘侧**：板子上另一个 USB host 口连 ATK 键盘，把 LampArray 收到的 63 灯颜色转成 FF60:0061 的 0x20 模式 1 帧（125 + 15 两包，row=9 收尾），Caps Lock 红灯逻辑同 `velota_reports`。

## 可行性要点

### 1. 描述符与 Windows 识别

- Windows 11 动态照明认的是 HID **LampArray**（usage page 0x59，LampArray usage 0x01），要求完整的 LampArray 报告集合：属性报告（LampArrayAttributesReport、LampAttributesRequestReport）、颜色报告（LampColorReport）、控制报告（LampArrayControlReport / AutonomyMode 等）。
- 现有 `drivers/ATK.VirtualLampArray/descriptor/AtkLampArrayReportDescriptor.h`（407 字节）就是这组报告集合的 VHF 版；**可复用比例约 70%**：属性表（63 灯 id/位置/尺寸/颜色能力）与报告字段定义可直接照搬，需要改的是 USB 接口级描述符（wire 上要 report id 前缀、feature/out 报告要走 HID class request）。
- 仍需与真实规范逐条核对（`lamparray` crate 的 TopologyKind 与 descriptor.rs 是 63/126 两份，桌面尺寸 0.315 x 0.13 之类属性要一致，避免 Windows 的 bounding box 校验失败）。

### 2. 63 灯 RGB 回读接口（PC → 板 → 键盘）

- 回读通道：板子从 PC 收到的是 HID feature/out 报告（颜色是 63 个 R,G,B 三元组）。RP2040 解析 → 组成 `velota_reports` 两包 → 通过 host 口 `SET_REPORT` 发键盘。
- 需要一份 63 灯回读结构：`struct LampArrayFrame { epoch: u32, seq: u32, rgb: [u8; 63*3] }`，带序号便于丢掉旧帧；板内双缓冲 + 节流（Chroma 30 Hz，实测 writer 65 ms 一帧 = ~15 Hz 足够）。
- 回读上限：HID 每包 64 字节（全速）→ 63×3 = 189 字节颜色，需要 4 个报告或一次 feature 读出；通道设计成「多包拼帧」即可。
- host 口实现：TinyUSB host 栈的 HID class，枚举键盘的 vendor 接口（usage FF60:0061），直接发 64 字节输出报告。

### 3. Caps Lock 红灯

- 板子当主机给键盘发颜色时，红灯要自己加（`(28,0) if caps_lock => [255,0,0]`）。
- 问题：RP2040 host 口能收到键盘的输入报告，但 Caps Lock 状态是 **PC 的 LED 输出报告**决定的，键盘自己不发。可选做法：板子自己再加一个 USB HID 键盘接口冒充键盘收 PC 的 LED 输出报告——会与真键盘冲突，不可取。
- 现实做法：PC 侧软件读 `GetKeyState(VK_CAPITAL)` 通过控制通道告诉板子；没有软件就牺牲 Caps 红灯（或读不到）。

### 4. 硬件需求

| 件 | 要求 | 参考 |
|---|---|---|
| MCU | RP2040（Pico 2 亦可） | — |
| USB 设备口 | 到 PC，HID LampArray + 控制通道 | 板上 USB |
| USB host 口 | 到 ATK 键盘（FF60:0061），需 HID host | Pico + USB host 扩展板 / 带 Type-A host 的板型 |
| 连接 | 键盘到板子，板子到 PC 两段 | 短 USB 线 ×2 |
| 成本 | ¥60~150 一块，未购买 | — |

## 风险

1. **规范符合度**：LampArray 报告集合写错 Windows 就不显示设备、也没有任何错误提示；需要先做描述符 lint（hid descriptor tool / USB 描述符打印）再上真机。
2. **兼容性**：只有 Windows 11 22H2+ 动态照明认 LampArray；Razer 后台是作为 LampArray 的 provider 写颜色，与虚拟驱动路线同一套语义，但板子自己的 attributes 必须过 Windows 校验。
3. **Caps Lock 红灯**：板子拿不到 PC 的 LED 状态，必须 PC 端配合（上面第 3 条）。
4. **时延/闪烁**：USB host 到键盘每帧 65 ms 一包，Chroma 30 Hz 更新下会丢帧，只能近似跟随。
5. **不可冒充**：不能用 Razer 的 VID/PID，不模拟 Razer 设备。
6. **长期维护**：USB HID 固件、Windows 更新兼容性、板子供电——自用可以接受，产品化仍不如签名驱动干净。

## 验证方案（不买硬件前先做）

1. 用 Windows HID 工具或 Python 解析现有 `AtkLampArrayReportDescriptor.h` 的 VHF 描述符，转成 USB HID 报告描述符草案，逐项对照 HID LampArray 规范（usage 0x59, LampArray=1, LampAttributesRequestReport, LampColorReport, LampControlReport, AutonomyMode）。
2. 在 VM 里用 QEMU 的 USB HID 透传或 WSL + usbip 试描述符，检查 Windows 动态照明是否出现该设备。
3. 写板端（RP2040，TinyUSB）：设备口 LampArray + host 口 HID host，先跑通「收颜色 → 发键盘」单帧，再测 15 Hz 连续。
4. 真机测试：接 PC → 打开 Razer Chroma → 看键盘颜色是否跟随；对照现在已通过的 `velota-test live`（同一 `velota_reports` 逻辑）。
5. Caps Lock：PC 端 GetKeyState 传状态对比，确认红灯逻辑与虚拟驱动路径一致。

## 结论

- 技术上可行，能把签名依赖整个绕开（自用方向），但要自己写固件 + 处理 Caps 状态通道，USB HID 描述符是本方案最大不确定点。
- 硬件未购买；先做描述符可行性 + 报告集合草案。
