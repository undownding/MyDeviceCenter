# 主板监控与设备调节

## 安装服务与连接主板

运行安装包并勾选 **安装并启动硬件服务**，或从安装目录启动桌面，在 **监控与服务** 点击 **安装服务** 并确认管理员提示。服务名为 `MyDeviceCenter`，使用 LocalSystem 账号自动启动。服务和界面使用同一个 `mdc-desktop.exe`，Windows 服务控制管理器传入 `--service`，进程不创建窗口。仅使用基础读数时可以不装服务。服务已停止时，可点击 **启动服务**。

桌面启动时自动连接已运行的服务。安装或启动服务后也会自动连接。同一时间只接受一个主板监控会话，其他窗口会等待通道释放并自动重试。点击 **停止监控** 或 **取消等待** 后，本次桌面会话暂停自动连接，可点击 **启用主板监控** 恢复。退出桌面会结束本次采集，灯光可继续独立运行。

服务运行或已停止时，均可在 **监控与服务** 点击 **移除服务**。确认移除并批准管理员提示后，服务会停止采集和灯效发送，交还风扇控制并注销服务。桌面程序和自定义色板会保留。

- 安装目录的 `libs` 包含监控 DLL，采集端在加载前按内置清单逐个校验 SHA-256。缺少或损坏时请重新运行安装包。
- 主板底层传感器、风扇控制和内存灯效还需要 PawnIO。安装包可在配置服务前自动安装驱动。在桌面中点击 **安装服务** 只会注册并启动服务，缺少驱动时请重新运行安装包并勾选 PawnIO。
- 服务依赖 Windows `Winmgmt` 服务以保证开机启动顺序。启动后会自动加载已保存的风扇配置（`%ProgramData%\MyDeviceCenter\fans.json`）与灯效同步配置（`%ProgramData%\MyDeviceCenter\lighting.json`）；若风扇配置处于生效状态，后台会持续维持风扇调速；若存在已保存的灯效配置，服务启动时自动重新应用（对开机初期尚未就绪的设备进行短时重试）。移除服务会停止采集并交还风扇控制，但保留配置、自定义色板和 PawnIO。

## 风扇调节

1. 确认主板监控已连接，核对温度读数、对应通道的实时转速与硬件当前 PWM。避免与其他调速软件同时控制同一通道。
2. 在 **风扇调节** 中点击 **安静**、**标准**、**加速** 或 **全速**，会立即对全部具备有效温度、正转速和控制接口的通道生效（自动跳过只读或空载通道）。
3. 选中某一路风扇后，拖动曲线节点、切换 **固定转速** 或调整固定占空比，会自动切到 **自定义** 并立即对当前风扇生效；在曲线底部勾选 **CPU**、**GPU** 或 **主板** 温度源时，曲线以已勾选温度源中的最高温度为准，修改温度源和加减速时间不会切换预设。点击 **恢复主板自动控制** 可交回全部已接管风扇的控制权。

TX GAMING B860M WIFI 和 TUF GAMING B660M-PLUS WIFI D4 的控制面板与调节页均按[固件风扇表](asus-fan-mapping.md)显示华硕原名，具名接口即使是 0 RPM 也会显示，未适配的主板保留传感器名称或编号：

- **TX GAMING B860M WIFI**（`Nuvoton NCT6701D`）：`CPU Fan`、`Chassis Fan 1` 至 `Chassis Fan 3` 和 `AIO Pump` 有独立控制记录（控制索引 0、1、2、3、6）；`CPU Optional Fan` 只显示转速；原第 5 路（索引 4）桌面隐藏，`mdc board` 仍保留原始读数。
- **TUF GAMING B660M-PLUS WIFI D4**（`Nuvoton NCT6798D`）：`CPU Fan`、`Chassis Fan 1` 至 `Chassis Fan 3` 和 `AIO Pump` 有独立控制记录（控制索引 0、1、3、4、5）；`CPU OPT Fan` 只显示转速；原第 7 路（索引 6）桌面隐藏，`mdc board` 仍保留原始读数。

写入限于已适配主板对应的 Super I/O 芯片和控制索引。控制请求范围为 0% 至 100%，并尊重接口的最低值。CPU 包温达到 75 °C 时下限升至 75%，达到 85 °C 时请求全速。这些是本程序的保护阈值。

### 扩展风扇适配

在原有两块实测主板之外，按项目锁定的 LibreHardwareMonitor 0.9.6 的[产品名表](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Motherboard/Identification.cs)和[主板传感器表](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Motherboard/SuperIOHardware.cs)整理了以下候选。按 SMBIOS 产品名计数，同一型号可能有多个名称。新增配置均待实机验证。

| 厂商 | 调速候选产品名数 | 示例 |
| --- | ---: | --- |
| ASUS | 26 | TUF GAMING B760M-PLUS WIFI D4、PRIME B650-PLUS、ROG MAXIMUS Z690 HERO |
| ASRock | 8 | B850M Steel Legend WiFi、X870E Taichi、X870E Nova WiFi |
| Gigabyte | 63 | B450M DS3H、B650 AORUS ELITE AX、Z790 GAMING X AX、X870E AORUS PRO |
| MSI | 5 | B450-A PRO (MS-7B86)、MPG Z390 GAMING EDGE AC (MS-7B17) |
| Biostar | 2 | B660GTN、X670E VALKYRIE |

在 Windows 仓库根目录运行以下命令，按本机完整板名查看编译进程序的配置。`fan-profiles` 本身不访问硬件。`headers` 从索引 0 开始，`controls` 给出可调速候选索引。`mdc board 0` 的 `sensors` 才是实时检测结果。非 ASUS 主板可以忽略 ASUS 专属 `fan_policy` 查询的错误。

```powershell
$model = (Get-CimInstance Win32_BaseBoard).Product
$profiles = cargo run --quiet --locked -p mdc-cli -- fan-profiles | ConvertFrom-Json
$profiles | Where-Object { $_.models -contains $model }
```

- 新增调速通道同时核对板名、芯片名、LHM 设备路径、原始索引、风扇名和控制名。仅有 `Fan #1` 之类的编号不会开放调速。水泵、可接泵的混用接口、CPU OPT 和芯片组风扇保留只读。实际写入还要求管理员采集、唯一控制接口、正转速及有效 CPU 温度。
- 温度来源包含 Intel `CPU Package` 与 [AMD Zen 控制温度](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/Amd17Cpu.cs)。同时读到 Tctl 和 Tdie 时使用较高的有效值，不用单个 CCD 代替包温。主板温度按每个配置绑定的路径读取。
- 另有 18 个 MSI 产品名使用 NCT6687D 或 NCT6687D-R，只提供监控。[0.9.6 的驱动](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Motherboard/Lpc/Nct677X.cs#L1193-L1279)在这些芯片上无法保证恢复初始模式位，部分系统风扇会改写七个曲线点却只备份一个值。
- 桌面保存调速配置时会记录采集器报告的板名。更换主板后需重新选择预设。旧版无板名的配置仅在原有两块主板上沿用。请同步更新桌面与服务。

服务在后台持有当前 `FanConfig` 并持久化到 `%ProgramData%\MyDeviceCenter\fans.json`（桌面端启动时只读加载，修改统一经命名管道交由服务落盘）。只要服务运行且配置处于启用状态，关闭桌面窗口不会释放风扇控制；点击 **恢复主板自动控制** 或停止/移除服务时，采集脚本会调用 LibreHardwareMonitor 的 [IControl.SetDefault](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/IControl.cs) 交回全部已接管风扇的控制权。如果界面提示配置未保存，当前服务仍会执行恢复自动控制的请求，但下次启动可能重新加载旧配置。进程被强制终止时无法保证清理代码执行。首次使用应在现场观察温度与转速，确认恢复自动控制有效。

## 添加设备适配

设备配置随程序编译。新增适配后需同步更新桌面端和已安装的服务。风扇、内存和 USB 灯控独立识别，某一项匹配不会授予其他设备的写入权限。

- **主板风扇**　在 [风扇配置表](../crates/core/src/board/profiles.rs) 中登记完整板名和别名、芯片、LHM 设备路径及按原始索引排列的接针。没有接针的槽位用 `None`，只读接针保留名称并从 `controls` 排除。新板可先用空控制列表核对测速，再加入经验证的独立控制索引。仅当芯片具有相同的异常读数特征时才设置 `failed_vcore`。
- **只读回退**　服务将内置配置传给采集脚本。型号、芯片或控制接口不匹配时，桌面显示只读原因和实际转速，服务拒绝调速请求。即使旧服务报告了控制索引，桌面也会按当前配置重新核对。读不到温度或转速时不会应用曲线。
- **内存灯效**　在 [内存配置表](../crates/core/src/dram/profiles.rs) 中登记料号、数量、灯珠数、控制器、允许的 PCI ID 和协议。料号与数量必须唯一匹配。桌面仅根据 WMI 显示候选配置，服务重新识别并校验控制器后才会探测灯控设备。
- **新增驱动或协议**　[SMBus 接口](../crates/core/src/dram/smbus.rs) 封装总线读写、驱动加载和模块校验。新增控制器还需在打包脚本中准备对应模块。服务安装和卸载时从配置表收集模块名。采用新寄存器布局的灯控设备可参考 [ENE 实现](../crates/core/src/dram/ene.rs)，实现 [Protocol](../crates/core/src/dram.rs) 的设备探测和帧输出。静态渐变和动画按匹配配置生成颜色。

运行 `cargo test --workspace --locked --all-targets` 检查型号隔离、采集脚本、模拟总线和灯效输出。模拟测试不能确认真实接线或灯珠顺序。

## 扩展灯光与键盘

**灯效同步 → 扩展设备** 提供两种按需检测方式。覆盖范围由 Windows 或 OpenRGB 实际返回的设备、模式和灯珠决定。扫描不会发送颜色。两种方式均在交互用户进程运行，不经过 LocalSystem 服务。每种来源最多 64 台设备，每台最多 4096 颗灯珠。

- **Windows 动态光效**　通过 [LampArray](https://learn.microsoft.com/en-us/uwp/api/windows.devices.lights.lamparray) 读取位置、最小更新间隔和可用的虚拟键映射。只查询灯光输出映射，不捕获按键。窗口在前台时应用，切换应用后控制权由 [Windows 动态光效设置](https://learn.microsoft.com/en-us/windows/apps/develop/devices-sensors/lighting-dynamic-lamparray) 决定。未获得控制权时等待，不更改系统设置。
- **OpenRGB**　手动启动本机 SDK 服务器，默认端口 `127.0.0.1:6742`。客户端按 [SDK 协议](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Documentation/OpenRGBSDK.md) 协商版本 3，需要服务端支持该版本。先在 OpenRGB 配好灯区长度。按[自定义模式优先级](https://github.com/CalcProgrammer1/OpenRGB/blob/master/RGBController/RGBController.cpp)检查 Direct、Custom、Static，要求首个匹配模式支持逐灯且未声明自动保存。不会调用硬件保存、修改灯区长度或重新扫描命令。已发送表示报文写入成功，SDK 不确认实物颜色。列表变化、身份不符或断线时请重新检测。
- **逐灯和逐键**　展开 **配色**，选择画笔后点击灯珠。可用的完整键盘矩阵按行列排布，布局不完整时按灯珠编号分页。使用 **全部** 打底，再选 **WASD** 或 **方向键** 突出显示已识别的键。取消逐灯模式时点 **改用同步灯效**。设备只提供分区时只能按区控制。
- **保存和停止**　**保存配色** 将颜色数组存入 `%LOCALAPPDATA%\MyDeviceCenter\lighting-drafts`，根据设备身份和布局匹配草稿。重新检测时不自动开始播放。扩展设备使用桌面时钟，和服务内的原生动画可能存在相位差。退出桌面或停止扩展输出后，灯光由设备或上游软件决定，不保证恢复上一个颜色。

## 品牌键盘固件

先以正常有线模式连接键盘。检测到以下 STM32 键盘后，侧栏会显示 **外设 → 键盘固件**。仅连接通用 DFU 设备不会显示该入口。识别键盘后请留在固件页完成模式切换和写入。

支持单个 QMK 应用镜像（`.bin`）。共 95 条匹配记录，按 USB 标识、版本或布局区分，包含同一型号的多个固件 ID。灯效是否可用与固件适配无关。

| 品牌 | 已登记的版本 | 主控和记录数 |
| --- | --- | --- |
| [Keychron](https://github.com/qmk/qmk_firmware/tree/261e936c14c7b732a2fd6c9bd2a5ac4f405a987f/keyboards/keychron) | Q0、Q0 Plus、Q1 V2、Q2、Q3、Q4 ISO、Q5–Q10、Q12、Q60、Q65、V1–V8、V10 的指定布局和旋钮版本。未包含 Pro、Max、HE | STM32L432，81 条 |
| [NuPhy](https://github.com/nuphy-src/qmk_firmware/tree/f1856912d603800eaca227ae2e1c5c8548fdf261/keyboards/nuphy) | Air60 V2、Air75 V2、Air96 V2、Gem80、Halo65 V2、Halo75 V2、Halo96 V2、Kick75 的 ANSI 版本。Air 三款各包含一个[额外固件 ID](https://github.com/ablasik/nuphy-qmk/releases/tag/v1.2.6)，当前键盘与待写固件仍须同 ID | STM32F072，11 条 |
| [Glorious](https://github.com/qmk/qmk_firmware/tree/261e936c14c7b732a2fd6c9bd2a5ac4f405a987f/keyboards/gmmk/pro) | GMMK Pro Rev1 ANSI、ISO，严格匹配 QMK 的版本号 `0001` 和布局字符串。Rev2 使用 WB32，即使 USB 标识相同也不支持 | STM32F303，2 条 |
| [Drop](https://github.com/qmk/qmk_firmware/blob/261e936c14c7b732a2fd6c9bd2a5ac4f405a987f/keyboards/drop/sense75/keyboard.json) | SENSE75 | STM32F303，1 条 |

1. 备份键位并准备厂商恢复工具和原厂固件。从可信来源获取与型号、PCB、旋钮和布局一致的键盘主控固件。**不要使用无线模块、接收器、引导程序或整片备份。** 选择解压后的 `.bin`，核对页面显示的型号和 SHA-256。裸文件的结构检查不能证明来源或排除所有损坏。
2. 键盘保持正常有线模式，点击 **识别键盘**。只连接一台匹配型号，先断开其他 DFU 设备。应用记录 Windows USB 物理端口。已经处于 DFU 或无法正常启动的设备请使用厂商恢复工具。
3. 保持同一端口，按厂商说明让键盘进入 DFU，例如参考 [Keychron 刷写说明](https://help-center.keychron.com/en-us/article/36489941127703-how-to-flash-the-keyboard-firmware-with-the-qmk-toolbox)。关闭其他刷写软件，点击 **检测 DFU**。Windows 需要为引导设备提供可用的 WinUSB 驱动，应用不会替换驱动。
4. 检查目标后点击 **核对写入信息 → 已核对，开始写入**。保持 USB 连接和供电。程序会先在原应用中核对 USB 描述符，再按页写入并回读。失败时不会自动重试或回滚，若已开始擦除，请保持连接并按厂商说明恢复。重启后通过 USB 测试键盘。

程序仅匹配同端口唯一的 `0483:DF11`，依照 [ST AN3156](https://www.st.com/resource/en/application_note/an3156-how-to-use-usb-dfu-protocol-in-bootloader-on-stm32-mcus-stmicroelectronics.pdf) 处理 DfuSe。仅接受内部闪存的接口 0、备用设置 0，起始地址 `0x08000000`，页大小 2 KiB，传输块 1 或 2 KiB。末尾保留 8 KiB，仅擦除应用镜像占用的页，不解除读保护，不整片擦除。固件执行后仍可能重置设置。无法识别原应用、只写不可读或闪存布局不符合预期时停止。

在仓库根目录列出全部匹配项或离线检查本地文件。命令行不提供写入操作。

```powershell
cargo run --locked -p mdc-cli -- dfu-profiles
cargo run --locked -p mdc-cli -- dfu-check ".\keyboard.bin"
```

已离线识别 29 份样本，包括 [Keychron Q 系列](https://www.keychron.com/pages/firmware-and-json-files-of-the-keychron-qmk-keyboards)的 16 份和 [V1、V2、V3](https://www.keychron.com/pages/firmware-and-json-files-of-the-keychron-qmk-v-and-v-max-series-keyboards) 的 8 份厂商固件、NuPhy Air V2 的[三份社区固件](https://github.com/ablasik/nuphy-qmk/releases/tag/v1.2.6)和[一份 VIA 固件](https://github.com/ryodeushii/qmk-firmware/releases/tag/ryo-1.1.4)，以及 [GMMK Pro Rev1 ANSI](https://github.com/aerodomigue/gmmk_pro_qmk/releases/tag/V1.0.0) 的一份社区固件。样本用于格式测试，不随软件分发。Drop 依据 QMK 定义及模拟测试适配。**四个品牌均未进行实机刷写验证。**

## 客制化键盘固件

检测到一个受支持的 USB 引导盘后，侧栏会显示 **外设 → 键盘固件**。桌面直接写入用户选定的本地 [UF2](https://github.com/microsoft/uf2) 应用固件，无需安装服务、驱动或编译工具。支持范围按引导程序和固件布局判断，键盘灯光支持与刷写资格相互独立。

| 控制器 | 引导盘卷标与 Board-ID | 接受的地址区间（不含上界） |
| --- | --- | --- |
| [RP2040](https://docs.qmk.fm/flashing#raspberry-pi-rp2040-uf2)，如 QMK / Vial | `RPI-RP2`，`RPI-RP2` | `0x10000000` 至 `0x10200000`，另检查 boot2 CRC。程序不能确定板载闪存实际容量。 |
| [nice!nano](https://github.com/adafruit/Adafruit_nRF52_Bootloader/blob/master/src/boards/nice_nano/board.h) nRF52840，如 ZMK | `NICENANO`，`nRF52840-nicenano` | [S140 v6 从 `0x26000` 开始，v7 从 `0x27000` 开始](https://github.com/adafruit/Adafruit_nRF52_Bootloader#making-your-own-uf2)。上界均为 `0xEC000`。 |

1. 从键盘厂商或自己的构建产物中准备正确的应用固件，保留原厂固件并备份键位。用 USB 数据线只连接待刷写的键盘或[分体键盘的一侧](https://zmk.dev/docs/user-setup#flash-uf2-files)。按键盘说明进入引导模式，等资源管理器出现引导盘。
2. 打开 **外设 → 键盘固件**，点击 **选择固件文件**，选择解压后的 `.uf2`。若发布者提供了 SHA-256，请与页面摘要逐字核对。摘要本身不能证明文件来源。点击 **检测引导盘** 核对目标。
3. 点击 **核对写入信息**。检查文件名、主控、目标盘、PCB 版本、闪存容量及左右侧。**同一主控可以用在多款键盘上，程序无法判断 PCB 或左右侧。** 确认无误才点击 **已核对，开始写入**。写入会覆盖原固件，可能清除设置。写入期间不要断电、拔线或结束进程。
4. 传输结束后等待键盘重启，通过 USB 测试按键。引导盘可能在传输末尾自动消失。主机端无法验证设备是否已成功启动，遇到传输结果不确定时先检查键盘状态。另一侧需重新选择对应文件并单独检测。

UF2 通道只接受带芯片系列标识、地址连续、每块有 256 字节数据的标准应用镜像。程序检查块数、地址、初始栈及复位入口，保留检查过的文件内容。只允许一个受支持卷标的可移动 FAT 引导盘，写入前复核卷标、卷 GUID、序列号、盘符及原先打开的 `INFO_UF2.TXT`。只在该卷根目录新建 `MDC.UF2`，已有同名文件时停止。无自动重试、开机写入或自动回滚。不支持 `.hex`、引导程序更新或 VIA 在线改键。指定型号的 `.bin` 文件请参阅[品牌键盘固件](#品牌键盘固件)。

在仓库根目录也可只检查文件，不访问引导盘或写入设备。

```powershell
cargo run --locked -p mdc-cli -- uf2-check ".\keyboard.uf2"
```

离线验证覆盖 [Corne v4.1 与 Lily58 Pro 的 Vial 样本](https://github.com/ericklv/qmk-vial)及 [Corne 的两侧 nice!nano v2 ZMK 样本](https://github.com/McIntech/zmk/tree/production/firmware)。仅检查格式，无实机刷写记录。样本不随程序分发。

## 原生灯光与实测范围

按 OpenRGB 的 [Aura 主板检测表](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/AsusAuraUSBController/AsusAuraUSBController/AsusAuraUSBControllerDetect.cpp)及[分区协议](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/AsusAuraUSBController/AsusAuraUSBController/AsusAuraMainboardController.cpp)，支持 ASUS `0B05` 的 `18F3`、`1939`、`19AF`、`1AA6` 和 `1BED`。只有 `19AF` 已有实测记录。仅检查厂商自定义 HID 集合，`19AF` 还需 `FF72:00A1`。打开后核对 `0xEC` 报告格式、固件和分区回复。多个接口同时匹配时拒绝写入。

服务只读探测后，**同步灯效** 页按固件报告显示最多四路 ARGB、**仅板载** 和 **板载 + ARGB**。ARGB 的 **全部** 仍只选择所有接针，旧配置不会自动接管板载灯区。板载灯数按固件确定，最多 20 颗，普通 RGB 接针计入该灯区。每个灯区分别计算渐变。

在 **灯效同步 → 同步设备** 选择目标，切到 **同步灯效** 编辑颜色和亮度，再点 **应用到设备**。CHERRY 页面也能单独应用整盘灯效。主板和键盘由 Rust 的 `hidapi` 直接控制，内存由服务经 PawnIO 访问。运行时无需 Aura SDK 或 OpenRGB。温度和转速传感器只提供读数。

侧栏和控制面板的 **外设** 区域只显示当前检测到的设备入口。各区域没有可显示的项目时，分组标题也会隐藏。CHERRY 和罗技键盘的灯效入口与 **键盘固件** 入口分别检测。

插拔 USB 设备后，桌面会根据 Windows 设备通知自动刷新，无需切换页面或安装硬件服务。为等待引导盘挂载，程序会在约 1 秒后再检查一次。如果没有收到通知，仍会按原有的 10 秒间隔定期检测。

打开同步页面后，程序根据 USB 枚举和服务只读检测核对设备，检测时不会发送颜色或切换模式。默认勾选可用的主板 ARGB 和内存。仅在识别到支持 RGB 的内存时显示内存卡片，服务验证后自动勾选。外设仅在已连接、可正常通信且未配置独立灯效时默认勾选。同步设备卡片按实际状态显示 **已连接**、**独立灯效** 或 **同步播放中**。手动勾选或取消的选择不会被后续状态轮询覆盖。USB 枚举明确未检测到对应外设时隐藏其同步卡片和同步页入口。**全选** 只选择当前可用且显示的设备，计数按当前显示的设备计算。服务检测命令与状态回传需使用配套新版桌面和服务。

设备显隐与默认勾选只在 **控制面板** 和 **同步设备** 页更新。进入 **同步灯效** 后固定保留上一页的选择；应用过程中的正在验证、失败、跳过或服务重连只更新操作状态，不改变同步预览及后续发送的目标。返回 **同步设备** 页时，立即根据最新缓存的检测结果核对设备，同时保留手动勾选或取消的选择。

| 设备 | 本机验证 | 输出边界 |
| --- | --- | --- |
| 主板 ARGB | `0B05:19AF`，固件 `AULA3-AR32-0309` 返回 3 路 ARGB、0 个固定灯区。逐路发送后确认机箱灯变成低亮度橙色 | 选择全部或 1、2、3 号接针，每路 1 至 120 颗，默认 20 颗。仅向固件报告的分区写入 |
| CHERRY MX 1.1 TKL | `046A:01BC` 恒亮已目视确认，原生呼吸和逐键模式已确认配置回读。逐键颜色尚未逐一目视核对 | 支持 ANSI 87 键逐键配色。同步呼吸和往返变色由服务逐帧发送整盘颜色。闪烁和沿灯珠渐变跳过键盘 |
| Logitech PRO X TKL RAPID | `046D:C35B`（固件 `U1 70.04.B0020`）只读探测、全盘恒亮及 3 秒释放恢复、顶部 5 个圆形键及特殊键多色标定、92 键左→右双色渐变均已实机目视确认 | 走标准 HID++ 4.2（`FF00:0002`）`0x8071` + `0x8081` 纯 RAM 软控，不写板载 Flash 也不碰 `0x8101`/`0x1B08` 磁轴配置。支持全部同步灯效（含闪烁、按物理坐标渲染的彩虹与沿灯珠渐变），并支持 92 键（87 主键 + 顶部 5 个发光圆键）独立逐键配色与独立持久化保存 |
| 内存 RGB | 两条 XPG DDR5 的蓝青色恒亮已通过独立程序回读与目视验证，桌面服务路径和关闭尚未单独实测 | 支持恒亮、呼吸、闪烁、彩色循环、彩虹、渐变和关闭，服务验证连接后默认勾选。仅在识别到两个匹配的 ENE 灯控设备后发送颜色 |
| Crucial Ballistix DDR4 RGB | 本机两条蓝青色恒亮已通过独立程序颜色回读与用户目视验证，桌面服务手动调色已确认 | 使用独立 Micron 协议，恰好两个已分配地址的设备通过校验才调色；呼吸、渐变和关闭待实机验收 |

### 双色渐变

在 **同步灯效 → 渐变** 中分别选中 **颜色 A**、**颜色 B** 后调色。预览与服务使用相同的 RGB 插值和亮度计算。旧版服务不识别渐变，请先通过新版桌面移除旧服务并重新安装。两种渐变均已通过模拟输出测试，尚未在实物上确认方向和流畅度。

- **沿灯珠渐变** 只发送一次。每路接针和每条内存各自从 A 开始，到 B 结束。内存固定为 8 颗，主板请按实际灯带长度设置每路灯珠数，只有 1 颗时显示 A。按控制器的灯珠顺序排列，若方向相反可对调两端颜色。
- **往返变色** 让同一帧的所有灯珠同步变色。一个周期从 A 到 B 再回到 A，速度从最低到最高对应 5 秒至 0.4 秒。CHERRY 独立页面的渐变使用此模式。

### 内存调色

闪烁、彩色循环和彩虹由服务逐帧生成，与主板共用动画时钟。闪烁和彩色循环整条同色，彩虹按每条内存配置的灯珠数分别生成，不受主板每路灯珠数影响。预览使用相同颜色计算。这三个效果已通过模拟输出测试，实物效果和流畅度仍待验收；需同时更新桌面端与后台服务，旧服务会跳过这三个内存效果。

勾选 **内存 RGB** 后选择恒亮、呼吸、闪烁、彩色循环、彩虹、渐变或关闭，点击 **应用到设备**。此操作不需要连接主板监控。服务在首次发送时回读两条内存的颜色；XPG 另校验直接模式，Ballistix 的模式命令寄存器不可用作状态回读。动态灯效期间复用已校验的设备，每帧仅更新实时颜色寄存器，帧间释放总线。若显示回读失败，部分灯珠可能已发生变化。

- 已登记两条 `AX5U6400C3232G-DBROG` 或两条 `BL16G32C16U4BL.16FE` 的配置，各自限制 SMBus 控制器和协议。需安装已匹配的 x64 PawnIO 2.2.0，库路径为 `C:\Program Files\PawnIO\PawnIOLib.dll`。库或模块的 SHA-256 不匹配时拒绝加载。
- 安装包将内存调色所需的签名模块放在 `modules/SmbusI801.bin`。模块来自[清单锁定的 LibreHardwareMonitor 版本](../vendor/LibreHardwareMonitor/manifest.json)。安装器会保留已有的更高版本 PawnIO，但其 DLL 若与上述校验值不符，内存调色仍会停用。
- 访问前获取 `Global\Access_SMBUS.HTP.Method` 互斥锁，按协议校验标识和配置，拒绝未知控制器。不写 SPD 或提交掉电保存。XPG 只使用已分配地址；Ballistix 页面检测只读，显式应用灯效时允许为已验证的共享灯控分配空闲独立地址。退出或重启后的颜色由硬件决定。
- 参考 [PawnIO I801 模块](https://github.com/namazso/PawnIO.Modules/blob/master/SmbusI801.p)、[OpenRGB ENE 识别](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/ENESMBusController/ENESMBusControllerDetect.cpp)与[颜色排列](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/ENESMBusController/ENESMBusController.cpp)。

#### XPG 实机调研记录（2026-12-05）

**两条内存均已实测变色。** 在 TX GAMING B860M WIFI 上，A、B 通道的 DIMM1 均为 XPG `AX5U6400C3232G-DBROG`，配置速率 6400 MT/s。[PawnIO I801](https://github.com/namazso/PawnIO.Modules/blob/dd4132968604785be4edb9d577a552a8e87d4af3/SmbusI801.p#L643-L770) 返回 PCI 标识 `8086:7F23`。实测只在两个地址获得匹配的 ENE 签名，不根据地址推断物理插槽。

| 本次地址 | 固件 | 灯珠数（`0x1C02`） | 首个分区（`0x1C13`） |
| --- | --- | --- | --- |
| `0x71` | `AUDA0-E6K5-0101` | 8 | `0x05` |
| `0x73` | `AUDA0-E6K5-0101` | 8 | `0x05` |

旧版只接受 `AUMA0` 系列并检查 `0x1C1B`，会跳过这两条内存。[OpenRGB 固件分类](https://github.com/CalcProgrammer1/OpenRGB/blob/7c0a47cd1f5826359fd044a15f469866e75d5024/Controllers/ENESMBusController/ENESMBusController.cpp#L124-L292)将这些旧候选归在主板或显卡分支。实测的 AUDA 固件使用 [V1 分区表和 V2 颜色区](https://github.com/CalcProgrammer1/OpenRGB/blob/7c0a47cd1f5826359fd044a15f469866e75d5024/Controllers/ENESMBusController/ENESMBusController.h#L32-L45)。现仅在 PCI 标识、两条内存型号、固件、灯珠数和首个分区均符合实测条件时调色。地址在 `0x70–0x76` 内动态识别。

独立程序分别发送了低亮橙色 `#401100` 和蓝青色 `#00B8FF`。两次均成功回读两条的直接模式和全部 48 个颜色字节（每条 `0x8100–0x8117`，按 R、B、G 排列）。橙色目视难以分辨，蓝青色由用户确认两条均已变色。没有测试掉电保持、关闭或通过桌面服务调色。

#### Ballistix 实机适配记录（2026-12-05）

在 TUF GAMING B660M-PLUS WIFI D4 上，WMI 识别到两条 `BL16G32C16U4BL.16FE`，I801 模块返回 PCI 标识 `8086:7AA3`。配置独立于主板风扇和 XPG 内存，服务重新校验料号、数量、PCI ID、16 字节签名及 Micron 标识后才接受调色。

- 检查已分配的 `0x39–0x3C`、`0x20–0x23` 地址。首次实机匹配 `0x39`、`0x3A`，地址不代表固定物理槽位。重启后可仅出现在共享地址 `0x27`：页面检测验证签名、Micron 标识和完整固件后即可识别，保持只读，不为显示“已连接”而分配地址。
- 两条 `0x1000–0x100F` 的完整固件字节均为 `Sep 01 2020\x0014:4`（16 字节）。仅接受该实测版本和 `0x1025` 或 `0x1030` 的 `Micron` 标识。每条按协议提供 8 颗逻辑灯珠，未沿用 XPG 的灯珠数、分区寄存器。
- 首帧设置八颗灯珠的效果颜色并选择恒亮 `0xCF`，随后写入 R、G、B 三个独立颜色区 `0x8300–0x8307`、`0x8340–0x8347`、`0x8380–0x8387`。后续帧仅更新这三个颜色区。不写 SPD 或持久保存；地址分配仅在下述显式初始化阶段执行。
- 实机 `0x820F` 在恒亮生效后仍返回 `0x00`，不能用于证明模式设置失败或成功。首次试色因此提前退出，只点亮第一条；核对颜色字节和用户目视结果后，改为回读每条全部 24 个颜色字节。
- 经用户授权发送 `#00B8FF`，两条共 48 字节回读一致，进程退出码为 0；重新打开设备再次读取仍一致。此前用户确认两条均亮起且颜色一致，并授权保留该颜色。呼吸、渐变和关闭仍待实机验收。

**重启后的地址初始化（2026-12-05 补全）**：用户重启并在主板启用 Aura 后，外接风扇和泵头 ARGB 恢复可控，内存却报告识别到 0 条。只读实测确认独立地址均无匹配设备，而 `0x27` 返回同一已验证固件。旧实现缺少开机地址分配，不能靠之前一次识别到的地址跨重启使用。

- 只有显式应用内存灯效才初始化地址。先重新核对 WMI 料号及数量、PCI ID、共享设备签名、Micron 标识和固件；在同一 SMBus 互斥锁内，只将明确返回 PawnIO “不存在设备”（Win32 433）的候选地址视为空闲。未知设备即使签名不匹配也算占用；超时等其他错误会中止，不当作空闲。
- 按 Micron 协议尝试四个槽位选择值 `0–3`，向共享设备写 `0x82EE`（选择值）、`0x82EF`（空闲目标地址左移一位）、`0x82F0=0xF0`（地址分配）。不能因为只装两条就只检查 `0–1`。每次分配后重新验证新地址，最后必须恰好发现两条匹配设备且共享地址不再响应，才允许发送颜色；颜色帧不重复初始化地址。
- 本次实机选择值 `0`、`2` 没有设备，选择值 `1`、`3` 分别成功分配并验证 `0x3A`、`0x3C`。随后蓝青色写入退出码为 0，两条共 48 字节回读一致，重新打开后仍一致。用户确认两条蓝青色恢复，随后手动应用灯效并确认可控。新版安装服务后再次完整重启、页面自动检测及首次应用流程仍需验收。

协议参考固定版本的 [OpenRGB Crucial 探测和四槽位地址分配](https://github.com/CalcProgrammer1/OpenRGB/blob/7c0a47cd1f5826359fd044a15f469866e75d5024/Controllers/CrucialController/CrucialControllerDetect.cpp)与[颜色及恒亮命令](https://github.com/CalcProgrammer1/OpenRGB/blob/7c0a47cd1f5826359fd044a15f469866e75d5024/Controllers/CrucialController/CrucialController.cpp)。本项目将地址分配限制在显式应用操作，不纳入页面只读检测。

#### 复测和 UAC 范围

1. **独立诊断需要 UAC。** 普通权限下从仓库根目录执行 `cargo build --locked --offline -p mdc-core --example rgb_test`。退出其他灯控软件后，在管理员 PowerShell 的仓库根目录执行下方命令，保留标准输出、错误和退出码。无需安装 MyDeviceCenter 服务。

   ```powershell
   $log = "target\dram-probe-$(Get-Date -Format yyyyMMdd-HHmmss)"
   $p = Start-Process -FilePath '.\target\debug\examples\rgb_test.exe' -ArgumentList '--probe-memory' -WorkingDirectory $PWD.Path -NoNewWindow -Wait -PassThru -RedirectStandardOutput "$log.out.log" -RedirectStandardError "$log.err.log"
   $p.ExitCode | Set-Content "$log.exit.log"
   Get-Content "$log.out.log","$log.err.log","$log.exit.log" -Encoding UTF8
   ```

   探测先核对 I801 的 PCI 标识，再检查匹配协议的灯控地址（XPG 为 `0x70–0x76`；Ballistix 为 `0x39–0x3C`、`0x20–0x23`，并只读检查共享地址 `0x27`）。签名全部匹配后才写寄存器指针来读取固件和必要配置。无颜色、模式、保存或地址变更指令，不访问 SPD。Ballistix 的退出码 0 可表示两条独立设备均已验证且共享地址无响应，也可表示型号、控制器及共享灯控均已匹配，后者日志明确提示“待应用灯效时分配独立地址”。诊断不会改变灯效或地址。独立设备额外打印模式寄存器原始值及三个颜色区；模式原始值不代表已解码的当前模式。

2. **独立试色需要 UAC。** 仅在确认允许更改灯效并保留测试色时，从仓库根目录执行 `.\target\debug\examples\rgb_test.exe --solid memory 00B8FF`。该命令只操作内存。回读成功后仍需目视确认。安装或更新 MyDeviceCenter 服务也需要 UAC，已安装新版服务后前台调色无需提权。
3. **冲突排查。** 若 LightingService 正在运行，临时停止和恢复它可能需要 UAC。若所有地址均失败，检查日志中的驱动错误和总线占用。XPG 仍不执行 [OpenRGB ENE 探测流程](https://github.com/CalcProgrammer1/OpenRGB/blob/7c0a47cd1f5826359fd044a15f469866e75d5024/Controllers/ENESMBusController/ENESMBusControllerDetect.cpp#L145-L205)中的共享地址重映射；Ballistix 仅按上述已验证 Micron 流程在应用灯效时分配地址。

### 服务冲突与停止行为

当 LightingService 正在运行时，应用跳过主板与内存输出并报告原因，仍可单独向 CHERRY 发送灯效。可在 Windows 服务管理器临时停止 LightingService，结束直连后按原状态恢复。若未安装该服务则无需此步骤。应用只查询服务状态，主板写入还需取得 `Global\asusaurausb` 互斥锁。避免与其他灯光控制工具同时操作同一设备。

主板采用运行时直接模式，不发送保存配置或关机灯效命令。在 **灯效同步 → 同步灯效** 点击 **应用到设备** 后，服务会将已勾选的同步设备与灯效持久化到 `%ProgramData%\MyDeviceCenter\lighting.json`，关闭窗口后继续运行，重启服务或开机后自动重新应用。Logitech PRO X TKL RAPID 独立页面（整盘灯效或 92 键逐键配色）单独持久化到 `%ProgramData%\MyDeviceCenter\logitech-keyboard.json`，CHERRY MX 1.1 TKL 独立页面（整盘灯效或 87 键逐键配色）也拥有独立后台通道并将界面草稿记录到 `%ProgramData%\MyDeviceCenter\cherry-keyboard.json`（因 CHERRY 硬件本身保存静态/逐键设置，服务开机与拔插不会重复刷写 CHERRY 硬件存储）：未勾选同步时，对任一键盘独立页面的设置、启停均不会打断或覆盖主板 ARGB 与内存的同步播放及 `lighting.json`；若勾选 **参与灯效同步**，则在同步期间由统一时钟驱动，动态同步动画期间键盘意外拔插后均支持重连自动重新加入动画。重新打开桌面会同步显示已保存的灯效配置与当前播放状态（只读探测不会抹掉开机自动应用的结果或失败提示）。**停止发送** 仅结束当前播放并释放句柄，不会清除已保存的自动应用配置，设备可能保留最后一帧。同步呼吸使用服务的同一个单调时钟，每个周期从设定亮度降到全灭再回升。各设备共用每帧的颜色，USB 和 SMBus 顺序发送会有短暂延迟。单个设备失败后，其他设备可继续播放。

主板 ARGB 的 USB 写入成功只能确认数据已发送，无法回读灯珠颜色。为应对系统初始化或睡眠期间控制器复位，服务启动约 10 秒后会单独补发一次已选主板接针的灯效，收到系统唤醒通知后也会等待约 2 秒再补发。静态效果会显示“已补发”，动画会重新打开主板接口并沿用原来的播放进度。补发不重写内存或键盘配置。**停止发送** 会取消待执行的补发，重新应用同步灯效后按新配置处理唤醒。

同步呼吸和往返变色由服务逐帧向 CHERRY 发送整盘颜色，连续相同的帧只发送一次。三类设备的实际同步效果尚待目视验证。

### CHERRY 逐键配色与原生呼吸

在 **CHERRY 键盘 → 逐键配色** 编辑会退出键盘同步。选择颜色后点击键帽，或批量选用 WASD、方向键、全部。亮度作用于整张色表。点击 **应用到键盘** 发送整张色表，未上色的键保持熄灭。**撤销** 可恢复上一步编辑，**清空** 可重置编辑区。

本机 `046A:01BC` 的 USB 版本字段为 `0102`。依据 [CHERRY Utility 3.12 设备表](https://github.com/0n113/cherry-utility-linux/blob/4c6cd683bee172bd08336022acade8e17c9ce48b/cherryctl/data/devices.json#L1090-L1131)和 [Evision 灯效协议记录](https://github.com/0n113/cherry-utility-linux/blob/4c6cd683bee172bd08336022acade8e17c9ce48b/docs/evision-devices.md#L37-L100)，结合本机读取的出厂键位和灯位索引，已将 87 个键帽映射到 126 个槽位。应用前核对灯位索引，服务只接收 87 个 RGB 值。发送时选择自定义模式 `0x08`，将 378 字节 RGB 表分为 7 个 54 字节的 `0x0B` 报告，用 `0x01` 和 `0x02` 开始和结束传输。不会改写键位或宏。

2026-12-05 实机测试中，键盘响应了全部 7 个颜色包，随后读回模式 `0x08`、亮度档 4。测试色为 Esc 红色、WASD 绿色、方向键蓝色，其余按键蓝灰色。约 10 秒后恢复并读回恒亮 `#FF4400`。这里确认的是报文和模式，无法从该机型的 `0x1B` 灯位索引读回逐键 RGB。恢复恒亮不会恢复原自定义色表。

以下命令只读取灯效配置，不改变模式或颜色。

```powershell
cargo run --locked -p mdc-core --example rgb_test -- --probe-keyboard
```

实测 `0x05` 读取偏移 0 的 9 字节灯效配置及偏移 `0x15` 的背光关闭标志。切到原生呼吸 `0x02` 后，灯控接口 5 秒内没有主动报告。随后 16 秒共采样 104 次，亮度档始终为 4、延时档为 2、关闭标志为 0。测试后已恢复原恒亮设置。

延时档没有给出以秒为单位的周期。已查到的配置和[事件说明](https://github.com/0n113/cherry-utility-linux/blob/4c6cd683bee172bd08336022acade8e17c9ce48b/docs/evision-devices.md#L172-L177)也没有提供瞬时亮度、渐亮或渐暗方向、相位计数或固定起播点。请求得到回复的时刻不能当作亮度峰值或谷底。现有同步呼吸继续采用服务共同时钟，不需要人工校准。

### Logitech PRO X TKL RAPID 实机适配记录（2026-12-06）

- **设备识别与只读探测**：本机 `046D:C35B`（版本 `7004`，HID++ `4.2`，产品名 `PRO X RAPID`，固件 `BL2 41.02.B0016` / `U1 70.04.B0020`，配列 `1` US ANSI）。仅打开厂商 HID++ 20 字节长报告集合（`UP=0xFF00, U=0x0002`, Report ID `0x11`, Device Index `0xFF`），从不触碰键盘输入集合（`MI_00`）或多媒体集合（`MI_01`）。运行时通过 `IRoot (0x0000)` 动态解析 `0x8071`（`rgbEffects`, v4，本机索引 `0x06`，Cluster 0 含 6 种效果）与 `0x8081`（`perKeyLighting2`, v0，本机索引 `0x07`），并核对 3 页 `0x8081` 灯区位图（共报告 100 个区号：`1–79`、`97–111`、`150`、`152–155`、`254`）。
- **纯 RAM 软控与板载保护**：实机确认仅发送 `0x8071` `fn5 [01 03 00]` 获取软控权并将 Cluster 0 切到 RAM 静态模式（`fn1`, `effectId = 0x0001`, `byte 12 = 0x01`），即可直接通过 `0x8081` 渲染全盘 92 颗 LED 并在 `frameEnd (fn7, persistence = 0)` 原子刷屏；**无需切换 `0x8101` 宿主模式，也绝不写入 `0x8101` Flash 文件或 `0x1B08` 磁轴配置**。静态/逐键帧实测保持超过 3 分钟无超时回退；发送 `0x8071` `fn5 [01 00 00]` 后立即恢复键盘原板载灯效。
- **92 个物理灯位实机标定**：多色分组点亮目视确认——顶部 5 个发光圆形键依次为亮度 `150`、上一曲 `155`、播放/暂停 `152`、下一曲 `154`、静音 `153`；主键区 `\|` 为 `46`、`FN` 为 `111`、`Menu` 为 `98`；其余 84 个标准 ANSI TKL 按键遵循 `HID Usage - 3`（主键）与 `HID Usage - 0x78`（修饰键）。左上角 `G` 标、顶部第 1 个圆形游戏模式键、右上角机械音量滚轮不带 RGB 发光，`CAPS LOCK` 为硬件独立白色指示灯，固件冗余区号（`47`、`97`、`99–103`、`254`）无物理 LED。全盘 92 键左→右双色渐变（`#B03000` → `#0090B0`）目视确认全部 92 颗灯位位置和过渡顺序一致，单帧 21 包约 46 ms（全盘同色 9 包约 18 ms），遇到 `0x08 BUSY` 背压时自动退避重试。
- **拔插/重置自动恢复与硬件状态自动同步**：服务后台通过单一串行 watcher 同时跟踪罗技与 CHERRY 的 USB 拔插与硬件状态（进入任一键盘页时静默唤醒即时刷新，不提供多余的手动同步按钮，且页面停留期间若检测到键盘断开会自动暂停禁用编辑与写入操作，重连后自动恢复）。重连时严格按「判定计划 → 有生效计划则先恢复纯 RAM 灯效 → 再回读最终硬件状态 → 原子发布」串行执行，避免读取与自动恢复抢句柄或闪现板载中间态。罗技页面自动展示 `0x8071 fn5` 接管状态与 `0x8040 fn1` 硬件亮度（`0%` 时提醒；受协议限制 `0x8081`/`0x8071` 无法反读板载颜色）；CHERRY 页面自动只读同步 `0x05` 硬件模式、亮度档与背光开关状态（空闲无覆盖且本地无未保存草稿时同步到预览，物理关灯时提醒）。
- **冲突检测**：只读查询 `LGHUBUpdaterService`、`logi_lamparray_service` 服务状态与当前用户会话的 Windows 动态光效开关（`HKCU\Software\Microsoft\Lighting` 及其设备子项），用于灯效页冲突提醒及快捷跳转 Windows 动态光效设置页（`ms-settings:personalization-lighting`），绝不主动停止或修改第三方服务与系统设置。协议参考 Logitech 公开 HID++ 2.0 规格（`x8071_rgbeffects_v4` / `x8081_perkeylighting_v0` / `x8040_brightnesscontrol_v1`）及开源社区记录（Solaar、OpenRGB、logirgb）。

以下命令只读取 `046D:C35B` 协议特性与灯区位图，不改变模式或灯光：

```powershell
cargo run --locked -p mdc-core --example rgb_test -- --probe-logitech
```

### 协议与复测

本机 CHERRY 的两个厂商集合都有 `FF1C:0092` 用途。仅选报告 ID 为 4、含 63 字节负载的集合，跳过 9 字节短报告和普通键盘输入集合。本机 `0B05:19AF` 主板使用 `FF72:00A1` 的 65 字节报告。打开后核对固件和配置表，再按分区发送颜色，每包最多 20 颗。协议参考 OpenRGB 的 [ASUS USB 传输](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/AsusAuraUSBController/AsusAuraUSBController/AsusAuraUSBController.cpp)、[主板分区](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/AsusAuraUSBController/AsusAuraUSBController/AsusAuraMainboardController.cpp)和 [CHERRY 模式报文](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/CherryKeyboardController/CherryKeyboardController.cpp)。

下面两条命令会实际改变灯光。按需单独运行，主板测试会依次点亮固件报告的固定灯区和各接针前 20 颗灯珠。普通测试不会执行这些操作。

```powershell
cargo run --locked -p mdc-core --example rgb_test -- --cherry-cyan
cargo run --locked -p mdc-core --example rgb_test -- --board-then-strips
```

## 验证方式

```powershell
cargo test --locked -p mdc-desktop startup_requires_explicit_opt_in
cargo test --locked -p mdc-service
```

管道测试默认使用内置报告。可将环境变量 `MDC_TEST_REPORT` 指向本地保存的单份 `mdc-cli board 0` JSON 报告，回放真实字段。回放不触发 UAC，也不写硬件。

安装并启动服务后，先断开其他主板监控会话，再用普通 PowerShell 运行以下只读检查。此命令不会请求 UAC。退出码为零表示收到两份已提权的传感器报告，具体可用通道仍取决于硬件。

```powershell
$p = Start-Process -FilePath .\target\release\mdc-desktop.exe -ArgumentList '--check-board' -Wait -PassThru
$p.ExitCode
```

常规测试和 `--smoke-test` 不写入风扇或灯光。设备调节属于实验功能，自动测试无法确认物理风扇响应、恢复效果或灯珠颜色。
