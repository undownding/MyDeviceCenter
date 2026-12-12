//! Interactive, one-shot keyboard firmware transfers. No persisted targets,
//! service privileges or automatic retries.
use super::*;
use mdc_core::{dfu, uf2};
use std::{
    io,
    path::{Path, PathBuf},
};

/// Called on the background probe thread. Drop the read-only UF2 handle here.
/// The interactive flow always detects and verifies its own target.
pub(super) fn device_connected() -> bool {
    dfu::keyboard_connected() || uf2::Bootloader::detect().is_ok()
}

enum Image {
    Uf2(uf2::Image),
    Dfu(dfu::Image),
}

impl Image {
    fn load(path: &Path) -> io::Result<Self> {
        match path.extension().and_then(|s| s.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("bin") => dfu::Image::load(path).map(Self::Dfu),
            Some(ext) if ext.eq_ignore_ascii_case("uf2") => uf2::Image::load(path).map(Self::Uf2),
            _ => Err(io::Error::other(
                "请解压后选择 .uf2 或已适配键盘的 .bin 文件",
            )),
        }
    }
}

enum Target {
    Uf2(uf2::Bootloader),
    Paired(dfu::Binding),
    Dfu(dfu::Bootloader),
}

impl Target {
    fn label(&self) -> String {
        match self {
            Self::Uf2(t) => format!("{}:　{}", t.letter(), t.profile().name()),
            Self::Paired(t) => format!("{}　·　已记录 USB 端口 {}", t.model().name, t.port()),
            Self::Dfu(t) => format!(
                "{}　·　同端口 DFU　·　{} KiB",
                t.model().name,
                t.capacity() / 1024
            ),
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Idle,
    Picking,
    Scanning,
    Review,
    Writing,
}

#[derive(Default)]
pub(super) struct Firmware {
    stage: Stage,
    image: Option<(PathBuf, Image)>,
    target: Option<Target>,
    progress: Option<usize>,
    note: String,
    error: bool,
}

impl Firmware {
    pub(super) fn writing(&self) -> bool {
        self.stage == Stage::Writing
    }

    pub(super) fn modal(&self) -> bool {
        matches!(self.stage, Stage::Review | Stage::Writing)
    }

    pub(super) fn cancel(&mut self) {
        if self.stage == Stage::Review {
            self.stage = Stage::Idle;
        }
    }

    pub(super) fn leave(&mut self) {
        self.cancel();
        self.target = None;
    }

    fn ready(&self) -> bool {
        match (&self.image, &self.target) {
            (Some((_, Image::Uf2(image))), Some(Target::Uf2(target))) => {
                image.info().profile == target.profile()
            }
            (Some((_, Image::Dfu(image))), Some(Target::Dfu(target))) => {
                image.model() == target.model()
            }
            _ => false,
        }
    }

    fn failed(&mut self, error: impl ToString) {
        self.note = error.to_string();
        self.error = true;
    }

    fn summary(&self) -> Div {
        let mut details = col().gap(px(6.)).min_w_0();
        if let Some((path, image)) = &self.image {
            let (description, digest) = match image {
                Image::Uf2(image) => {
                    let info = image.info();
                    (
                        format!(
                            "{}    ·    {} 字节    ·    起始地址 0x{:08X}",
                            info.profile.name(),
                            info.payload_bytes,
                            info.start_address
                        ),
                        info.sha256.as_str(),
                    )
                }
                Image::Dfu(image) => {
                    let m = image.model();
                    (
                        format!(
                            "{}    ·    {:?}    ·    {:04X}:{:04X}    ·    {} 字节",
                            m.name,
                            m.chip,
                            m.vid,
                            m.pid,
                            image.size()
                        ),
                        image.sha256(),
                    )
                }
            };
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            details = details
                .child(bold(name.into_owned(), 15.).whitespace_normal())
                .child(label(description, 13., MUTED))
                .child(label(format!("SHA-256    {digest}"), 12., MUTED));
        }
        details
    }
}

impl Desktop {
    fn pick_firmware(&mut self, cx: &mut Context<Self>) {
        if self.smoke || self.firmware.stage != Stage::Idle {
            return;
        }
        self.firmware = Firmware {
            stage: Stage::Picking,
            ..Default::default()
        };
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 .uf2 或 .bin 键盘固件".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                    let path = paths.remove(0);
                    Some(
                        cx.background_executor()
                            .spawn(async move {
                                Image::load(&path)
                                    .map(|image| (path, image))
                                    .map_err(|e| e.to_string())
                            })
                            .await,
                    )
                }
                Ok(Ok(None)) => None,
                _ => Some(Err("无法打开固件文件选择窗口".into())),
            };
            let _ = this.update(cx, |ui, cx| {
                let fw = &mut ui.firmware;
                fw.stage = Stage::Idle;
                match result {
                    Some(Ok(image)) => fw.image = Some(image),
                    Some(Err(error)) => fw.failed(error),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn detect_bootloader(&mut self, cx: &mut Context<Self>) {
        let fw = &mut self.firmware;
        if self.smoke || fw.stage != Stage::Idle {
            return;
        }
        let Some((_, image)) = &fw.image else { return };
        let to_pair = match image {
            Image::Dfu(img) if !matches!(fw.target, Some(Target::Paired(_))) => Some(img.clone()),
            _ => None,
        };
        let binding = if let Some(Target::Paired(binding)) = &fw.target {
            Some(binding.clone())
        } else {
            fw.target = None;
            None
        };
        fw.stage = Stage::Scanning;
        fw.note.clear();
        fw.error = false;
        let scan = cx.background_executor().spawn(async move {
            if let Some(image) = to_pair {
                dfu::Binding::pair(&image).map(Target::Paired)
            } else if let Some(binding) = binding {
                dfu::Bootloader::detect(binding).map(Target::Dfu)
            } else {
                uf2::Bootloader::detect().map(Target::Uf2)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = scan.await;
            let _ = this.update(cx, |ui, cx| {
                let fw = &mut ui.firmware;
                fw.stage = Stage::Idle;
                if ui.page == Page::Firmware {
                    match result {
                        Ok(device) => {
                            fw.target = Some(device);
                            if !matches!(fw.target, Some(Target::Paired(_))) && !fw.ready() {
                                fw.failed("引导盘与所选固件的主控或启动地址不匹配，无法写入");
                            }
                        }
                        Err(error) => fw.failed(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn transfer_firmware(&mut self, cx: &mut Context<Self>) {
        let fw = &mut self.firmware;
        if self.smoke || self.page != Page::Firmware || fw.stage != Stage::Review || !fw.ready() {
            return;
        }
        let (Some((_, image)), Some(target)) = (fw.image.take(), fw.target.take()) else {
            return;
        };
        fw.stage = Stage::Writing;
        fw.progress = None;
        let (tx, rx) = async_channel::unbounded();
        let task = cx.background_executor().spawn(async move {
            match (target, image) {
                (Target::Uf2(t), Image::Uf2(i)) => t
                    .transfer(i)
                    .map(|_| "固件已传输，请等待键盘重启并通过 USB 测试按键。"),
                (Target::Dfu(t), Image::Dfu(i)) => t
                    .transfer(i, |percent| {
                        let _ = tx.try_send(percent);
                    })
                    .map(|_| "写入和回读比对已完成，请等待键盘重启并通过 USB 测试按键。"),
                _ => Err(io::Error::other("固件与设备不匹配，未写入")),
            }
        });
        cx.spawn(async move |this, cx| {
            while let Ok(percent) = rx.recv().await {
                let _ = this.update(cx, |ui, cx| {
                    ui.firmware.progress = Some(percent);
                    cx.notify();
                });
            }
            let result = task.await;
            let _ = this.update(cx, |ui, cx| {
                let fw = &mut ui.firmware;
                fw.stage = Stage::Idle;
                match result {
                    Ok(note) => fw.note = note.into(),
                    Err(e) => fw.failed(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn firmware_page(&self, cx: &mut Context<Self>) -> Div {
        let fw = &self.firmware;
        let idle = fw.stage == Stage::Idle && !self.smoke;
        let card = || col().p(px(18.)).bg(rgb(PANEL)).gap(px(12.));
        let source = card()
            .child(
                row()
                    .justify_between()
                    .child(heading("1　检查固件"))
                    .child(btn_with_context(
                        if fw.stage == Stage::Picking {
                            "正在检查…"
                        } else {
                            "选择固件文件"
                        },
                        idle,
                        cx,
                        Self::pick_firmware,
                    )),
            )
            .child(
                label(
                    "选择与键盘型号、PCB 版本和左右侧对应的可信固件。先备份键位并保留原厂固件。",
                    14.,
                    MUTED,
                )
                .whitespace_normal(),
            )
            .when(fw.image.is_some(), |card| card.child(fw.summary()));
        let (section, button, hint, detail) = match (&fw.image, &fw.target) {
            (Some((_, Image::Dfu(_))), Some(Target::Paired(_))) => (
                "2　进入 DFU 模式",
                "检测 DFU",
                "保持同一 USB 端口，按该型号的说明进入 STM32 DFU 模式，然后点击检测。",
                "需要 WinUSB 驱动。请退出其他刷写程序，并断开其他 DFU 设备。",
            ),
            (Some((_, Image::Dfu(_))), Some(Target::Dfu(_))) => (
                "2　DFU 设备已就绪",
                "重新识别键盘",
                "已核对原 USB 端口和内部闪存。请继续核对文件和键盘版本。",
                "如需重新识别，请先让键盘退出 DFU 并恢复有线模式。",
            ),
            (Some((_, Image::Dfu(_))), _) => (
                "2　识别有线键盘",
                "识别键盘",
                "先用正常有线模式连接键盘，暂时不要进入 DFU。程序会匹配 USB 标识并记录端口。",
                "仅支持键盘主控固件。请勿选择无线模块、接收器或其他设备的固件。",
            ),
            (Some((_, Image::Uf2(_))), _) => (
                "2　连接引导盘",
                "检测引导盘",
                "只连接一台键盘或分体键盘的一侧。按硬件说明进入引导模式，等资源管理器显示新盘后再检测。",
                "RP2040 使用 RPI-RP2 引导盘。nice!nano 使用 NICENANO 引导盘，支持 S140 v6 / v7。",
            ),
            _ => (
                "2　连接键盘",
                "检测设备",
                "STM32 DFU 支持部分 Keychron Q / V、NuPhy、Glorious GMMK Pro Rev1 和 Drop SENSE75 键盘。",
                "UF2 支持 RP2040 和 nice!nano。选择文件后将显示对应的连接步骤。",
            ),
        };
        let target = card()
            .child(
                row()
                    .justify_between()
                    .child(heading(section))
                    .child(btn_with_context(
                        if fw.stage == Stage::Scanning {
                            "正在检测…"
                        } else {
                            button
                        },
                        idle && fw.image.is_some(),
                        cx,
                        Self::detect_bootloader,
                    )),
            )
            .child(label(hint, 14., MUTED).whitespace_normal())
            .child(label(detail, 13., MUTED).whitespace_normal())
            .when_some(fw.target.as_ref(), |card, device| {
                card.child(bold(device.label(), 14.).whitespace_normal())
            });
        let review = card()
            .child(
                row()
                    .justify_between()
                    .child(heading("3　确认并写入"))
                    .child(btn_enabled(
                        "核对写入信息",
                        idle && fw.ready(),
                        cx,
                        |ui| {
                            if ui.firmware.ready() && ui.firmware.stage == Stage::Idle {
                                ui.firmware.stage = Stage::Review;
                            }
                        },
                    )),
            )
            .child(
                label(
                    "请与发布者核对 SHA-256、布局和 PCB 版本。刷错固件可能导致键盘无法使用，写入过程请勿断电。",
                    14.,
                    MUTED,
                )
                .whitespace_normal(),
            );
        col()
            .gap(px(16.))
            .child(page_title("键盘固件"))
            .child(label(
                "通过 USB 写入 .bin 或 .uf2 键盘固件　·　QMK / Vial / ZMK",
                14.,
                MUTED,
            ))
            .when(!fw.note.is_empty(), |page| {
                page.child(
                    label(
                        fw.note.clone(),
                        14.,
                        if fw.error { RED_LIGHT } else { TEXT },
                    )
                    .whitespace_normal(),
                )
            })
            .child(source)
            .child(target)
            .child(review)
    }

    pub(super) fn firmware_dialog(&self, cx: &mut Context<Self>) -> Div {
        let fw = &self.firmware;
        let card = col()
            .w(px(660.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(LINE))
            .p(px(24.))
            .gap(px(16.));
        if fw.writing() {
            return card
                .child(heading("正在更新键盘固件…"))
                .when_some(fw.progress, |d, percent| {
                    d.child(label(format!("已写入并回读 {percent}%"), 14., TEXT))
                        .child(
                            div().h(px(5.)).bg(rgb(LINE)).child(
                                div()
                                    .h_full()
                                    .w(relative(percent as f32 / 100.))
                                    .bg(rgb(RED)),
                            ),
                        )
                })
                .child(label(
                    "请保持 USB 连接。写入期间无法取消或关闭窗口。",
                    14.,
                    TEXT,
                ));
        }
        card.child(heading("确认覆盖键盘固件"))
            .child(fw.summary())
            .when_some(fw.target.as_ref(), |card, target| {
                card.child(bold(format!("目标　{}", target.label()), 15.).whitespace_normal())
            })
            .child(label("请核对固件来源、键盘型号、PCB 版本及分体左右侧。写入将覆盖原固件，可能清除设置。此操作无法撤销。", 14., RED_LIGHT).whitespace_normal())
            .child(row().justify_end().gap(px(12.))
                .child(btn("取消", cx, |ui| ui.firmware.cancel()))
                .child(btn_with_context("已核对，开始写入", fw.ready() && !self.smoke, cx, Self::transfer_firmware)
                    .bg(rgb(RED))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_dismisses_review_but_cannot_interrupt_a_write() {
        let mut fw = Firmware {
            stage: Stage::Review,
            ..Default::default()
        };
        assert!(!fw.ready());
        assert!(fw.modal());
        fw.cancel();
        assert!(!fw.modal());
        fw.stage = Stage::Writing;
        fw.cancel();
        assert!(fw.modal() && fw.writing());
    }
}
