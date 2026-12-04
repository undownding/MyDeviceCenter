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

GPUI 的 Release 着色器编译需要 Windows SDK 的 `fxc.exe`。自动查找失败时，将环境变量 `GPUI_FXC_PATH` 指向该文件。去掉 `-Release` 可构建调试版。

## 试用与诊断

| 页面 | 功能 |
| --- | --- |
| 控制面板 | 每秒采集 CPU、内存、磁盘和 NVIDIA 显卡数据。不可用的读数显示为 `—` |
| 风扇调节 | 七个通道、四种预设、八点曲线和固定占空比。满足条件后可应用至单个风扇 |
| 灯效与 CHERRY | 设备同步、六种灯效、HSV 色环与 RGB / HEX 输入。可向 Aura SDK 支持的设备应用灯效，CHERRY 逐键配色仅预览 |
| 监控与权限 | 单独控制本次主板监控和下次启动授权，查看 NVML、PawnIO、HID 与诊断信息 |

### 启动时自动请求 UAC

基础监控无需管理员权限。从源码构建时，先运行 `.\scripts\fetch-lhm.ps1` 下载并校验 LibreHardwareMonitor。使用含有该依赖的便携包时，完整解压后即可启动。程序不会自动安装 PawnIO。

在左下角 **监控与权限** 打开 **启动时自动请求管理员权限**。此选项默认关闭，保存在 `%LOCALAPPDATA%\MyDeviceCenter\config.json`。也可以参考 [config.example.json](config.example.json) 手动设置。

```json
{
  "board_monitor_on_startup": true
}
```

下次启动时，应用为主板采集进程请求一次 UAC。取消后基础监控继续运行，可在首页点 **重新连接**。如果只需本次连接，直接点 **启用主板监控**。自动连接不会应用风扇或灯效设置。详见[权限、硬件调节与验证](docs/hardware-controls.md)。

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
| [crates/desktop](crates/desktop) | Windows 原生界面、交互状态和授权进程 |
| [design](design) | 早期静态设计稿，桌面程序不加载其中的脚本 |
| [scripts](scripts) | 构建、可选监控依赖和本机图片准备 |

```powershell
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

见[桌面架构与验收](docs/native-desktop.md)。仓库提供内置矢量主板图。本机可选的厂商线框图、采样记录、原始调研资料和二进制包均不随源码分发。项目与 ASUS、CHERRY 无隶属关系。
