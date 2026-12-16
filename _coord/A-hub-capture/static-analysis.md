# A 线静态协议分析：0x20 全帧命令溯源

日期：2026-12-15 22:10。A 线（主对话接管，因子 agent 8bbee9be/11da914d 停滞/失败）。
方法：纯静态，不连设备、不发 HID 命令。

## 结论先行（22:15 更新：已找到源码，改判 SOURCE-SUPPORTED）
**顶层 0x20 全帧灯光命令 = SOURCE-SUPPORTED / hardware-unverified。**
ATK HUB v3.2.36 实际 web bundle 里，Velota（FUZZY63 V2）控制器明确绑定 `protocol: un.RGB888_0x20`，
且 `RGB888_0x20:{commandByte:32, lightsPerPacket:125, buildPacket:(t,e,a,n)=>[0,32,1,t,e,a,...n]}`。
PID/VID/usage 与本机实测完全一致。尚未向真机发过 0x20 帧，故仍 hardware-unverified，不得标实机验证。
（早先"无源码支撑"的判断已作废——当时只看了 ATK68 参考，未取 HUB bundle；A 子 agent 8bbee9be
失败前已下载 bundle 并提取，主对话据此补全溯源。）

## 0. 决定性源码证据（HUB v3.2.36 bundle）
- provenance：`bpcdn.atkgear.com/hub-v3/production/3.2.36/`，入口 `static/index-CAQSEL5o.js`
  → `static/useDevice-DCF5R_1-.js`（A 子 agent 锁定，已下载至 assets/，提取至 extracts/）。
- Velota 控制器（extracts/useDevice-pid4774.txt，源 char 3057973/3143960）：
  `gut={type:"BITYUAN", protocol:un.RGB888_0x20, name:"Velota", arrangement:{row:6,col:15},
  filter:[{productId:4774, vendorId:14139, usagePage:65376, usage:97, name:"Velota"}], matrix:...}`
  - productId 4774=0x12A6，vendorId 14139=0x373B，usagePage 65376=0xFF60，usage 97=0x61 —— 与真机一致。
  - boot productId 8646=0x21C6（bootloader，与已知一致），firmwareMark:"fuzzy63"。
  - matrix 首元素 label:"esc" → **key0 对应 Esc**（仍需视觉校准确认）。
- 协议对象（assets/static_useDevice-DCF5R_1-.js）：
  `RGB888_0x20:{commandByte:32, lightsPerPacket:125, encodeRGB:t=>t, buildPacket:(t,e,a,n)=>[0,32,1,t,e,a,...n]}`
  - 包格式：`[0, 32, 1, row, col, count, ...RGB]` → byte0=0(report id 前导), byte1=0x20(命令),
    byte2=1(mode=streaming), byte3=row, byte4=col, byte5=count, byte6+=RGB triples。
  - **lightsPerPacket=125**（每包 125 灯，非 126）。
- 帧生成链：`config.getRGBCommendIds(rgbColors, versionCode)` → `li.getDeviceRGBCommands(config,colors,ver)`
  → `resolveProtocol`（按 firmware versionCode 选协议，ATK68 V3 默认 0x1D，≥210 升 0x20）
  → `getRGBCommands`：RGB888_0x20 分支把 matrix.flat() 按 hide/keepInProtocol 过滤、重排 x/y，
  再按 lightsPerPacket=125 切包，每包 buildPacket。写入 `deviceConnection.write(packet)`。
  （extracts/ud-rgbcalls.txt、ud-writecolors.txt、ud-updatecolors.txt）
- 同协议设备：Velota(4774)、RS6 Cube(4697)、ATK68 RX(4506) 均 RGB888_0x20；vendorId 全 14139。

## 0b. 与本仓库 rgb_stream.rs / transport.rs 的差异（2026-12-16 14:20 复核）
1. **report id —— 已解决，代码正确**：用正确的 HIDP_VALUE_CAPS 布局（ReportID 在偏移 **2**，stride 72）
   独立重测真机 MI_01 FF60:0061：Input/Output ValueCap 均 **ReportID=0**，UsagePage=FF60，BitSize=8，
   ReportCount=384，inLen=outLen=385，featLen=0（证据 D:\lab\real-reportid2.txt）。
   早先「report_id=1」是读偏移 15＝**IsAbsolute**（=1）而非 ReportID，确属误读。
   现 transport.rs 已 `report_id: 0`（提交 4131479，注释已引 hidpi.h），pad_output 产 `[0x00][384 payload]`，
   与 HUB buildPacket 首字节 0 一致。**无需再改。**
2. **报文布局对齐**：本仓库 encode() 产 `[0x20,mode,row,col,count,…RGB]`（384 垫零），transport 加 report_id=0 前导
   → 线上 `[0,0x20,mode,row,col,count,…RGB]`，与 HUB `[0,32,1,row,col,count,…RGB]` 在 **mode=1** 时逐字节一致。
3. **mode（待定，影响整板写）**：HUB 此 RGB 路径 buildPacket 硬编码 **mode=1**（streaming）。
   本仓库 board()=MODE_BOARD=0、stream()=MODE_STREAM=1。Chroma 实时流应走 stream()(mode=1) 对齐 HUB；
   需核 engine 的 LampArray 帧路径用的是 stream 还是 board。MODE_BOARD=0 可能是另一条「整板静态」命令。
4. **每包灯数（待定，潜在固件上限）**：HUB lightsPerPacket=**125**；本仓库 capacity(384)=(384-5)/3=**126**。
   126 LED（2×63）HUB 切 125+1 两包，本仓库一包发 126（5+126×3=383，垫 1=384，端点放得下）。
   风险：固件可能 cap count≤125，count=126 或被拒/异常。真机全帧写前宜先按 HUB 切 125+1，或受控 probe 验 count=126。
   注：单键测试走 0x03 0x96 0x4B（非 0x20），不受此条阻塞。

## 0c. 写入链逐字坐实：前导 0 是 report id 占位，被 slice(1) 剥掉（2026-12-16 14:35，回应 ChatGPT「必须核对这一个字节」）
ChatGPT 担心 HUB 走 `sendReport(0,[0,32,1,…])` 会产生**双 0**（`00 00 20 01 …`），与本仓库单 0 不符。
追完整调用链后**证伪双 0**，本仓库 framing 正确：
- RGB 包发送入口：`getRGBCommendIds → writeColors(w) → deviceConnection.write(packet)`
  （assets/static_useDevice-DCF5R_1-.js @2891168 writeColors、@3199380/@3872600 `hid.write(g[h])`）。
- **决定性**：`wrapWebHid(t){return{write(e){const a=e[0]??0; return t.sendReport(a, new Uint8Array(e.slice(1)))}}}`
  （@3202549）。即 **reportId = packet[0]，data = packet.slice(1)——前导 0 被剥掉当 reportId 用**。
  故 batch colour `[0,32,1,row,col,count,…RGB]` → `sendReport(0,[32,1,row,col,count,…RGB])`
  → Windows 缓冲 `[0(reportId),32,1,row,col,count,…RGB]` = **单 0** `00 20 01 row col count …RGB`。
  与本仓库 encode()+transport(report_id=0) **逐字节一致，无需改 framing**。
- 旁证：单键 VIA 命令类 `xd` SIZE=384/baseOffset=1，commandId 在 raw[0]，`transferForResultAsync(toUint8Array(),0)`
  整缓冲作 data、reportId=0 → 同样单 0 `00 03 96 4B …`，与本仓库单键路径一致（解释了单键读为何能通）。
- 早先看到的双 0 隐患来自 **OTA/bootloader 类**的 `sendReport@235322`（`zY(t,n)` 不剥首字节、整包作 data），
  那是另一条固件升级通道，**不是 RGB 写入路径**，不能拿来推 RGB framing。
- **col 寻址（仍未定论，ChatGPT 不认可线性直接定论）**：getRGBCommands 的 RGB888_0x20 分支
  `a.forEach((g,h)=>{_=g[0]?.y??h; C=g[0]?.x??0; g.forEach(D=>{c.push({...D,y:_,x:C++})})})`
  → **y=矩阵行、x=行内逐灯递增（C++）**，buildPacket(row=h.y,col=h.x,count)。col 是**矩阵 x 坐标**而非纯线性 0→125。
  e57c44f 的 125 上限正确，但「第二包 col=125 线性」假设需真机 matrix 布局核实；63 键/126 灯/6×15 矩阵映射待 P2 收尾。
- 证据落盘：D:\lab\hub-callers{,2,3,4,5,6}.txt（extract-callers*.py 提取）。全程未发任何 HID 命令。

## 0d. 离线 Mock WebHID 实跑 HUB 编码链：col=矩阵行内 x 坐实，线性分包证伪（2026-12-16 17:35，回应 ChatGPT「不必等单键校准」）
把 HUB bundle 的 `si()`、`li` 类（getDeviceRGBCommands/resolveProtocol/getRGBCommands/configs）、Velota(4774) matrix
逐字抽出，在 Node 里离线跑 `li.getDeviceRGBCommands(gut, colors, 300)`，截获它本要发的全部报文（**不连真机**）。
脚本 [mock-webhid-capture.js](mock-webhid-capture.js)，结果 D:\lab\mock-webhid-result.txt。
- **matrix 真容**：10 行、140 个键位、140 个保留（6 个 hide 全带 keepInProtocol:!0 故不删）、70 个 mt:0（下层）。
  每行键数 14,14,14,14,13,13,14,14,15,15；5 对行（上层无 mt + 下层 mt:0 交替）。上层=行0/2/4/6/8 共70，下层=行1/3/5/7/9 共70。
  `si(t){return t.map((n,i)=>n.map((r,s)=>({...r,y:i,x:s})))}` → **y=行号(0..9)，x=行内列号(0..14)**。
- **getRGBCommands 的 0x20 分支**：按行遍历，`c.push({...D,y:行y,x:C++})`（C 每行从首键 x 起递增），
  `d.push(color[f])`（f 逐键递增，hide&&!keepInProtocol 跳过）；再按 lightsPerPacket=125 切 d，
  每包 `buildPacket(c[f].y, c[f].x, count, rgb)`——**row/col 取该包首颗灯在 matrix 里的 y/x，不是线性累加**。
- **实跑截获（全白帧）**：
  - 126 色 → 2 包：pkt0 row=0 col=0 count=125；**pkt1 row=9 col=0 count=1**（共126）。
  - 140 色 → 2 包：pkt0 row=0 col=0 count=125；pkt1 row=9 col=0 count=15（共140）。
  - 63 色 → 1 包 row=0 col=0 count=63；70 色 → 1 包 row=0 col=0 count=70。
- **决定性结论**：第 126 颗灯落在 **matrix 行9 列0**（前125颗恰填满行0..8：14+14+14+14+13+13+14+14+15=125），
  故第二包是 **row=9 col=0**，**绝不是 col=125**。本仓库 e57c44f 的 `split()` 用 `col += chunk.len()`（0→125）
  **与 HUB 矩阵寻址直接矛盾，证伪**。col 永远 0..14（行内），row 0..9。
- **126 vs 140 仍未定**：matrix 支持 140 位，但实际发多少色取决于 HUB 画布 deviceBlocks（可见键）数量；
  物理板 63 键×2=126 是项目假定，固件是否暴露 140 位待真机/画布溯源。拓扑未验证前全帧写入门控保持关闭。
- A 线状态判定（ChatGPT 认可）：protocol-source-verified / framing-verified / **topology-unverified** / hardware-write-unverified。

## 0e. deviceBlocks 溯源：HUB 实际发 140 色，项目 126(2×63) 假定被矩阵证伪（2026-12-16 17:25）
追 getRGBCommendIds 的上游调用（bundle @2892057）：
`m = this.deviceBlocks.map(({rowIndex,colIndex,x,y,rect}) => ({...,rgb:h}))` → `getRGBCommendIds(m, versionCode)`。
**色数组长度 = deviceBlocks.length**。deviceBlocks 构造（@2889502）：`this.deviceBlocks=[...v,...g]`：
- `v` = 主键矩阵块：嵌套 forEach 遍历 matrix 每行每键，`opacity:K?0:1`（K=hide，隐藏键只是 opacity 0），
  **但 `v.push(...)` 对每个键都执行（含隐藏/空填充键）** → v.length = matrix.flat().length = **140**。
- `g` = surround 装饰灯块（来自 f 数组，edge:top/bottom/left/right）；FUZZY63 V2 无 surround → g.length=0。
- 故 **deviceBlocks = 140**，全白帧 → 140 色 → getRGBCommands 切 **125+15 两包**，pkt1 row=9 col=0 count=15（§0d 已实跑）。
- **结论**：HUB 矩阵是 **2 平面 × 70 = 140 位**，不是项目假定的 2×63=126。每平面 70 位含 7 个填充位
  （空 {h:.5}、拆分的 Space 等）。固件是否真点亮这 14 个填充位、物理 LED 究竟 126 还是 140，**仍需真机验证**；
  但「HUB 按 140 位编码发包」已是源码+离线实跑双重坐实。本仓库 FrameLayout(2×63=126) 与 HUB 矩阵不符，
  拓扑验证前不得据此开全帧写入。row/col 寻址逻辑（行内 x、矩阵 y）已坐实，LED 总数与填充位语义待真机。

## 1. 本仓库 rgb_stream.rs 的 0x20 主张
- 文件：native/crates/atk-protocol/src/rgb_stream.rs
- `COMMAND_LIGHT_BUFFER: u8 = 0x20`（L26），帧 `[0x20, mode, row, col, count, R,G,B…]`（L8-17），
  `VENDOR_REPORT_BYTES = 384`（L34），`HEADER_BYTES = 5`（L37），126 LED = (384-5)/3。
- 来源声称：注释 L8 "ATK HUB 3.x encodes colour as"，L5-6 "reading the vendor's own shipping driver"，
  L30-33 "driver code shows both a 32-byte and a 384-byte report going through the same call"。
- **缺陷：没有任何具体源码文件 / JS 函数名 / URL / HUB 版本号 / PID 匹配条件。**
  mode/row/col/count 字段在代码里是实现出来的，注释未给出源码逐字依据。属"推测"而非"源码支持"。

## 2. 对照参考：bsdrop/atk68 PROTOCOL.md（实机验证 fw 1.25）
来源：https://github.com/bsdrop/atk68/blob/main/PROTOCOL.md（read_page 取全文，Firecrawl 云提取）。
- 设备：ATK68，USB `1a81:207e`（Holtek），"Gtech ATK68"。vendor config 接口 usage page `0xFF01`，
  64 字节 in/out，**report id 0**。无 feature report（GET_FEATURE 超时），无校验和。
- 帧格式：byte0=commandId（回包 echoes），byte1=length，byte2=resultCode(回)/selector(求)，byte3+=data。
  请求/回包某些命令错位一字节。
- **命令表（UTt enum）里没有 0x20。** 灯光相关：
  - `0x44 SetLightConfig` / `0x45 GetLightConfig`（整板灯效：enabled/mode/brightness/speed/R/G/B/colorful）。
  - `0x49 GetCustomLight` / `0x4a SetCustomLight`（自定义灯）。
  - 0x20 区间被 `0x21 SaveStorage`/`0x22 ResetStorage` 占用，无批量色彩命令。
- mode 表（jRt）：0 spectrum,1 static,2 wave,3 breathing,4 snake,5 reactive,6 rotate,7 wave-to-centre,8 fountain,9 laser,10 custom。
- bundle：单文件 minified JS ~15MB，`https://bpcdn.atkgear.com/hub-v3/production/<version>/static/index-*.js`（当前 3.2.8），
  脚本路径在 https://hub.atk.pro/ HTML 里。命令类继承 `Gjt`（SIZE 64, baseOffset 3），static get()/create() 定义 body 布局。
  ATK68 控制器类 `j7t`("gtech-keyboard")→`N7t`→`CHt`。

## 3. FUZZY63 V2 与 ATK68 的差异（不能直接套用）
| 项 | ATK68（参考） | FUZZY63 V2（本机实测） |
|---|---|---|
| VID:PID | 1a81:207e (Holtek) | 373B:12A6 |
| usage page | 0xFF01 | 0xFF60 usage 0x61 |
| 报告长度 | 64 字节 | 385 字节 in/out |
| report id | 0 | 1 |
| 灯光命令 | 0x44/0x45/0x49/0x4a | 单键实测 0x03 0x96 0x4B（写）/0x02 0x96 0x4B（读）|
| 0x20 全帧 | 命令表无 | rgb_stream.rs 声称有，未证实 |

两者协议族不同：ATK68 的逆向方法（Gjt 基类、static get/create、bundle 定位）可借鉴，
但命令集/布局/报告尺寸不能照搬。FUZZY63 V2 已验证的单键命令空间（0x02/0x03 + 96 4B）
与 ATK68 的 0x49/0x4a 也不同，说明 FUZZY63 走另一套控制器类。

## 4. 0x20 判定（22:15 更新）
- **source-supported？是。** HUB v3.2.36 bundle 明确 Velota→RGB888_0x20，commandByte:32，buildPacket 逐字段可查（§0）。
- **hardware-unverified？是。** 尚未向真机发 0x20 帧；不得标实机验证。
- 顶层 0x20 vs 自定义 Channel 0x20：HUB 的 RGB888_0x20 是顶层批量色彩协议（commandByte 32），
  与单键命令空间（0x02/0x03 + 96 4B）不同；ATK68 参考的 0x49/0x4a 是另一款设备的自定义灯，不混淆。
- 下一步实机验证（需用户授权 + WriteGate 解锁 + HUB 释放设备）：按 buildPacket 构造一帧 0x20，
  核对 report id 前导/125 切包/mode=1 三处差异后，受控写入并读回/视觉验收。

## 5. 下一步（证实 0x20 的唯一路径）
1. 取 https://hub.atk.pro/ HTML，找当前 hub-v3 bundle 脚本路径（bpcdn.atkgear.com/hub-v3/production/<ver>/static/index-*.js）。
2. 下载该 minified JS，搜 PID 0x12A6/4774、FUZZY/VELOTA 定位控制器类（非 ATK68 的 j7t）。
3. 在该控制器类里找灯光命令的 static get()/create()，核对是否有 0x20、报告长度 384/385、
   mode/row/col/count 字段、RGB 偏移、FullFrameStream/Music/Rhythm/MIDI 实时模块。
4. 找到 → 标 source-supported/hardware-unverified（仍不得标实机验证）；找不到 → 0x20 维持 conjecture，
   考虑 FUZZY63 实时灯效是否走 0x49/0x4a 类自定义灯命令而非 0x20。
- 网络注意：web_fetch 本机 DNS 失败（EAI_AGAIN ipv4only.arpa），read_page（Firecrawl 云）可用；
  15MB minified JS 宜用 curl/Invoke-WebRequest 落盘再本地 grep，不宜 read_page 整取。

## 硬约束
全程未向设备发任何命令；未冒充雷蛇；未改 Devices.xml；G:\ / NAS 未使用。