# 主板监控与设备调节

## 本次连接和启动偏好

从控制面板点 **启用主板监控** 只影响当前会话。点右上角的监控状态或左下角 **监控与权限** 可查看诊断信息。在此页面启用 **启动时自动请求管理员权限** 后，下次启动会自动尝试连接。关闭开关不会中断当前采集，点 **停止监控** 可立即发起断开。

桌面程序读取当前 Windows 用户的 `%LOCALAPPDATA%\MyDeviceCenter\config.json`。开关修改后立即保存。手动编辑时，请使用 UTF-8 和 JSON 布尔值，保留文件中的其他设置。

```json
{
  "board_monitor_on_startup": true
}
```

- 文件或字段缺失时默认关闭。文件无法解析或字段类型不正确时跳过自动请求，设置页会显示警告。修复文件后再保存。
- 组件齐全时，主窗口通过 Windows 的 `runas` 请求启动主板采集进程。用户取消后继续使用基础监控，本次不会自动重试。下次正常启动仍按配置执行。
- 解压便携包时保留 EXE 旁的 `target/LibreHardwareMonitor-0.9.6.zip`。源码构建可用 `.\scripts\fetch-lhm.ps1` 准备此文件。缺少文件时直接提示，不弹 UAC。采集端会在加载前校验 SHA-256。
- 权限只用于主板会话。应用不会保存管理员凭据、创建开机任务或随启动重放风扇和灯光设置。PawnIO 的安装与驱动状态需单独检查。

## 风扇调节

1. 启用主板监控，核对 CPU 包温、对应通道的实时转速和实际接线。避免与其他调速软件同时控制同一通道。
2. 在 **风扇调节** 中选中通道，选择预设、编辑曲线或设置固定占空比。只有具备有效温度、正转速和控制接口的通道才会提供 **应用至当前风扇**。
3. 点击应用后，程序以当时的设置控制一路风扇。继续编辑需要再次应用。界面给出请求的 PWM，同时应观察真实 RPM。点击 **恢复主板自动控制** 可交回控制权。

当前写入范围限于 TX GAMING B860M WIFI 上的 Nuvoton NCT6701D，控制索引为 0 至 6。通道编号对应传感器索引，不能据此推断具体物理插座。控制请求下限为 40%，并尊重接口的最低值。CPU 包温达到 75 °C 时下限升至 75%，达到 85 °C 时请求全速。这些是本程序的保护阈值。

主板进程对每次采样只接受恢复自动控制或指定通道及占空比的两字节回复。采集脚本再次核对温度和转速。切换通道、反馈失效、控制会话断开或等待指令超过 6 秒时，脚本尝试调用 LibreHardwareMonitor 的 [IControl.SetDefault](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/IControl.cs)。进程被强制终止时无法保证清理代码执行。首次使用应在现场观察温度与转速，确认恢复自动控制有效。

## Aura 与 CHERRY

在 **灯效 & Aura Sync** 中选择同步设备，编辑颜色和灯效，再点 **应用到设备**。程序尝试通过本机 Aura SDK 接管灯光，显示 SDK 成功应用的设备类别。要换一组设置，先点 **释放 Aura 控制权**，再重新应用。SDK 切换控制模式可能影响其他灯光软件。设备类型、颜色编码及会话释放分别参见 ASUS 的[设备接口](https://www.asus.com/microsite/aurareadydevportal/interface_aura_service_lib_1_1_i_aura_sdk.html)、[灯光示例](https://www.asus.com/microsite/aurareadydevportal/tutorial_python.html)和[释放接口](https://www.asus.com/microsite/aurareadydevportal/interface_aura_service_lib_1_1_i_aura_sdk2.html)。

CHERRY MX 1.1 TKL 的 HID 连接状态、87 键逐键预览和实际灯光输出是三个独立能力。整键盘输出要求 Aura SDK 枚举到匹配型号的键盘并提供可用灯珠。逐键配色仅在界面预览。没有匹配设备时，检查 LightingService 和设备兼容性。

## 验证方式

```powershell
cargo test --locked -p mdc-desktop startup_requires_explicit_opt_in
cargo test --locked -p mdc-desktop two_board_frames_traverse_the_windows_pipe
```

管道测试默认使用内置报告。可将环境变量 `MDC_TEST_REPORT` 指向本地保存的单份 `mdc-cli board 0` JSON 报告，回放真实字段。回放不触发 UAC，也不写硬件。

要在本机验证真实 UAC、管道和连续两次采样，先准备主板依赖，再运行以下只读检查。Windows 会请求授权。退出码为零表示收到两份已提权的传感器报告，具体可用通道仍取决于硬件。

```powershell
$p = Start-Process -FilePath .\target\release\mdc-desktop.exe -ArgumentList '--check-board' -Wait -PassThru
$p.ExitCode
```

常规测试和 `--smoke-test` 不写入风扇或灯光。设备调节属于实验功能，自动测试无法确认物理风扇响应、恢复效果或灯珠颜色。
