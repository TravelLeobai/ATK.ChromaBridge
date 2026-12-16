# 描述符对照：ATK 虚拟 LampArray vs 微软官方参考

日期：2026-12-15。C 线。目的：排查 `LampArray.FromIdAsync` 挂起是否由 HID 报告
描述符不合规引起。结论先行：**描述符与微软参考一致，报告类型/布局/尺寸都对得上；
"更新报告应为 Output 而非 Feature" 的假设被证伪。** 挂起原因在别处（见 §4）。

## 1. 参考来源（已知能在 Windows Dynamic Lighting 下工作的真实设备）

- 微软官方固件样例 [microsoft/RP2040MacropadHidSample](https://github.com/microsoft/RP2040MacropadHidSample)
  （Adafruit Macropad，README 明确"Settings > Personalization > Dynamic Lighting
  里能看到设备"）。它的描述符来自 TinyUSB 宏 `TUD_HID_REPORT_DESC_LIGHTING`。
- 宏源码已下载存档：[ref/tinyusb-hid_device.h](ref/tinyusb-hid_device.h)（38284 字节，
  raw.githubusercontent.com/hathach/tinyusb/master/src/class/hid/hid_device.h，L477–638）。
- 报告结构体：[LampArrayHidStructs.h](https://github.com/microsoft/RP2040MacropadHidSample/blob/main/src/Lighting/LampArrayHidStructs.h)。
- 规格：USB-IF [Lighting & Illumination Page (hutrr84)](https://www.usb.org/sites/default/files/hutrr84_-_lighting_and_illumination_page.pdf)。

## 2. 关键事实：微软参考的六个报告全是 FEATURE，没有 Output/Input

`TUD_HID_REPORT_DESC_LIGHTING` 里：

| 报告 | 用法 | 主项类型 |
|---|---|---|
| 1 LampArrayAttributes | LampCount + 5×32bit | `HID_FEATURE (CONSTANT\|VARIABLE\|ABSOLUTE)` |
| 2 LampAttributesRequest | LampId u16 | `HID_FEATURE (DATA\|…)` |
| 3 LampAttributesResponse | 见下 | `HID_FEATURE (DATA\|…)` |
| 4 LampMultiUpdate | count+flags, ids[8], channels[32] | `HID_FEATURE (DATA\|…)` |
| 5 LampRangeUpdate | flags,start,end,rgba | `HID_FEATURE (DATA\|…)` |
| 6 LampArrayControl | autonomousMode | `HID_FEATURE (DATA\|…)` |

**所以 Windows 的 LampArray 栈走的是 GET_FEATURE / SET_FEATURE，不是
SET_OUTPUT_REPORT。** 本项目 `VhfBridge.c` 把 4/5/6 当 SetFeature 处理是对的。
（vhf.sys 要求至少一个 Output 报告，否则 0xC00000B9 拒绝 —— 这就是 descriptor.rs
额外挂一个 Vendor 0xFF00 Output TLC（report 7，Col02）的原因，属 VHF 特有，合理。）

## 3. 逐报告对照（ATK 生成头 vs 微软参考）

ATK 侧：[descriptor/AtkLampArrayReportDescriptor.h](../../drivers/ATK.VirtualLampArray/descriptor/AtkLampArrayReportDescriptor.h)
（pad 530 / nopad 524 字节），由 [descriptor.rs](../../native/crates/lamparray/src/descriptor.rs) 生成；
wire 填充在 [AtkLampProtocol.c](../../drivers/ATK.VirtualLampArray/driver/AtkLampProtocol.c)；
Rust 编解码在 [protocol.rs](../../native/crates/lamparray/src/protocol.rs)。

| 项 | 微软参考 | ATK | 一致? |
|---|---|---|---|
| report1 LampCount | u16 | u16 @1 | ✓ |
| report1 W/H/D | 3×u32 | u32 @3/7/11 | ✓ |
| report1 Kind | **u32** | u32 @15 | ✓ |
| report1 MinUpdateInterval | u32 | u32 @19 | ✓ |
| report1 payload | 22 字节（无 pad） | nopad 22 / pad 23 | ✓(nopad) |
| report1 主项 | FEATURE **CONSTANT** | FEATURE **DATA** | △ 见下 |
| report3 字段序 | id,X,Y,Z,Latency,Purposes,R,G,B,I,Prog,Bind | 同 | ✓ |
| report3 payload | 28（+ID=29） | 28（+ID=29） | ✓ |
| report4 槽位 | **8** | 8（MULTI_UPDATE_SLOTS=8） | ✓ |
| report4 布局 | **grouped**：ids[8] 后 channels[32] | grouped（protocol.rs L145） | ✓ |
| report4 尺寸 | 50 payload（+ID=51） | 51 | ✓ |
| report5 | flags,start,end,r,g,b,i = 9 payload | 同（NEEDED=10 含 ID） | ✓ |
| report6 | autonomousMode 1 payload | 同 | ✓ |

- **FeatureLen=51 的来源**：HIDP_CAPS.FeatureReportByteLength = 所有 feature 报告
  的最大值 = report4 的 51 字节。与 VM 实测 m2-hidcaps `FeatureLen=51` 完全吻合，
  证明部署的描述符就是这一版。
- **唯一实质差异**：report1 微软用 `CONSTANT`（主机只读），ATK 用 `DATA`（可写）。
  这不影响主机读取属性，几乎不可能导致 FromIdAsync 挂起；列为低优先级 cosmetic。
- **pad 变体**：ATK 驱动默认 PAD（report1 多 1 字节 phantom pad）。微软无 pad。
  descriptor.rs 的 `attributes_padding()` 现在返回 0（即 Rust 侧已 nopad），但
  生成头默认仍 PAD、C 驱动 `ATK_LAMPARRAY_DESCRIPTOR_VARIANT` 默认 PAD —— 存在
  一处"Rust 已 nopad / C 仍 pad"的轻微不同步。多 1 字节对主机解析前 22 字节无碍，
  但建议统一到 nopad 以与参考完全一致。

## 4. 结论与下一步

1. **描述符合规**（与能工作的微软参考逐字段一致）。FromIdAsync 挂起**不是**
   描述符布局/报告类型问题。此前"更新报告应为 Output"的猜测**排除**。
2. wire（C）与 protocol（Rust）也都已对齐 MS 布局（kind u32、report3=29、
   multi=8 槽 grouped、range NEEDED=10）。**descriptor/README.md 已过时**：
   它仍写 kind=1 字节、report3=23、multi=32 槽 interleaved、"三处 discrepancy"，
   与现码不符 —— 那些 discrepancy 已在代码里修掉，README 没更新。读 README 会被误导。
3. 挂起嫌疑转向（待 VM 探针 + 声明式检查回答）：
   - VHF 子设备的 PnP/设备接口属性、ContainerId 是否被 Windows.Devices.Lights 认可；
   - guest build 26300 的 WDL 运行组件（ActivatableClassId / 服务 / CBS 包）是否齐全；
   - Windows.Devices.Lights.dll 内部 SleepEx 轮询在等什么（cdb-hang2.txt：
     1200×250ms≈300s，期间 GET_DIAGNOSTICS 全零 = 请求根本没到驱动）。
4. 低优先级整改（不阻塞，记录在案）：report1 改 CONSTANT；统一 nopad；
   刷新 descriptor/README.md 到现码。这些属 native/ 与 driver/，改动需走 B 线/
   相应 owner，C 线只报告不擅自改。

## 5. 证据
- [ref/tinyusb-hid_device.h](ref/tinyusb-hid_device.h) L477–638（宏全文）。
- 生成头、descriptor.rs、AtkLampProtocol.c、protocol.rs 行号见上表。
- VM 实测 FeatureLen=51：D:\lab\m2-hidcaps.txt（前序会话）。