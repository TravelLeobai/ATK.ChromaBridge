# P1 本机原生数据源（LocalDriverSource）2026-12-17

源是 `bridge-core::sources::LampArrayFrames`，经 `WindowsDriverClient::connect()` 直接读本机虚拟驱动 `GET_FRAME`（`SourceKind::LampArray`，UI 名「LampArray 本机驱动（GET_FRAME）」）。正式路径不再经过 Python / WinRM / 中间 JSON；`scripts/native_*.py` 只保留作客机实验室的测试后端。

## 校验

- 帧键 `SnapshotKey` = (device_epoch, topology_version, frame_sequence, state_sequence, control_state)，同帧重复只记 `repeated_snapshot_reads`，不重发。
- 拓扑：帧的灯数不是 63 / 126 时记 `errors` 并置 detail「driver reported an unknown topology」。
- epoch：记录 `device_epoch`，变化时写 `lamp array device epoch changed` 日志；新 epoch 的 seq 1 会被当作新帧。
- 超时：`last_new_at` 超过 2 秒没更新 → detail 追加 `(stale: no new frame for N ms)`（重复快照分支也会检查）。
- 断连：`next_frame()` 返回错误 → `available=false` 并写 `reason`；驱动不存在时构造阶段即报告不可用（`the virtual LampArray driver is not installed`），不回退到模拟。

## 模拟源

`SourceKind::LampArrayMock`（wire `lamp-array-mock`）→ `LampArrayFrames::mock()`（`MockDriverClient` 合成帧），`status.simulated=true`、`is_simulated()=true`，不会被当作真机结果。

## 实测

宿主（无驱动）：
```
initial source kind=test-pattern
set lamp-array -> available=False reason=the LampArray driver is not available: the virtual LampArray driver is not installed
set lamp-array-mock -> available=True simulated=True detail=waiting for the first frame
restore test-pattern
```
客机（有驱动）：
```
set-source lamp-array -> ok; source name=lamp array kind=lamparray available=True; frames=164 errors=0; detail "frame 2 is unchanged"
set-source lamp-array-mock -> ok; available=True simulated=True
```
UI（客机，Highest 计划任务启动，UIA 选中 Lighting 页）：7 个 source 单选项，前两项为 `LampArray …(GET_FRAME)` 与 `LampArray …；host 日志 `client connected client=atkbridge-ui version=1`。

## 测试

`cargo test --workspace --locked --offline`：292 passed / 1 ignored / 0 failed，新增 2 条：`the_mock_lamp_array_source_reports_itself_simulated`、`a_driver_backed_lamp_array_source_is_not_simulated`。

## 仍缺

- 「回放」目前是合成帧（MockDriverClient），没有做录制文件逐帧回放。
- 客机数据源没有做成 app 内可选项（仍是 scripts/native_*.py）。
- epoch / stale 只写进 detail 文本，未单独暴露成结构化字段。

