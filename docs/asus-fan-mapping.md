# 华硕主板风扇接口映射

## TX GAMING B860M WIFI

主板固件列出六路测速和五路独立控制。LibreHardwareMonitor（LHM）按 Nuvoton NCT6701D 芯片顺序暴露七个槽位。两个列表的顺序不同。例如，Fan Xpert 的第一项是 CPU Fan，LHM 的第一项却是 Chassis Fan 1。应用按两边共有的 Super I/O 寄存器组编号（`SIOBank`）匹配接口，保留 LHM 原始索引收发指令。

| 原显示 | LHM 索引 | SIOBank（十六进制） | 界面与 CLI 显示的 FanName | 测速 Sensor_Id | 控制 Index | 接针代号 |
| --- | ---: | ---: | --- | ---: | ---: | --- |
| Fan #1 | 0 | 01 | Chassis Fan 1 | 2 | 1 | CHA_FAN1 |
| Fan #2 | 1 | 02 | CPU Fan | 0 | 0 | CPU_FAN |
| Fan #3 | 2 | 03 | Chassis Fan 2 | 3 | 2 | CHA_FAN2 |
| Fan #4 | 3 | 08 | Chassis Fan 3 | 4 | 3 | CHA_FAN3 |
| Fan #5 | 4 | 09 | 桌面隐藏，CLI 保留原名 | — | — | — |
| Fan #6 | 5 | 0A | CPU Optional Fan | 1 | — | CPU_OPT，只读 |
| Fan #7 | 6 | 0B | AIO Pump | 5 | 4 | AIO_PUMP |

## TUF GAMING B660M-PLUS WIFI D4

主板固件同样列出六路测速和五路独立控制。LHM 按 Nuvoton NCT6798D 芯片顺序暴露七个槽位（`/lpc/nct6798d/0/fan/0` 至 `6` 与 `/lpc/nct6798d/0/control/0` 至 `6`），但各接口对应的 `SIOBank` 与 B860M 不同，`CPU OPT Fan` 位于 `03` 组且无独立控制记录，`0B` 组无固件记录。

| 原显示 | LHM 索引 | SIOBank（十六进制） | 界面与 CLI 显示的 FanName | 测速 Sensor_Id | 控制 Index | 接针代号 |
| --- | ---: | ---: | --- | ---: | ---: | --- |
| Fan #1 | 0 | 01 | Chassis Fan 1 | 2 | 1 | CHA_FAN1 |
| Fan #2 | 1 | 02 | CPU Fan | 0 | 0 | CPU_FAN |
| Fan #3 | 2 | 03 | CPU OPT Fan | 1 | — | CPU_OPT，只读 |
| Fan #4 | 3 | 08 | Chassis Fan 2 | 3 | 2 | CHA_FAN2 |
| Fan #5 | 4 | 09 | Chassis Fan 3 | 4 | 3 | CHA_FAN3 |
| Fan #6 | 5 | 0A | AIO Pump | 5 | 4 | AIO_PUMP |
| Fan #7 | 6 | 0B | 桌面隐藏，CLI 保留原名 | — | — | — |

接口名描述主板接针。机箱内的位置、分线器后连接的风扇数量和风扇型号仍需看实际接线。固件缺少对应组号的测速和控制记录时（B860M 的 `09` 组、B660M 的 `0B` 组），桌面隐藏该槽位。仅凭缺少记录无法证明 PCB 没有焊接引脚。具名接口在停转或空载时仍显示 0 RPM，缺少读数时调节页显示“—”。

## 显示顺序

上表按芯片索引排列。调节页依次显示 CPU Fan、CPU Optional Fan（或 CPU OPT Fan）、AIO Pump，最后是按编号升序排列的 Chassis Fan 1、2、3。控制面板把显卡等其他风扇放在水泵和机箱风扇之间，保留这些设备的相对顺序。调节页首次默认选中第一行，手动选择后按原始通道索引保留选择。排序不改变命令行顺序、调速目标或曲线归属。

这是本应用的显示规则。原版 DLL 有按控制 ID 重排的日志，本机校准文件按 CPU、机箱 1 至 3、水泵排列。Fan Xpert 插件 2.0.14 解析列表时沿用输入顺序，附近按 `index` 排序的代码处理的是温度源。现有证据不足以断言原版所有界面都按同一顺序显示。

## 名称从哪里来

从[华硕 Armoury Crate 离线包](https://www.asus.com/us/supportonly/armoury%20crate/helpdesk_download/) 1.6.2.4 中提取 AiSuiteSDK 1.04.07，静态检查华硕签名有效的 32 位 `FanInfofromProtocol.dll` 和 AsusFanCtrlSvc 2.05.06 随附的 `Fan6.proto`。DLL 的 SHA-256 为 `A36AFA2B04DA891A553173DF1509B14E526D5700134EE7953C54B221E8E7296A`。以下相对虚拟地址仅适用于这一份文件。

| 入口或证据 | 静态分析结果 |
| --- | --- |
| `Initialize`（RVA `0x14520`） | 获取管理器并检查其初始化状态。 |
| `GetFanCount`（`0x14650`） | 用管理器偏移 `0x1C` 和 `0x20` 的指针差除以 4，得到条目数。 |
| `GetFanName`（`0x14710`） | 转入 `0x1A890`，按传入索引取条目，复制条目偏移 `0x08` 的字符串。 |
| `GetFanNameID`（`0x146B0`） | 返回同一条目偏移 `0xB4` 的整数。名称 ID 和数组下标是两个字段。 |
| `FanProtocol_V1::GetFanName` | RVA `0x157D3` 引用字段名 `FanName`，`0x157F2` 调用字段读取逻辑。相邻的 `GetFanNameID` 路径在 `0x155A7` 引用另一个字段名 `FanNameId`。 |
| 反射和排序相关字符串 | 可见 `FanInfo.data`、`asus.fan.Fan_Info`、`SWVersion`、`Fan.proto` 至 `Fan6.proto`、`CollectFANIndexInfo` 和 `resort by FanCtrlID`。这些线索指向版本化的 Protobuf 表和经过整理的控制项列表。 |

### 正式名称与接针代号

固件的 `FanName` 是可直接显示的名称，`FanNameId` 是数字。例如本板的第一路机箱风扇名称为 `Chassis Fan 1`，名称 ID 为 3，接针代号为 `CHA_FAN1`。界面与命令行采用固件字符串，保留原有空格和大小写。接针代号用于查线。

- 同版 `fanInterface.dll` 分别引用 `GetFanNameID` 和 `GetFanName`。在 RVA `0x31D69` 至 `0x31DCB` 的名称比较中，`CPU OPT`、`CPU_OPT` 和 `CPU Optional Fan` 是不同的候选字符串。仅靠 DLL 内出现的别名无法确定哪一个属于本板。
- Fan Xpert 插件 2.0.14 的 `index.js` 在解析风扇列表和曲线数据时分别传递 `id` 和 `name`。本机 `FanCalibrationData.xml` 的五条 `name` 与本板固件中的五条控制名称一致。只有测速记录的 `CPU Optional Fan` 取自 `FanRPMSensors`。
- 本机卸载奥创后缺少 `FanInfo.data`。以上为静态分析与留存数据交叉核对，未启动奥创验证各语言界面的最终文案，也未发现可由这些字段推断风扇品牌或型号的依据。

## 从官方固件复核

1. 在[华硕主板支持页](https://www.asus.com.cn/motherboards-components/motherboards/others/tx-gaming-b860m-wifi/helpdesk_bios?model2Name=TX-GAMING-B860M-WIFI)下载与调研机器相同的 [BIOS 3011](https://dlcdnets.asus.com/pub/ASUS/mb/BIOS/TX-GAMING-B860M-WIFI-ASUS-3011.ZIP)。ZIP 的 SHA-256 为 `B51F74C3BFF82F998486EABB231BF0E2AE2856DAF98F0925EAEB9CAF27B68AB8`。只解压 CAP 文件，无需刷写。
2. 从原始 CAP 的零基文件偏移 `0xA61CE0` 读取 `0xCA6` 字节，结束位置 `0xA62986` 不含在内。该段的 SHA-256 为 `04BAE90FD601AB0273BDA95A8A47EDCE1E84D4B48BE8F72785A414A764F878B1`。其他版本的偏移可能不同。
3. 依据 `Fan6.proto` 按 `asus.fan.Fan_Info` 解码。字段 1 和 2 分别是版本字符串 `6` 和 `3`。字段 20 为五条 `FanCtrls`，字段 21 为六条 `FanRPMSensors`，字段 22 为三条温度记录。两个风扇子表的字段 2 分别表示控制索引和测速编号，字段 3 是名称，字段 5 是 `SIOBank`。按名称和组号交叉核对。不要用字段 4 的枚举标签替换名称，例如该固件中 Chassis Fan 1 的名称 ID 为 3，与随包枚举的标签不一致。
4. 对照 [LHM v0.9.6 的 Nct677X.cs](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Motherboard/Lpc/Nct677X.cs#L79-L84)。控制命令和模式数组的高字节均依次为 `01 02 03 08 09 0A 0B`。结合固件的测速与控制组号得到上表。LHM 的[测速计数器数组](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Motherboard/Lpc/Nct677X.cs#L150-L176)使用另一套地址，不能把固件的 `Reg_High` 直接当成 LHM 的计数器地址。

另行校验过官方 0606、1801、3410 三版 ZIP 的 SHA-256，核对了各版 CAP 中的名称及其组号，结果与 3011 一致。应用按主板型号适配，未逐版限制 BIOS。今后若固件改变接线描述，需要重新复核。

### TUF GAMING B660M-PLUS WIFI D4 固件复核

1. 从华硕官方服务器下载与实机一致的 [BIOS 4003](https://dlcdnets.asus.com/pub/ASUS/mb/BIOS/TUF-GAMING-B660M-PLUS-WIFI-D4-ASUS-4003.zip)。ZIP 的 SHA-256 为 `09D58E2BD255B2C086CE9ACB26B86388A012503F5C8C76164DBFFBCBB39F4F31`。只解压 CAP 文件，无需刷写。
2. 从原始 CAP 的零基文件偏移 `0xBFE9C0` 读取 `0x4D8` 字节（结束位置 `0xBFEE98` 不含在内），该段 SHA-256 为 `AFDA80BA716CA30B897D3E4F0F618A6C264803C96BCA53F711CE4D42373EDA90`。
3. 依据本机 `AsusFanCtrlSvc` 的 `Fan2.proto` 按 `asus.fan.Fan_Info` 解码，字段 1 和 2 分别是 `2` 和 `3`，字段 20 为五条 `FanCtrls`（`CPU Fan`、`Chassis Fan 1`、`Chassis Fan 2`、`Chassis Fan 3`、`AIO Pump`），字段 21 为六条 `FanRPMSensors`（增加只读的 `CPU OPT Fan`，组号 `03`）。
4. 对照 LHM v0.9.6 `Nct677X.cs` 中 `NCT6798D` 的控制命令数组高字节（`01 02 03 08 09 0A 0B`），并与实机 LHM 0.9.6 读数及本机 `FanCalibrationData.xml` 交叉验证（`AIO Pump` 对应索引 5、默认 80% 占空比约 2571 RPM，`Chassis Fan 2` 未接线为 0 RPM，`Fan #7` 为 0 RPM）。
5. 另行校验了官方 BIOS 1402（ZIP SHA-256 `C83A1CE2D0278E10CBD65A2E87E6B839053E808EBD72BC5562C75407CEBF5E40`）和 3801（ZIP SHA-256 `1507F8E1EC552D229B0312892CDC2F4B25C1E938CBAC9ABA0C2B3F6542081945`），名称与 `SIOBank` 映射完全一致。

## 实现和验证边界

- [采集与解析](../crates/core/src/board.rs)对完整板名做匹配，允许省略 ASUS 前缀。只给已适配主板对应 Super I/O 芯片（如 `Nuvoton NCT6701D` 的 `/lpc/nct6701d/0/fan/{i}`、`Nuvoton NCT6798D` 的 `/lpc/nct6798d/0/fan/{i}`）的转速记录改名。命令行保留七路原始索引，不同芯片、显卡和其他主板保留原名。
- [桌面端](../crates/desktop/src/desktop/telemetry.rs)可处理旧服务发来的编号名称。连接前用 SMBIOS 型号预览。隐藏槽位不改变曲线、反馈或控制命令的索引。没有已知映射的主板继续显示名称或序号。
- [采集程序](../helpers/mdc-sensors/Program.cs)和服务请求校验均按当前主板配置限制可控索引（TX GAMING B860M WIFI 允许 0、1、2、3、6；TUF GAMING B660M-PLUS WIFI D4 允许 0、1、3、4、5）。固件表只能缩小可控范围，仍需实际控制接口、有效包温和正转速。旧服务需更新才能在服务端执行新限制。
- `cargo test --workspace --locked` 覆盖顺序打乱、跨设备误匹配、旧服务报告、隐藏槽位、零转速及无独立控制的通道。复核实机时可用 `cargo run -p mdc-cli -- board 0` 对照接线。此次未进行逐路调速实验。

运行时不加载华硕 DLL，不读取校准文件或固件镜像。仓库和安装包均不包含这些调研样本。
