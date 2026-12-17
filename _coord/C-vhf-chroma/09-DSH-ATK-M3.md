# DSH 交接｜ATK.ChromaBridge · M3 · 2026-12-17 15:41 实测版

**M3 虚拟灯阵往返通过。** WinRT → VHF → DriverFrame 三轮均为 63/63 灯 RGB 完全相同。此前的颜色失真已解决。已对存档重新运行 Test-M3Result.ps1，另比对每轮 result.json 的 expected 与 received，567 个通道值全部一致。本次复核使用原始记录，未再次部署。

## 实测依据

ATKLampLab25H2 的 User 控制台会话 1。原始 host.log 和 run-1 至 run-3 位于 D:\lab\intensity-runs3\AtkM3-9e71cb1a47224fdbb136aebd48271653。部署日志为 D:\lab\deploy-intensity.txt。

| 轮次 | 帧 | DIAG Seq | SetFeature | WriteReport |
|---|---|---|---|---|
| 1 | 6→7 | 142→150 | 78→86 | 0→0 |
| 2 | 9→10 | 152→160 | 88→96 | 0→0 |
| 3 | 12→13 | 162→170 | 98→106 | 0→0 |

每轮报告 ID 4、51 字节，epoch=1，rejected=0。原验收条款中的 WriteReport 增长仍未满足。建议把本路径的标准定为 SetFeature 增长、合法报告完成、无拒绝、同一 epoch 内新帧完整且逐灯精确相等。若要求 Output 路径，另立验证项，不把 Feature 结果计为 Output。

## 修复和接手位置

前台窗口和限时 WinRT 等待已实现。此前增强会话即使前台正确也超时，复测用客机控制台。旧驱动将 #500000 读成 #FF0000。C 和 Rust 已将 IntensityLevelCount 从 255 改为 1，强度 0 熄灭、非零保留 RGB。附混色、分批提交及范围更新测试。DSH 报告 Rust 测试通过，C++ 1197 项检查无失败。详见 $root\outputs\M3-intensity-fix-20261217.md。

~~~powershell
$root = 'C:\Users\黎翱白Leobai\Documents\Codex\2026-12-17\atk'
$src = "$root\work\atk"
$exe = "$src\native\target\release\atkbridge.exe"
Get-FileHash $exe -Algorithm SHA256
# 仅需再次实测时，在宿主管理员 PowerShell 执行，客机控制台须已登录并解锁
& "$src\scripts\Run-M3.ps1" -Binary $exe -LogRoot "$root\work\build\runs" -Runs 3
~~~

已核对实测 CLI 为 CBDE609EF8DDB768115943137C9FD212D205C9E2D99B8A4AC0583D4053E8DC26。旧路径 work\build\payload\atkbridge.exe 仍为 DBCB329A 版，勿混用。host.log 记录加载的驱动为 BA5A8D557DAED4018176ABBC612272C2654D7FE193732B2F2BC5A2CBDC3AEC89。客机旧驱动备份在 C:\atk-lab\loaded-before-intensity.sys。

## 待办

1. 确认上述 Feature 验收口径并归档三轮证据。保留完整亮度与混色回归图案。
2. 代码仍在 $src，未提交。DSH 主仓库 E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge 的 codex/m3-foreground-focus-loop 基线为 13bf53f31e0e2875d6d8b600202e873f8216edaa。两份补丁共 14 文件，在该基线已联合通过以下只读检查。待授权后再合入、复测或推送。不要在已有修改的 $src 重复应用。

~~~powershell
git -C 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge' apply --check "$root\outputs\ATK-M3.patch" "$root\outputs\ATK-M3-intensity.patch"
~~~

3. 后续单独验证 Synapse/Chroma 能否识别并接管虚拟灯阵，记录控制源与帧变化。实体 ATK 键盘写入仍未验证，保持 WriteGate。不要改宿主驱动、安全策略或 Razer 配置，不访问 G 盘。
