# 驱动正式签名准备（P0 / P3）2026-12-17

基线 master `d8e77ad`（`chroma_access.rs` / `worker.rs` 的改动已提交为 `a027b2f`，无未提交文件）。

## P0 已完成

- **x64 Release 构建**：EWDK（`F:`）上以 `/p:Configuration=Release` 跑 `build-with-ewdk.cmd` 的等效副本，产出
  `drivers\ATK.VirtualLampArray\driver\bin\x64\Release\ATK.VirtualLampArray.sys`（28 672 B）。
  注意：vcxproj 自带的 Inf2Cat 在 Release 下因输出目录里多了一个只有 INF 的 `ATK.VirtualLampArray\` 子目录而报 22.9.1；把 INF+SYS 复制到干净目录后单独跑 Inf2Cat 即可通过。
- **Inf2Cat**：`_atkbuild\pkg-release` → `atk.virtuallamparray.cat`（1 216 B），"Catalog generation complete."
- **InfVerif**（`F:\...\Tools\10.0.26100.0\x64\infverif.exe /w`）：exit 0，无告警。
- **submission CAB**：`makecab` → `ATK.VirtualLampArray-submission.cab`（16 028 B），含 INF / SYS / CAT。
- **SHA256 清单**：`_atkbuild\pkg-release\SHA256SUMS.txt`

  | 文件 | SHA256 |
  |---|---|
  | ATK.VirtualLampArray.sys | 5043711824F400B86823053B77A60DB820CBF6E0B18745ACA18F345D4F85AA24 |
  | ATK.VirtualLampArray.inf | 7D4DFBB4A594324C2CD1EE0C18A029AD3915F32C1F0E8451167BB6EEDECA4D91 |
  | atk.virtuallamparray.cat | 183AEB4BB59AB6E9C656326D9C08F45E26F9A4AFB4B8228E894BF42B1346ED3C |
  | ATK.VirtualLampArray-submission.cab | 698A8228E552CE23477C653EBDEBBAE7CF4F5666CEB3BFAA253A073685840BDC |

- **可重复构建**：`scripts\Build-DriverRelease.ps1`（EWDK 构建 → 取 INF/SYS → Inf2Cat → InfVerif → makecab → SHA256SUMS）。
- **HVCI**：未在隔离环境实际开 HVCI 验证（待做）；现有代码用 VHF + KMDF，无动态代码，待开 VBS/HVCI 的客机验证一次。

## 微软签名提交与返回后的安装

1. 注册 Partner Center 的 Windows Hardware Developer 账号（需要 EV 代码签名证书/D-U-N-S）。
2. 新建驱动提交（attestation signing），上传 `ATK.VirtualLampArray-submission.cab`；填写设备信息（ROOT\ATKChromaLampArray，ATKChromaBridge class）。
3. 微软返回签署后的包（.sys/.cat 由微软重签）。
4. 回来后先验证：`signtool verify /pa /kp /v <sys|cat>`，确认 chain 到 Microsoft。
5. 宿主安装（须用户确认）：`pnputil /add-driver <inf> /install`，只针对 `ROOT\ATKChromaLampArray`；不动现有 Razer 设备与配置；不修改 HVCI / Secure Boot / testsigning。
6. 回滚：`pnputil /delete-driver oemXX.inf /uninstall`，移除 devnode，恢复原有设备与设置。
7. 禁止把客机 test-signed 包复制到宿主。

## P3 免自定义驱动的低成本方向（研究，未购买硬件）

- 目标：用一块 USB HID 设备顶部模拟 **HID LampArray（usage page 0x59）** 键盘，Windows 动态照明的 Razer provider 会把它当成普通灯阵设备控制；板子再用 vendor 接口把灯色转给真实 ATK 键盘（FF60:0061 的 0x20 模式 1，125+15 分包），无需内核驱动。
- 需要：RP2040（或同类）+ 双 USB 口（一个接 PC 作 LampArray，一个接键盘作 host）+ TinyUSB/LampArray 报告描述符。
- 关键风险：HID LampArray 描述符与属性报告（LampArrayAttributes、LampArrayControl feature report）必须规范；Windows 兼容性要试；63 灯 RGB 回读/转发的时延与 Caps Lock 红灯处理需复刻；不能冒充 Razer VID/PID。
- 交付建议：先出"描述符可行性 + 回读通道设计 + 硬件 BOM/成本 + 验证方案"文档，再决定是否买板。
