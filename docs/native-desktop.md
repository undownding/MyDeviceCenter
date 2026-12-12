# MyDeviceCenter 原生桌面

Windows 桌面入口是 `mdc-desktop`。GPUI 0.2.2 负责绘制整个窗口，包含顶部标题栏、导航、页面和弹层。本文记录迁移决策、运行方式和验收标准，末尾的检查表供每次发布时执行。

## 构建与运行

在 Windows 上安装支持 Rust 2024 edition 的工具链和对应的链接器。在工作区根目录打开 PowerShell，执行以下命令。工作区默认成员是 CLI，因此单独运行 `cargo run` 会进入命令行程序。

```powershell
.\scripts\build-desktop.ps1 -Release
.\target\release\mdc-desktop.exe
```

去掉 `-Release` 可构建调试版。若设置了自定义 Cargo 输出目录，以脚本打印的 EXE 路径为准。Release 构建需要 Windows SDK 的 `fxc.exe` 编译 GPUI 着色器。可以将 `GPUI_FXC_PATH` 指向编译器文件。未指定时，构建脚本会先检查工作区的 `target/tools/fxc/fxc.exe`，再交由 GPUI 查找。

## 构建 Windows 安装包

安装 [Inno Setup 7](https://jrsoftware.org/inno-setup/downloads)（含简体中文语言文件），在工作区根目录运行以下命令。脚本会校验依赖、构建 Release，并使用 Cargo 中的桌面版本号生成 `target/release/MyDeviceCenter-<版本>-x64-Setup.exe`。自定义编译器位置可用 `-Iscc` 参数或 `ISCC_PATH` 环境变量指定；也支持 PATH 和工作区的 `target/tools/inno/ISCC.exe`。

```powershell
.\scripts\package-desktop.ps1
```

[依赖目录](../vendor/LibreHardwareMonitor/)已包含主板采集和内存调色需要的文件。打包直接校验本地文件，构建和运行期间均无需下载 LibreHardwareMonitor。Rust 将[版本和校验清单](../vendor/LibreHardwareMonitor/manifest.json)嵌入 EXE。

| 文件（相对安装目录） | 用途 |
| --- | --- |
| `mdc-desktop.exe` | GPUI 桌面及 Windows 服务入口，无需 WebView2。 |
| `libs/*.dll` | 主板采集使用的 .NET 程序集，加载前校验同一份字节。 |
| `modules/SmbusI801.bin` | 内存调色用的已签名模块，由独立安装的 PawnIO 驱动加载。 |
| `licenses/*.txt` | 第三方组件来源、版权及许可声明。 |

服务以 LocalSystem 运行。安装器验证目标路径、创建受保护目录，并将安装路径写入 `HKLM\Software\MyDeviceCenter\InstallDir`。普通用户可读取和运行程序。请通过安装包测试服务注册，开发版不能直接注册为系统服务。命令行诊断可从工作区根目录运行 `cargo run -p mdc-cli -- board`。

开发时可用 `.\scripts\prepare-board.ps1` 准备可选的 `design/assets/board.png`，该图不随安装包分发，缺图时使用内置矢量图。

无参数启动时，桌面先获取当前 Windows 会话的命名互斥锁，再初始化 GPUI。重复启动会查找带有应用标记的主窗口，必要时还原窗口并请求前台激活。服务入口 `--service`、管理命令 `--install`、`--register-stopped`（升级时保留已停止状态）、`--start`、`--uninstall` 和诊断命令 `--check-board`、`--smoke-test` 均独立运行。

## PawnIO 离线安装

仓库保留[原版签名安装程序及再分发说明](../vendor/PawnIO/)。[安装脚本](../installer/MyDeviceCenter.iss)在编译和解包后分别核对 SHA-256。升级依赖时，请对照 [PawnIO 发布页](https://github.com/namazso/PawnIO.Setup/releases)和 [WinGet 清单](https://github.com/microsoft/winget-pkgs/tree/master/manifests/n/namazso/PawnIO)核实版本、签名和摘要，并复核[内存调色的 DLL 校验值](../crates/core/src/dram/smbus.rs)。请保持官方安装程序原样，不要拆出驱动文件分发。

首次安装默认勾选 `pawnio`，可用 `/MERGETASKS="!pawnio"` 跳过。安装器核对卸载项版本、驱动服务和 DLL。组件齐全且版本不低于内置版本时，隐藏该选项。缺少驱动或检测到旧版时，勾选后会在配置硬件服务前从临时目录执行 `PawnIO_setup.exe -install -silent`。无法确认已有版本、组件冲突或安装失败时会提示用户，保留桌面和其他服务功能。卸载 MyDeviceCenter 不会卸载 PawnIO。

无人值守安装可使用 `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG`。硬件服务配置失败返回 `12`，PawnIO 安装或验证失败返回 `13`。驱动要求重启时，交互安装显示重启提示，静默安装返回 `3010`。此时只注册需要的硬件服务，待系统重启后自动启动。

## 在源码仓库更新 LibreHardwareMonitor

在工作区根目录用 PowerShell 运行下列命令之一。只有维护依赖时需要执行。

| 命令 | 用途 |
| --- | --- |
| `.\scripts\update-lhm.ps1 -Latest -Check` | 预览最新稳定版，下载并验证候选文件，保留当前 vendor 目录。 |
| `.\scripts\update-lhm.ps1 -Latest` | 更新到最新稳定版。 |
| `.\scripts\update-lhm.ps1 -Version 0.9.6` | 指定版本，版本号可带 `v` 前缀。也可加 `-Check`。 |
| `.\scripts\update-lhm.ps1` | 按当前清单恢复缺失或损坏的 DLL 和模块。加 `-Offline` 时只读取 `target/LibreHardwareMonitor-<版本>.zip`。 |
| `.\scripts\verify-lhm.ps1` | 仅检查仓库中的文件集合和 SHA-256，无需 ZIP 或网络。 |

更新脚本优先使用已登录的 GitHub CLI，也能直接访问公开 API。脚本按清单中的文件名选择 .NET Framework 发布包，并在读取程序集之前核对 GitHub 发布的 SHA-256。若上游未提供摘要，先独立核实 ZIP 的 SHA-256，再使用 `-Version <版本> -Sha256 <64位十六进制摘要>`。同一版本的摘要若与已提交的记录冲突，脚本会停止。

脚本在独立的 Windows PowerShell 5.1 进程中遍历程序集引用，按依赖顺序加载，验证采集入口并提取清单列出的嵌入模块。验证不打开硬件。变更版本时会重新生成清单并同步上游许可文件。验证通过后才会替换目录，旧目录保存在脚本打印的 `target/lhm-*/previous` 路径下。原有 `fetch-lhm.ps1` 仍可用于恢复锁定版本。

如果采集入口加载失败，更新会中止。依赖库的其他类型加载失败时，脚本会显示警告。例如，0.9.6 发布包中的 `RAMSPDToolkit-NDD` 引用了 `BlackSharp.Core 1.0.4.0`，随包提供的是 1.0.7.0。当前主板采集入口可通过加载测试，测试未覆盖这些类型的硬件功能。

提交前检查 `git status` 和清单差异，尤其是新增或移除的 DLL、第三方版本及许可声明、PawnIO 模块变化。重新运行工作区测试和安装包构建，并在已适配的硬件上复核传感器、风扇控制和内存灯效。将清单、二进制文件与许可声明一起提交。

## 从 WebView2 迁移到 GPUI

旧版由 GPUI 创建外层窗口，Wry 在子窗口中承载 WebView2。GPUI 的顶层合成画面曾遮住子窗口，导致页面能收到数据，用户看到的却是黑屏。原生版移除这层嵌套，桌面进程内的交互、布局和绘制统一由 Rust 与 GPUI 处理。旧版为此设置的 `GPUI_DISABLE_DIRECT_COMPOSITION` 不再是启动条件。

- **顶部单行栏** 使用 `TitlebarOptions.appears_transparent` 为自绘标题栏留出空间。标题栏高 38 像素，产品标识、14 像素标题和窗口按钮共用一行。通过 `WindowControlArea` 区分拖动区与最小化、最大化或还原、关闭区域，避免拖动窗口时触发按钮。
- **页面与弹层** 由 GPUI 元素绘制。导航、风扇模式、灯效、颜色和键盘预览等交互使用 Rust 内存状态。设计稿中的 HTML、CSS 和 JavaScript 保留在 `design/` 作视觉对照，桌面端无需加载这些文件。
- **资源** 通过 GPUI 资源接口提供图标。主板图作为可选文件读取，缺失时依然能够进入控制面板。

## 采集与权限

采集任务在后台运行，通过 `async_channel` 把 Rust 类型传入界面。界面接收结果后更新状态并请求重绘，无需向网页注入脚本。

| 来源 | 传给界面的类型 | 主要信息 |
| --- | --- | --- |
| `mdc_core::Monitor::snapshot` | `Snapshot` | CPU、内存、磁盘和 NVIDIA 显卡的读数 |
| `mdc_core::probe::run` | `probe::Report` | 主板、BIOS、内存速率、PawnIO 状态、ASUS 接口及 Aura 和 CHERRY HID 枚举结果 |
| 服务按需启动的主板采集进程 | `board::Report` | 风扇策略、CPU 包温、主板温度、转速及电压，以实际可读通道为准 |

主窗口按 `asInvoker` 启动。**监控与服务** 页面负责服务管理、主板连接和诊断。只有显式安装、启动或确认移除服务时才调用 `runas`。参见[服务管理](hardware-controls.md)。

服务创建两条拒绝远程访问的本地命名管道，允许本机交互用户读写数据。客户端通过 Windows 服务管理器核对服务端 PID。协议使用带长度上限的 JSON 帧。服务在桌面连接主板监控或启用风扇控制时运行 LHM 采集，按实时反馈计算并校验各通道的占空比。桌面断开后，已启用的曲线继续生效。没有启用曲线时，断开监控会结束采集。灯光管道接受查询、只读检测、应用和停止指令。更新时请同时升级桌面和服务，旧版主板管道的数据格式与新版不兼容。

服务在同一播放线程用单调时钟驱动原生同步灯效。内存通过 PawnIO 调色，按配置选择 XPG ENE 或 Crucial Micron 协议，每帧结束后释放 SMBus 互斥锁。关闭桌面不会停止原生动画，服务重启后会恢复已保存的风扇和原生同步配置。桌面扩展设备与服务共用灯效计算逻辑，由用户会话中的工作线程分别负责 Windows LampArray 和本机 OpenRGB SDK 输出。扩展设备不随服务启动。各型号验收范围见[硬件控制与实测范围](hardware-controls.md)。HID 已连接仅说明设备可见。界面区分测得的零值和未知读数，例如 `0 RPM` 和 `—`。

## 发布前验收

先运行自动检查。Windows 图形程序可能在命令行中立即返回，因此使用 `Start-Process -Wait` 获取冒烟测试的实际退出码。

```powershell
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo tree --locked -p mdc-desktop --edges normal | Select-String 'wry v|webview2-com'
$p = Start-Process -FilePath .\target\release\mdc-desktop.exe -ArgumentList '--smoke-test' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "桌面冒烟测试失败，退出码为 $($p.ExitCode)" }
```

依赖筛选应无匹配。冒烟测试通过后仍需观察实际窗口，尤其要检查启动画面和尺寸变化。以下项目记录预期结果，执行时按实际情况勾选。

- [ ] **键盘固件**　冒烟测试只打开页面。手工检查错误文件、多个引导盘、主控不匹配、确认前拔出、取消确认时均不写入。STM32 另测同端口切换 DFU、换端口拦截、布局不匹配和多个 DFU 设备。仅在有对应固件和恢复方案的测试键盘上确认实际传输、回读及重启后的按键功能。详见 [UF2](hardware-controls.md#客制化键盘固件) 与 [STM32 DFU](hardware-controls.md#品牌键盘固件) 适配范围。

- [ ] **安装与迁移**　在干净 Windows 上测试默认目录、带空格和中文的自定义目录及旧版迁移。用 `sc.exe qc MyDeviceCenter` 核对 EXE 路径、`--service` 参数与 Winmgmt 依赖。验证升级保留运行、停止、未安装三种状态，移除服务保留 EXE，卸载后保留配置。
- [ ] **PawnIO**　在隔离 Windows 环境中断网安装，确认先装驱动再启动服务，重启后复核设备状态。分别测试取消勾选、已有 2.1.0、同版和更高版本。检查失败提示和静默退出码，卸载 MyDeviceCenter 后确认 PawnIO 仍可用。
- [ ] **冷启动**　从干净目录启动 Release，确认首屏出现导航、主板图和监控内容，只有一行顶栏。等待多次采样，观察数据刷新且界面可交互。
- [ ] **单实例**　连续启动多次，确认只有一个主窗口。切到其他页面后最小化，再次启动应还原原窗口并保留页面。最大化时重复启动应保持最大化。关闭后应能重新启动。服务运行时重复上述检查。
- [ ] **窗口控制**　拖动标题栏空白处，双击最大化、还原，再分别测试最小化、恢复和窗口按钮。缩小窗口及跨不同缩放比例的显示器移动时检查内容与按钮命中位置。有条件时覆盖 100%、125% 和 150% 缩放。
- [ ] **页面切换**　折叠和展开侧栏，依次进入风扇、灯效同步、CHERRY 键盘和监控与服务，再回到控制面板。打开颜色选择器，选色后按 Esc 检查原色保留，再次选色并按 Enter 检查预览变化。切页和数据刷新时不得出现黑屏或遮挡。
- [ ] **缺少资源**　只带 EXE 启动，核对矢量主板图与基础监控。缺少主板包时，主板采集失败不得导致主窗口退出。
- [ ] **自动连接**　启动桌面、安装或启动服务后，确认服务就绪时自动连接。通道被占用时等待并重试，手动停止或取消等待后不再重连。未安装或服务停止时显示引导，不弹 UAC。
- [ ] **移除服务**　运行或已停止时都显示移除入口。检查取消和 Esc 均保留服务。确认移除后应回到基础监控并显示安装入口。
- [ ] **服务与读数**　取消安装服务的 UAC 请求，观察基础读数继续刷新。安装服务并连接后再验证主板读数，检查缺失值与零值的显示。可在工作区用 `cargo run -p mdc-cli -- snapshot 2` 和 `cargo run -p mdc-cli -- probe` 交叉核对型号、接口和单位。
- [ ] **退出**　通过自绘关闭按钮退出，确认窗口关闭后，服务继续运行已启用的风扇曲线和灯效动画。重新打开桌面，恢复主板自动控制后再次退出，确认主板采集进程结束。
