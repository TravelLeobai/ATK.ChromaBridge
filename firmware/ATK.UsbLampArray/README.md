# ATK Chroma USB Bridge · RP2040-Zero 实验版

仅适配 Waveshare RP2040-Zero（RP2040，2 MB Flash）。不要刷入 RP2350 或键盘。刷写会替换开发板原程序，已有程序请先备份。实验标识 CAFE:A763 未申请分配，仅限本地原型，正式分发前需换用有授权的 VID/PID。开发板独立连接电脑，无需接线或连接键盘。

## 首次使用

1. 确认开发板型号，拔掉开发板，按住 BOOT 再插入 USB 数据线，出现 RPI-RP2 后松开。只复制 ATK-Zero-Lab.uf2 到该盘根目录。自动弹出并重启属正常。重刷可重复此步骤。
2. 开发板不模拟按键，不驱动板载 RGB。打开设置 → 个性化 → 动态照明，检查 ATK Chroma USB Bridge。若缺失，先查设备管理器的 USB 复合设备和两个 HID 接口，记录错误码。
3. 在本电脑双击 Read-Bridge.cmd。30 秒内切换 Windows 纯绿、橙、青并观察 lamp0、unique、seq。静态颜色序号可能停住。有效帧应 valid=True、auto=False、rejected=0。无设备或超过一块会退出。工具只读自定义 HID Feature 8，无需管理员，不写键盘。需要全灯记录时在 PowerShell 中运行
   $env:PYTHONPATH='E:\atk-pico\py'
   python -B probe.py --seconds 30 --json > frames.jsonl
4. 记录原控制优先级，测试 Razer 动态效果 → Windows 固定色 → Razer 动态效果，每段重新采集。退出其他灯光应用，确认序号与颜色随控制切换，恢复原优先级。仅识别或 seq 增长不足以证明 Chroma 接管。拔板后复插再测。
5. 新版 Reactor 已接入 USB 来源。请先在模拟输出设备下选择 Lighting → RP2040-Zero → Apply，核对帧号、更新数、拒绝数和拔板状态。USB 断连或 250 ms 无新读回时停止向引擎交付颜色。静态颜色允许序号不变。实体输出需独立验证。保留 WriteGate，先单键再短时整板，确认 Caps Lock 红灯、停发后原紫色及亮度恢复。禁止改键位、触发和持久配置。

## 构建与检查

源码在仓库 firmware/ATK.UsbLampArray，复用 drivers/ATK.VirtualLampArray。当前机器工具根目录 E:\atk-pico，Arm GNU 14.2.Rel1、Pico SDK 2.2.0、TinyUSB 0.18.0、CMake 3.31.6、Ninja 1.13.2、Python 3.14 和 hidapi 0.16.0。检测脚本依赖本机环境，其他电脑需安装 Python 和 hidapi。固件不依赖 Python。

在源码目录运行 .\build.ps1 生成 E:\atk-pico\build\atk_usb.uf2。运行 .\test.cmd 执行 MSVC 测试和 UF2 校验。设置 $env:PYTHONPATH='E:\atk-pico\emu' 后运行 python -B arm_check.py 用 Unicorn 2.1.4 执行 ELF 的 ARM 回调，模拟内存函数和除法，未覆盖硬件启动和 USB 传输。

接口 0 使用无填充的 63 灯 LampArray，IntensityLevelCount=1。接口 1 用 Usage Page FF42、Usage 1，Feature 8 含 ID 共 210 字节，小端。去掉 ID 后依次为 ATK1、灯数、有效位、自治位、保留各一字节（魔数占四字节），三个 uint32 为提交序号、更新报告数和拒绝数，随后是 63 组 RGB。按设备重新连接划分会话，不跨重连复用帧。
