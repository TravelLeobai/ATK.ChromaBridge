# C 线诊断：宿主 LampArray 状态（2026-12-15 21:00）

## 宿主实测（atkbridge lamparray）
- `lamparray list`：No LampArray devices were found.
  AQS: InterfaceClassGuid={4D1E55B2-F16F-11CF-88CB-001111000030} AND InterfaceEnabled=True AND Hid.UsagePage=89 AND Hid.UsageId=1
- `lamparray status`：0 total, 0 Keyboard; ROOT\ATKChromaLampArray not found.

## 结论
宿主无虚拟 LampArray 设备——预期。驱动包 M1 已完成（drivers/ATK.VirtualLampArray/package/，InfVerif/Inf2Cat clean），
但 M2（驱动加载+Windows 识别）卡在签名：宿主未加载驱动，且未经用户授权不得改宿主 HVCI/Secure Boot/BCD/测试签名。
M2/M3 的实际验证应在 VM ATKLampLab25H2（guest build 26300，PowerShell Direct User/Passw0rd!）里做。

## 下一步
查 VM 状态 + guest 内驱动/LampArray 状态（需提权）。