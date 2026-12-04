# MyDeviceCenter

MyDeviceCenter 是一款面向 Windows 的硬件监控和设备调节工具。桌面端用 Rust 与 GPUI 原生绘制窗口、实时状态栏、风扇曲线、键盘和取色器。无需 WebView2、Node.js 或前端开发服务器。

## 快速开始

在 Windows x64 上安装支持 2024 edition 的 Rust 工具链、对应的 C/C++ 链接工具和 Windows SDK。使用 MinGW 时还需要 GCC 与 windres。以下命令在项目根目录的 PowerShell 中执行。

```powershell
git clone https://github.com/undownding/MyDeviceCenter.git
cd MyDeviceCenter
.\scripts\build-desktop.ps1 -Release
.\target\release\mdc-desktop.exe
```

GPUI 的 Release 着色器编译需要 Windows SDK 的 `fxc.exe`。自动查找失败时，将环境变量 `GPUI_FXC_PATH` 指向该文件。去掉 `-Release` 可构建调试版。准备好主板组件后，运行 `.\scripts\package-desktop.ps1` 可以从默认输出目录打包并核对便携包。

## 试用与诊断

| 页面 | 功能 |
| --- | --- |
| 控制面板 | 每秒采集 CPU、内存、磁盘和 NVIDIA 显卡数据。不可用的读数显示为 `—` |
| 风扇调节 | TX GAMING B860M WIFI 显示六个[主板接口](docs/asus-fan-mapping.md)，其中五路可独立调速。支持四种预设、八点曲线和固定占空比 |
| 灯效与 CHERRY | USB HID 直连主板 ARGB 与 CHERRY MX 1.1 TKL，支持 87 键逐键配色。内存 RGB 为实验功能 |
| 监控与服务 | 安装、启动或移除服务，控制本次主板监控，查看 NVML、PawnIO、HID 与诊断信息 |

### 安装 MyDeviceCenter 服务

基础监控无需安装服务。主板监控、风扇调节和灯效输出需要服务。从源码构建时，安装前运行 `.\scripts\fetch-lhm.ps1` 准备主板组件。使用便携包时请完整解压，保留 `mdc-desktop.exe` 和 `target` 子目录。

每个 Windows 会话只打开一个主窗口。再次启动会切回已有窗口，最小化时会先还原。桌面和服务共用同一个 EXE，安装后由 Windows 在独立进程中运行服务。旧版用户可在新版的 **监控与服务** 页面先移除旧服务，再安装新版。

打开 **监控与服务 → 安装服务**，确认 Windows 管理员提示。服务随系统启动，PawnIO 需单独安装。桌面启动时或服务就绪后会自动连接主板监控，无需配置。若服务已停止，点击 **启动服务**。日常连接和灯效操作无需 UAC。

点击 **停止监控** 或退出桌面后，服务停止本次采集并释放风扇控制。已应用的 ARGB 动画继续播放，重新打开桌面后可点 **停止发送**。自动连接不会重放设备设置。

如需卸载，打开 **监控与服务 → 移除服务**，确认移除并批准管理员提示。详见[服务管理、硬件调节与验证](docs/hardware-controls.md)。

### 灯效同步

选择 **灯效同步 → 同步设备**，勾选主板 ARGB、CHERRY 键盘或内存 RGB。进入 **同步灯效** 设置颜色、亮度和接针，再点 **应用到设备**。应用无需安装 Aura SDK 或运行 OpenRGB。若本机已有 LightingService 正在运行，请先暂停它再控制主板。应用不会替你停服务。键盘可以独立使用。

在 **CHERRY 键盘 → 逐键配色** 选择颜色后点击键帽，也可批量设置 WASD、方向键或全部按键。点 **应用到键盘** 会覆盖键盘的自定义配色，未上色的按键将熄灭。撤销和清空只改编辑区，再次应用才会更新键盘。旧版服务需先更新。详见[逐键验证和原生呼吸限制](docs/hardware-controls.md#cherry-逐键配色与原生呼吸)。

选择 **渐变**，分别点 **颜色 A** 和 **颜色 B**，用色板或自定义取色器设置两端颜色。**沿灯珠渐变** 让主板每路灯带和每条受支持的内存从 A 排到 B，键盘会跳过。**往返变色** 让所选设备一起从 A 变到 B 再回到 A，可调速度。使用渐变前请用新版桌面重新安装服务。

**同步呼吸** 由服务用同一个计时器控制所选设备，每帧发送相同的颜色，最低亮度为零。更新桌面后需重新安装服务才能生效。关闭窗口后动画仍会播放，点击 **停止发送** 可结束。呼吸和往返变色会持续向 CHERRY 发送颜色，键盘可能自动保存设置，频繁写入存在磨损风险。

TX GAMING B860M WIFI 的实测固件提供三个 ARGB 接针，没有单独的板载固定灯区。每路默认发送 20 颗灯珠，可按实际长度调整。默认预览为恒亮橙色 `#FF4400`，启动时不会自动改写设备。

**内存 RGB 为实验功能**，默认不勾选。选中后可应用恒亮、呼吸、渐变或关闭，由服务经 PawnIO 执行。已用独立测试程序在 TX GAMING B860M WIFI 上验证两条 XPG `AX5U6400C3232G-DBROG` 的蓝青色恒亮，均回读一致并目视确认。仅支持实测的 ENE 固件和灯珠布局。旧版服务需要更新才能使用此适配。已有主板 ZIP 的开发环境执行 `.\scripts\prepare-smbus.ps1` 可提取签名模块。详见[原生灯光与实测范围](docs/hardware-controls.md#原生灯光与实测范围)。

### 命令行诊断

命令行工具默认只读，适合区分硬件接口问题和显示问题。

```powershell
cargo run -p mdc-cli -- snapshot 2
cargo run -p mdc-cli -- probe
cargo run -p mdc-cli -- board 0
```

## 开发

| 目录 | 职责 |
| --- | --- |
| [crates/core](crates/core) | 采样、硬件检测、主板数据接口 |
| [crates/cli](crates/cli) | 输出 JSON 诊断结果的 `mdc` 命令 |
| [crates/desktop](crates/desktop) | Windows 原生界面、基础监控和服务安装引导 |
| [crates/service](crates/service) | Windows 服务、命名管道、按需主板采集、风扇控制和灯效播放 |
| [design](design) | 早期静态设计稿，桌面程序不加载其中的脚本 |
| [scripts](scripts) | 构建、可选监控依赖和本机图片准备 |

```powershell
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

见[桌面架构与验收](docs/native-desktop.md)。仓库提供内置矢量主板图。本机可选的厂商线框图、采样记录、原始调研资料和二进制包均不随源码分发。项目与 ASUS、CHERRY 无隶属关系。
