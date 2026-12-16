# B-line · Single-key restore transaction — READY (code only, NOT executed on hardware)

Date: 2026-12-15 · Engineer: B-line subagent · Binary: `native/target/release/atkbridge.exe` (rebuilt this round)

**本轮纯软件：未向真实键盘发送任何报文（读/写都没有）。** 所有运行证据来自
mock transport 单元测试与显式 `--simulator` 运行（该模式现在完全跳过 HID 枚举，
不打开任何 HID 句柄）。真机执行仍被两道闸挡着：用户授权 + `_coord/A-firstbatch.done`
（目前只有 `A-needs-user.done`，A 线首批未放行）。

---

## 1. 新命令：`key-restore`

```
atkbridge key-restore [key] [rrggbb] --allow-write
                      [--hold-ms N] [--state-file PATH]
                      [--require-real] [--simulator] [--json]
```

默认：key `0`，测试色 `000040`，hold `5000 ms`（硬上限 5 s，传更大也会被钳到 5000），
状态文件 `key-restore-state.json`（cwd）。真机执行建议：

```
atkbridge key-restore 0 000040 --allow-write --require-real --json \
  --state-file _coord/B-key-calibration/restore-state.json
```

### 事务步骤（`restore.rs::run_transaction`）

1. **重读** key 当前颜色（`02 96 4B [key]`）+ 整板灯效块（`08`，只读）。任一失败 → 中止，**不写**。
2. **先落盘再写**：原始颜色 + 整板灯效 + provenance 写入状态文件（tmp+rename 原子写）。落盘失败 → 中止，不写。
3. **写前身份复核**（`AtkSession::verify_target`）：对已打开的 HANDLE 重新取
   `HidD_GetAttributes`（VID/PID）+ `HidP_GetCaps`（usage page/usage/报告长度），
   与会话打开时的身份比对；不一致或取不到 → 拒绝写（fail closed）。
4. **一次**测试写：`03 96 4B [key, r, g, b]`（默认 `03 96 4B 00 00 00 40`）。
5. 回读比对 → `per_key_config_verified`。
6. hold ≤5 s，50 ms 切片检查取消标志；**Ctrl+C 触发恢复而不是杀进程**
   （`SetConsoleCtrlHandler` 返回 TRUE，进程活到恢复完成）。
7. **所有分支尽力恢复**：正常结束 / 用户取消 / 回读失败 / 任何错误，只要测试写
    attempted 过就再复核身份 → 写回第 1 步读到的原色（**一次**）→ 回读比对 →
   重读整板灯效块并与第 1 步比对（`board_effect_unchanged`）。
8. 结果追加进状态文件（`result` 字段）。

### 硬边界（构造上保证，测试断言）

- 整个事务**只有两笔写**，都是同一 key 的 `03 96 4B`；测试逐字节断言了这两帧。
- 绝不写 `0x07`（整板灯效）、其它 key、磁轴/keymap 通道。
- 断开导致恢复写不下去 → `restore_status="incomplete"`，人类可读输出
  `Restore: INCOMPLETE — 恢复未完成: <原因>`，退出码非零。**不会**假装恢复成功，
  **不会**切到模拟器。
- 寄存器证据与物理发光分开报告，恒为：
  ```
  Per-key color configuration: VERIFIED / NOT VERIFIED
  Physical LED illumination: NOT VERIFIED (requires human visual confirmation;
  the key0 -> physical-key mapping is not established)
  ```
  key0→Esc 仍是待标定的假设，不是结论。

退出码 0 仅当：写成功 + 回读一致 + 原色恢复并回读一致 + 整板灯效未变。
取消但恢复验证通过也算干净收尾（`cancelled=true`，exit 0）。

## 2. `--require-real` / 无静默回退（本轮主修）

| 场景 | 行为 |
|---|---|
| 写命令（`light`/`glow`/`key-restore`）无真机 | **报错 + exit 1**，绝不落模拟器（不需要 `--require-real` 也如此） |
| `--require-real` + 无设备/打开失败/identify 失败 | 报错 + exit 1（读命令也一样，含 `inspect`/`key-light`） |
| `--require-real --simulator` 同传 | 用法错误 exit 2 |
| `--simulator`（旧 `--mock` 为别名） | 显式模拟器；**完全跳过 HID 枚举**，零硬件接触 |
| `inspect` 默认无设备 | 保留旧的大声回退（输出明确标注 simulator），`--require-real` 可禁掉 |
| `glow` | 旧版**无条件**跑模拟器（第二个陷阱）已修：真机需显式存在，且真机 WriteGate 仍锁着 → `OutputDisabled` 如实报错；中途断开 → 停，不回退 |

选择逻辑是纯函数 `backend::select_backend`（无 I/O，全分支可单测）；
`backend::open_backend` 结构上不存在「真机打开失败 → 开模拟器」的路径。

运行期断开：`write_leds` 遇 `Disconnected`（唯一 fatal）即停，剩余 LED 保持 dirty；
`glow` 循环遇 `Deferred`/`OutputDisabled` 立即停并报错。会话对象不换、后端不切。

## 3. JSON provenance（所有机器可读输出）

`devices` / `inspect` / `key-light` / `light` / `glow` / `key-restore` 的 `--json` 均带：

```json
{ "backend": "real" | "simulator",
  "simulated": true|false,
  "device_present": true|false,
  "vid": 14139, "pid": 4774,
  "vid_hex": "373b", "pid_hex": "12a6",
  "firmware": "2.20" | null }
```

- 模拟器结果的 vid/pid 为 0（mock 模型不声明 USB 身份）——与真机 373b/12a6 天然可区分。
- `device_present` 指真机是否被发现；显式 `--simulator` 跳过枚举时为 false（=未检测）。
- `devices` 不打开会话，`firmware` 为 null；旧版把 mock 模型**数量**塞在 `"simulated"`
  键下（与 bool 语义冲突），已改名 `simulatedModels`。
- `--json` 时 stdout 只有 JSON（inspect 的人类可读提示已移到非 JSON 分支）。
- 范围说明：`lamparray`（虚拟设备 M3）、`capture`/`chroma`（屏幕/Razer 栈）不是键盘
  后端命令，未加 provenance。

## 4. 测试证据（全部 mock，零真机）

`cargo test --workspace --exclude chroma-backend`（排除原因：其测试会
LoadLibrary 雷蛇 SDK DLL，本轮不碰 Razer 栈）：

```
atk-hid        32 passed; 0 failed   （新增 7：身份复核 6 + 中途断开 1）
atk-protocol   21 passed; 0 failed
atkbridge-cli  41 passed; 0 failed; 1 ignored（旧有需真机 LampArray 的测试，本来就 ignore）
bridge-core    84 passed; 0 failed
bridge-host    10 passed; 0 failed
capture-backend 5 passed; 0 failed
device-models   5 passed; 0 failed
lamparray      36 passed; 0 failed
lighting-engine 15 passed; 0 failed
合计 249 passed / 0 failed / 1 ignored
```

完整输出：`evidence/cargo-test-workspace.txt`。

新增回归测试（任务书四条全覆盖）：

- **require-real 无设备 → 失败**：`backend::tests::require_real_without_a_device_fails_instead_of_simulating`、`require_real_overrides_the_legacy_inspect_fallback`
- **写命令默认无静默回退**：`a_write_without_a_device_fails_by_default`
- **真机打开失败不回退**：`a_failed_real_open_never_opens_the_simulator`（注入失败 opener + 计数器断言 mock opener 零调用）
- **中途断开停止写**：`atk_hid::session::tests::a_mid_frame_disconnect_stops_writes_and_keeps_the_rest_dirty`（10 LED 写到第 3 个拔线 → sent=3、余 7 保持 dirty、再写 0）
- **显式模拟器正常**：`explicit_simulator_mode_opens_and_writes_normally`、`explicit_simulator_wins_even_when_hardware_is_present`
- **身份复核**：`verify_target_*` 6 条（匹配/VID-PID 变/usage 变/端点太小/取不到身份 fail-closed/模拟器直通）
- **恢复事务**（`restore::tests`，9 条）：happy path（落盘+回读+恢复+灯效不变）、
  逐字节断言恰好两帧 `03 96 4B 00 …` 且无 `0x07`、非黑原色精确恢复、
  hold 期间拔线 → `incomplete` 且不切模拟器、取消仍恢复、身份不符写前中止、
  写前拔线零写入、开局死设备不写、hold 钳 5 s。

## 5. 运行证据（显式模拟器，零 HID 接触）

- `evidence/sim-inspect.json`、`evidence/sim-key-light.json`、`evidence/sim-light.json`
  （`light 0 000040 --simulator --allow-write --json` → `write:"accepted"`，frame `03 96 4b 00 00 00 40 …`，backend=simulator）
- `evidence/sim-key-restore.json` + `evidence/sim-restore-state.json`：
  完整事务 exit 0，`restore_status:"restored"`、`per_key_config_verified:true`、
  `board_effect_unchanged:true`、`physical_led_illumination:"NOT VERIFIED"`。
- `evidence/refusal-smoke.txt`：release exe 拒绝路径（全部在 HID 枚举**之前**退出，零设备 I/O）：
  `light`/`key-restore`/`glow` 无 `--allow-write` → exit 1；`--require-real --simulator` → exit 2。

**这些都不是真机验收结果。** 真机 key0 基线仍为 #000000（A 线 12-15 读数），本轮未复核。

## 6. 改动文件

| 文件 | 改动 |
|---|---|
| `native/crates/atk-hid/src/transport.rs` | +`DeviceIdentity`、`Transport::identity()`（默认 None）、`RealTransport::identity()`（活句柄重读） |
| `native/crates/atk-hid/src/win.rs` | `Caps` 公开；`HidDevice::attributes()`（HidD_GetAttributes）/`live_caps()` |
| `native/crates/atk-hid/src/session.rs` | +`AtkSession::verify_target()`（fail-closed）；+7 测试 |
| `native/crates/atk-hid/src/mock.rs` | +`set_identity()`（测试注入身份） |
| `native/crates/atkbridge-cli/src/backend.rs` | **新**：后端选择纯函数 + provenance + 10 测试 |
| `native/crates/atkbridge-cli/src/restore.rs` | **新**：恢复事务 + Ctrl+C 处理 + 9 测试 |
| `native/crates/atkbridge-cli/src/main.rs` | 新旗标解析/冲突检查；`devices`/`inspect`/`key-light`/`light`/`glow` 接后端选择+provenance；`light` 静默回退删除；`glow` 无条件模拟器删除；新命令 `key-restore`；help 更新；`--simulator` 跳过枚举 |
| `native/crates/atkbridge-cli/Cargo.toml` | windows feature +`Win32_System_Console` |

未动：`bridge-core` WriteGate/output.rs（真机闸保持锁定）、协议帧构造、设备模型、
Razer 栈、G:\ / NAS（未触碰）。

## 7. 真机执行前还差什么

1. 用户明确授权单键测试（key0、两笔写、≤5 s、自动恢复）。
2. `_coord/A-firstbatch.done` 出现（A 线首批放行）+ HUB 隔离确认。
3. 执行时建议 `--require-real --json --state-file …`，人眼同时观察 key0 对应物理键
   是否发光（软件只能给寄存器证据）；若发光但位置不是 Esc，记录实际映射。
4. 若中途断开：按 `恢复未完成` 处理，重连后先用状态文件里的原色手动核对/恢复，
   再继续标定。