# 主板监控与设备调节

## 安装服务与连接主板

完整解压便携包，或从源码运行 `.\scripts\fetch-lhm.ps1` 和 `.\scripts\build-desktop.ps1 -Release`。正常打开桌面，在 **监控与服务** 点击 **安装服务** 并确认管理员提示。安装程序将 `mdc-desktop.exe` 和已有的硬件组件复制到 `%ProgramFiles%\MyDeviceCenter Service`，将 `MyDeviceCenter` 注册为随系统自动启动的 LocalSystem 服务。Windows 服务控制管理器以 `--service` 参数启动该副本。服务进程不创建窗口。取消安装仍可查看基础读数。已安装但停止时，可点击 **启动服务**。

桌面启动时自动连接已运行的服务。安装或启动服务后也会自动连接。同一时间只接受一个主板监控会话，其他窗口会等待通道释放并自动重试。点击 **停止监控** 或 **取消等待** 后，本次桌面会话暂停自动连接，可点击 **启用主板监控** 恢复。退出桌面会结束本次采集，灯光可继续独立运行。

服务运行或已停止时，均可在 **监控与服务** 点击 **移除服务**。确认移除并批准管理员提示后，服务会停止采集和灯效发送，交还风扇控制并移除服务文件。桌面程序和自定义色板会保留。

从旧版双 EXE 升级或补装组件时，可在新版桌面中先移除服务，再安装服务。也可以关闭桌面，在管理员 PowerShell 中从新版便携包目录运行以下命令。等待移除完成后再安装，以免两个进程同时操作服务目录。

```powershell
foreach ($action in '--uninstall', '--install') {
    $p = Start-Process -FilePath .\mdc-desktop.exe -ArgumentList $action -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "$action 失败，退出码为 $($p.ExitCode)" }
}
```

- 解压便携包时保留 EXE 旁的 `target/LibreHardwareMonitor-0.9.6.zip`。源码构建可用 `.\scripts\fetch-lhm.ps1` 准备此文件。缺少文件时主板监控不可用，HID 灯光仍可独立使用。采集端会在加载前校验 SHA-256。
- 服务依赖 Windows `Winmgmt` 服务以保证开机启动顺序。启动后会自动加载已保存的风扇配置（`%ProgramData%\MyDeviceCenter\fans.json`）与灯效同步配置（`%ProgramData%\MyDeviceCenter\lighting.json`）；若风扇配置处于生效状态，后台会持续维持风扇调速；若存在已保存的灯效配置，服务启动时自动重新应用（对开机初期尚未就绪的设备进行短时重试）。移除服务会停止采集并交还风扇控制，但保留配置与自定义色板。PawnIO 的安装与驱动状态需单独检查。

## 风扇调节

1. 确认主板监控已连接，核对温度读数、对应通道的实时转速与硬件当前 PWM。避免与其他调速软件同时控制同一通道。
2. 在 **风扇调节** 中点击 **安静**、**标准**、**加速** 或 **全速**，会立即对全部具备有效温度、正转速和控制接口的通道生效（自动跳过只读或空载通道）。
3. 选中某一路风扇后，拖动曲线节点、切换 **固定转速** 或调整固定占空比，会自动切到 **自定义** 并立即对当前风扇生效；在曲线底部勾选 **CPU**、**GPU** 或 **主板** 温度源时，曲线以已勾选温度源中的最高温度为准，修改温度源和加减速时间不会切换预设。点击 **恢复主板自动控制** 可交回全部已接管风扇的控制权。

TX GAMING B860M WIFI 和 TUF GAMING B660M-PLUS WIFI D4 的控制面板与调节页均按[固件风扇表](asus-fan-mapping.md)显示华硕原名，具名接口即使是 0 RPM 也会显示，未适配的主板保留传感器名称或编号：

- **TX GAMING B860M WIFI**（`Nuvoton NCT6701D`）：`CPU Fan`、`Chassis Fan 1` 至 `Chassis Fan 3` 和 `AIO Pump` 有独立控制记录（控制索引 0、1、2、3、6）；`CPU Optional Fan` 只显示转速；原第 5 路（索引 4）桌面隐藏，`mdc board` 仍保留原始读数。
- **TUF GAMING B660M-PLUS WIFI D4**（`Nuvoton NCT6798D`）：`CPU Fan`、`Chassis Fan 1` 至 `Chassis Fan 3` 和 `AIO Pump` 有独立控制记录（控制索引 0、1、3、4、5）；`CPU OPT Fan` 只显示转速；原第 7 路（索引 6）桌面隐藏，`mdc board` 仍保留原始读数。

当前写入范围限于已适配主板对应的 Super I/O 芯片与上述控制索引。控制请求范围为 0% 至 100%，并尊重接口的最低值。CPU 包温达到 75 °C 时下限升至 75%，达到 85 °C 时请求全速。这些是本程序的保护阈值。

服务在后台持有当前 `FanConfig` 并持久化到 `%ProgramData%\MyDeviceCenter\fans.json`（桌面端启动时只读加载，修改统一经命名管道交由服务落盘）。只要服务运行且配置处于启用状态，关闭桌面窗口不会释放风扇控制；点击 **恢复主板自动控制** 或停止/移除服务时，采集脚本会调用 LibreHardwareMonitor 的 [IControl.SetDefault](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/IControl.cs) 交回全部已接管风扇的控制权。如果界面提示配置未保存，当前服务仍会执行恢复自动控制的请求，但下次启动可能重新加载旧配置。进程被强制终止时无法保证清理代码执行。首次使用应在现场观察温度与转速，确认恢复自动控制有效。

## 添加设备适配

设备配置随程序编译。新增适配后需同步更新桌面端和已安装的服务。风扇、内存和 USB 灯控独立识别，某一项匹配不会授予其他设备的写入权限。

- **主板风扇**　在 [风扇配置表](../crates/core/src/board/profiles.rs) 中登记完整板名和别名、芯片、LHM 设备路径及按原始索引排列的接针。没有接针的槽位用 `None`，只读接针保留名称并从 `controls` 排除。新板可先用空控制列表核对测速，再加入经验证的独立控制索引。仅当芯片具有相同的异常读数特征时才设置 `failed_vcore`。
- **只读回退**　服务将内置配置传给采集脚本。型号、芯片或控制接口不匹配时，桌面显示只读原因和实际转速，服务拒绝调速请求。即使旧服务报告了控制索引，桌面也会按当前配置重新核对。读不到温度或转速时不会应用曲线。
- **内存灯效**　在 [内存配置表](../crates/core/src/dram/profiles.rs) 中登记料号、数量、灯珠数、控制器、允许的 PCI ID 和协议。料号与数量必须唯一匹配。桌面仅根据 WMI 显示候选配置，服务重新识别并校验控制器后才会探测灯控设备。
- **新增驱动或协议**　[SMBus 接口](../crates/core/src/dram/smbus.rs) 封装总线读写、驱动加载和模块校验。新增控制器还需在打包脚本中准备对应模块。服务安装和卸载时从配置表收集模块名。采用新寄存器布局的灯控设备可参考 [ENE 实现](../crates/core/src/dram/ene.rs)，实现 [Protocol](../crates/core/src/dram.rs) 的设备探测和帧输出。静态渐变和动画按匹配配置生成颜色。

运行 `cargo test --workspace --locked --all-targets` 检查型号隔离、采集脚本、模拟总线和灯效输出。模拟测试不能确认真实接线或灯珠顺序。

## 原生灯光与实测范围

在 **灯效同步 → 同步设备** 选择目标，切到 **同步灯效** 编辑颜色和亮度，再点 **应用到设备**。CHERRY 页面也能单独应用整盘灯效。主板和键盘由 Rust 的 `hidapi` 直接控制，内存由服务经 PawnIO 访问。运行时无需 Aura SDK 或 OpenRGB。温度和转速传感器只提供读数。

打开页面后先根据 USB 枚举和服务只读检测核对设备，不会为检测设备发送颜色或切换模式。默认勾选可用的主板 ARGB 和内存（其中仅当识别到支持 RGB 的内存时才显示内存卡片，经服务验证后自动勾选）；外设仅在已连接时显示，且仅在已连接、可正常通信且未配置独立灯效时默认勾选（未连接、无法通信或已配置独立灯效时不自动勾选）。同步设备卡片不再显示易产生歧义的 **已发送**，改为按实际状态显示 **已连接**、**独立灯效** 或 **同步播放中**。手动勾选或取消的选择不会被后续状态轮询覆盖。USB 枚举明确未检测到对应外设时隐藏其同步卡片和同步页入口（侧边栏与控制面板外设区在当前无外设连接时保留展示最近一次连接成功的已支持外设，仅从未连接过已支持外设时才兜底显示未连接的 CHERRY 键盘作为示例）；未知、检测失败或未连接的设备不会默认勾选。**全选** 只选择当前可用且显示的设备，计数按当前显示的设备计算。服务检测命令与状态回传需使用配套新版桌面和服务。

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
- `scripts/fetch-lhm.ps1` 下载后自动提取 `target/SmbusI801.bin`。已有 LibreHardwareMonitor 0.9.6 ZIP 时可以单独运行 `scripts/prepare-smbus.ps1`。便携包包含该模块和原始 ZIP，不会安装驱动。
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

本机 CHERRY 的两个厂商集合都有 `FF1C:0092` 用途。仅选报告 ID 为 4、含 63 字节负载的集合，跳过 9 字节短报告和普通键盘输入集合。主板使用 `FF72:00A1` 的 65 字节报告。打开后核对固件和配置表，再按分区发送颜色，每包最多 20 颗。协议参考 OpenRGB 的 [ASUS USB 传输](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/AsusAuraUSBController/AsusAuraUSBController/AsusAuraUSBController.cpp)、[主板分区](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/AsusAuraUSBController/AsusAuraUSBController/AsusAuraMainboardController.cpp)和 [CHERRY 模式报文](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/CherryKeyboardController/CherryKeyboardController.cpp)。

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
