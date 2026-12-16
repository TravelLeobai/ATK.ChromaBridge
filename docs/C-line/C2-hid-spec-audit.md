# C2 — Vendor TLC 根因专项（收窄版）

2026-12-16。仅答：Vendor 0xFF00 Output TLC(report7/Col02，为规避 vhf.sys 拒 Feature-only 而加) 是否改变 WinRT LampArray 识别致 FromIdAsync 超时。描述符合规已由 06 号排除，全量 Usage 审计暂缓。

## 结论：否（强证据）。Vendor TLC 非挂起根因。

## 字节证据
descriptor.rs L415 `C0` 闭合 LampArray 集合后，L420-432 另起独立顶层集合：
`06 00 FF 09 01 A1 01 85 07 09 01 14 26 FF 00 75 08 95 01 91 02 C0`
=UsagePage Vendor0xFF00 / Usage1 / Application / ReportId7 / 1字节 Output(Data,Var,Abs)。
故描述符含两个顶层 Application 集合：Col01=0x59/Usage1 LampArray(六报告全 `B1 02` FEATURE，与微软 TinyUSB 参考逐字节一致)；Col02=0xFF00 Vendor。两者 usage page 不同，hidclass 按 `UP:0059_U:0001` / `UP:FF00_U:0001` 分别建 PDO，照明栈只匹配 0x59，Col02 被忽略，Col01 身份不变。

## 判别实证（互证 C3）
1. Col01 已正确解析为 LampArray：m2-hidcaps FeatureLen=51 / 62 caps；raw HidD_GetFeature(report1) 直达 VHF 回调(positive-control2 GetFeature=1)。HID 层识别正常。
2. 挂起时 GET_DIAGNOSTICS 全零=请求未到 HID；cdb 挂点=Windows.Devices.Lights.dll LampArrayDeviceManager「Retrying to find LampArray devices」SleepEx 轮询。挂点在 HID 之上的环境光服务/SIPC 层。
3. 若 Vendor TLC 改变识别，应见 Col01 不被认作 LampArray 或 raw feature 失败——与实证矛盾。

## 互证
支持 08 号假设：LampArrayDeviceManager 经 SIPC(com.microsoft.windows.lighting) 找环境光服务，VM 非交互登录→每用户 DevicesFlowUserSvc 未实例化→端点缺失→无限 retry。Vendor TLC 是 VHF 合理规避(vhf.sys 需≥1 Output)，无需为修挂起移除。

## 残留不确定(低)
无证据表明环境光服务要求单 TLC；真 HID 多 TLC 常见。终验交 C4(真 HID 去 Vendor 正对照)/C3(确认服务端点)。本审计只读，未跑活体。