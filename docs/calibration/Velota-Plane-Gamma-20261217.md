# Velota FUZZY63 V2：上下平面次序与 Gamma 校准

依据 `native/crates/atk-protocol/src/velota.rs` 与 `native/crates/atkbridge-cli/src/velota.rs`。
目标设备仍是 Velota Fuzzy 63 V2（373B:12A6、MI_01、FF60:0061、385 字节报告、固件 2.20），
只发 0x20 模式 1 临时颜色帧（125+15 两包，第二包 row=9），不写 0x4B、键位、灯效模式、亮度、速度或固件。
以下命令**会真实写键盘**，需要用户在场并在运行结束前不要用其他软件改键盘配置。

## 改了什么

- `atk-protocol::velota::velota_reports(frame, caps_lock)` 行为不变。
- 新增 `atk-protocol::velota::velota_reports_planes(upper, lower, caps_lock)`：
  线序与旧函数逐字节相同；每一行键位的两遍填充，第一遍取 `upper`、第二遍取 `lower`。
  逻辑键 28 的 Caps Lock 红色覆盖、保留/熄灭位、57..62 的重映射与旧函数一致，两个平面同样生效。
  “第一遍是否就是物理上平面”未在代码里断言 —— 这正是下面要观察的。
- CLI 新增 `velota-test plane FILE` 与 `velota-test gamma [L1,L2,...]`，`esc` / `contrast` / `live` 不变。

## 构建

```
cd native
cargo build --release --locked --offline
```

产物：`native\target\release\atkbridge.exe`。

## 一、上下平面次序（2i vs 2i+1）

### 跑法

在仓库根目录的 PowerShell 7 中：

```
$state = ".\state-$([guid]::NewGuid()).json"
.\native\target\release\atkbridge.exe velota-test plane .\docs\calibration\velota-plane-probe.json `
  --require-real --allow-write --hold-ms 5000 --state-file $state
```

`plane` 文件格式（`docs/calibration/velota-plane-probe.json`）：

```json
{
  "upper": { "default": [0, 0, 0], "2": [255, 0, 0], "31": [255, 0, 0] },
  "lower": { "default": [0, 0, 0], "2": [0, 0, 255], "31": [0, 0, 255] }
}
```

- `upper` / `lower` 各是一个平面。可以写 63 个 `[r,g,b]` 的完整数组，也可以写“键号 → 颜色”的稀疏对象；
  稀疏对象里的 `"default"` 是其余键的颜色（省略为黑色）。颜色可以是 `[r,g,b]`（0..255）或 `"#rrggbb"` / `"rrggbb"`。
- 键号是 63 键行优先逻辑序号：0 = Esc，2 = Digit2，28 = CapsLock，31 = D，62 = ArrowRight。
  探测特意避开 28，因为 Caps Lock 打开时 28 号上平面（以及旧函数里的两个平面）会被强制写成红色。
- `plane` 文件在启动时读一次并校验；JSON 写错不会打开设备。

### 期望看到什么

探测只给 2 号（Digit2）和 31 号（D）上色：上平面纯红，下平面纯蓝，其余键全黑。

1. **只有 Digit2 和 D 亮**，且这两个键上能看到红、蓝两种颜色（两个平面能分辨）：
   当前的“每行两遍”线序与物理灯位对得上。
   - 若红在视觉上的上平面、蓝在下平面：第一遍 = 上平面，`ledUpper = 2i`、`ledLower = 2i + 1` 的记录与之一致。
   - 若蓝在上、红在下：两遍的物理次序与名字相反，记录“第一遍=下平面”，之后代码命名或设备模型要按实测更正。
2. **亮的是别的键**（例如 Digit1、8 号键附近出现颜色），或一个键上只出现一种颜色且颜色跑到别的键：
   说明灯珠在线上的排列不是“同一行先上平面、再下平面”，`assets/devices/velota-fuzzy63-v2.json`
   里 `ledUpper = 2i / ledLower = 2i + 1` 的线性假设需要复核。
   例：若真实线序是平铺的 2i/2i+1，那么发往 slot 2 的红会落到物理 LED 2（键 1 的上平面），
   发往 slot 16 的蓝会落到物理 LED 16（键 8 的上平面），而 Digit2 本身不亮。
   这只是推理，实际以肉眼/相机观察为准；本工具没有实现交错线序，只用于判定。
3. **两个键亮，但红蓝混成紫色、看不出两个平面**：
   光学上不可分辨，不能用肉眼确认次序。换成 `docs/calibration/velota-plane-probe-swapped.json`
   （红蓝对调）再跑一次：外观完全不变就记“肉眼不可区分”；外观改变则说明两个平面确实可分辨，按第 1 条记录。
   仍分不清时只能用色度计/遮光测量单个灯珠，不要猜。

每次运行最多 5 秒（`--hold-ms` 限制在 100..5000），停发后固件自行恢复，工具输出
`settingsUnchanged`（写入前后紫色基线快照一致）、`samples` 和写入耗时。
`physicalAppearance` 固定为 `unverified`：**程序不知道你看到了什么，目视结论要人记录。**

## 二、Gamma 亮度曲线

### 跑法

默认 6 档灰阶（16/32/64/128/192/255），按 63 个键的连续逻辑序号切成 6 个近似等大的块：

```
$state = ".\state-$([guid]::NewGuid()).json"
.\native\target\release\atkbridge.exe velota-test gamma `
  --require-real --allow-write --hold-ms 5000 --state-file $state
```

指定档位（1 到 8 档，逗号分隔，可加 `0` 当作黑电平参考）：

```
.\native\target\release\atkbridge.exe velota-test gamma "0,16,32,64,128,192,255" `
  --require-real --allow-write --hold-ms 5000 --state-file ".\state-$([guid]::NewGuid()).json"
```

默认档位的块划分（输出 JSON 的 `grayBlocks` 会给出同样的表）：

| 档位（8 位灰度码） | 键序号区间 |
|---|---|
| 16 | 0..10（不含 10） |
| 32 | 10..21 |
| 64 | 21..31 |
| 128 | 31..42 |
| 192 | 42..52 |
| 255 | 52..63 |

同一个键的两个平面写同一个灰度值。`referenceModel` 给出两列**理论预测，不是测量值**：
`ifLinear = g/255`，`ifGamma22 = (g/255)^2.2`。

### 测量步骤（目测只能看趋势，定量要固定曝光或用色度计）

1. 固定环境光（最好暗室）和键盘原有全局亮度设置（工具拒绝非基线灯效；测量的是叠加帧的相对曲线）。
2. 用同一套拍摄条件把 6 个块拍进一张照片：手机专业/手动模式，固定 ISO、快门、白平衡、对焦，
   手机支架固定；不要用自动曝光，也不要用屏幕“取色器”（它取的是显示器像素，不是键盘的光）。
3. 如果加了 `0` 档，先在照片里读黑电平 `L0`，之后所有读数减去它（环境反光会抬高读数）。
4. 在图像编辑软件或相机取色器里读每块中心键面的 RGB/亮度值，同一块取几颗键的中位数；
   记下 `L(16)…L(255)`。键盘刷新约每 65 ms 一次，在 5 秒保持期内拍照即可。
5. 计算相对亮度 `r(g) = (L(g)-L0) / (L(255)-L0)`，与两列预测对比；也可以用两点估指数：
   `γ = ln(r(g)) / ln(g/255)`（需要 `g>0`、`L(g)>L0`）。把每个档位的 `r(g)` 和估出的 γ 记下来。

### 注意事项与期望

- 默认手机的 JPEG 照片自带相机 tone curve 和锐化，**不能直接当一个精确线性光度计**；
  需要定量 γ 时用支持 RAW/线性配置的相机或硬件色度计，或者只在固定曝光下比较同一张照片里各块的相对高低。
- 如果没有做任何 gamma 处理（线性输出），在正确测到线性光量时预期 `r(g) ≈ g/255`：
  16→0.063、32→0.125、64→0.251、128→0.502、192→0.753、255→1。
- 如果固件按 γ=2.2 处理亮度，预期 `r(g) ≈ (g/255)^2.2`：
  16→0.002、32→0.010、64→0.048、128→0.220、192→0.536、255→1。
  （工具输出的 `referenceModel` 四舍五入到 4 位。）
- 真实结果可能介于两者之间或受 LED/相机影响；**以实测记录为准**，不要为了对上某个模型改数字。
  把每档的 L 值、是否减黑电平、相机型号/曝光、得出的结论写进记录。

## 纯计算测试

```
cd native
cargo test -p atk-protocol --locked --offline
cargo test -p atkbridge-cli --locked --offline
```

测试只构造帧、解析 JSON、验证分区/包内容和参考曲线公式，不打开 HID，不写键盘。

## 未做

- 没有在真实键盘上运行 `plane` / `gamma`（用户需要在场）；`physicalAppearance` 仍是 `unverified`。
- 没有修改设备模型 JSON 的 `ledUpper`/`ledLower` 假设：等实测结论出来再改。
- 没有实现 2i/2i+1 交错线序的写入路径；如果 `plane` 观测表明线序交错，协议层需要另行增加映射。
