# P2 原有键盘功能保留 2026-12-17

依据 `native/crates/atk-protocol/src/velota.rs` 的 `velota_reports(frame, caps_lock)`、`native/crates/atkbridge-cli/src/velota.rs` 的 `velota-test live` 与 4 次客机实测。

## Caps Lock 红灯

- `velota_reports` 里 `(28, 0) if caps_lock => [255, 0, 0]`：逻辑键 28 的上平面灯位固定纯红。
- `caps_lock` 来自每次循环的 `caps()`：`GetKeyState(VK_CAPITAL) & 1`，所以 Caps Lock 关闭后的下一帧该位置回到 `frame[28]`（Chroma 过来的颜色）。
- 4 次写入第 4 次 `capsLock=true`（4 个采样全是 true），用户目视确认红灯保持；其余 3 次 `capsLock=false`。

## 其它灯位

- 保留/熄灭位：`(41, 13) | (54, 3..=5) | (54, 7..=9) => [0, 0, 0]`（键盘自带指示区）；`(54, 6)` / `(54, 10..=14)` 走映射。
- 每帧 125 + 15 两包（`ColorFrame::stream`，第二包 `row = 9`），即 0x20 模式 1；不写 0x4B，不发设置类 IOCTL。

## 停发后的恢复

- 结束时**不再发「恢复色」**（2.20 固件静默后自动释放 overlay，再发颜色反而会叠第二层）：`restore: "firmware-timeout"`。
- 停发后 sleep 1.8 秒，再用 `snapshot()` 对比写入前基线：`effect == 2`、`color == 0xBA59FF`、`brightness == 18`、`speed == 127`、两路指示灯 `0xFF0000`，输出 `settingsUnchanged: true`，不一致则报错 `settings changed or unavailable`。
- 4 次运行全部 `settingsUnchanged` 通过（`same` 判断在 `velota.rs` 里）。

## 不改键盘配置 / 不长期写入

- writer 只发颜色报告 `write_color_report`，不碰键位、触发行程、固件、持久化配置。
- engine 的 WriteGate 未放开（宿主/客机日志仍是 `lighting output is disabled reason=the device identity has not been confirmed`）；`velota-test live` 单次运行、`--hold-ms` clamp 100..5000、必须 `--require-real --allow-write`，需要用户在场时使用。
- 未开启开机自动写入 / 长期前台同步。

## 未做

- 没有在「签名驱动 + 本机 LampArray 源」的正式路径下重跑 P2（要等 P4；现在验证的是 `velota-test live` 短时写入路径）。
- 写穿器与 LampArray 源之间的 Caps 状态传递在 host 引擎里还没有专门测试（Caps 由 writer 自己读 `GetKeyState`）。
