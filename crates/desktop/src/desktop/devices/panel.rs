use super::*;

const PAGE_SIZE: usize = 128;

// Use the physical grid when every LED has one unambiguous cell. When the
// keyboard also exposes a light bar or overlaps, keep all LEDs accessible.
fn keyboard_grid(leds: &[Led]) -> Option<Vec<Vec<Option<usize>>>> {
    let mut grid = vec![vec![None; 28]; 10];
    let mut width = 0;
    let mut height = 0;
    for (i, led) in leds.iter().enumerate() {
        let (row, col) = led.cell?;
        if grid.get_mut(row)?.get_mut(col)?.replace(i).is_some() {
            return None;
        }
        width = width.max(col + 1);
        height = height.max(row + 1);
    }
    if width < 2 || height < 2 {
        return None;
    }
    grid.truncate(height);
    for row in &mut grid {
        row.truncate(width)
    }
    Some(grid)
}

fn key_group(name: &str, arrows: bool) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let key = lower
        .strip_prefix("key: ")
        .or_else(|| lower.strip_prefix("key "))
        .unwrap_or(&lower);
    if arrows {
        matches!(
            key,
            "left"
                | "right"
                | "up"
                | "down"
                | "left arrow"
                | "right arrow"
                | "up arrow"
                | "down arrow"
                | "←"
                | "↑"
                | "→"
                | "↓"
        )
    } else {
        matches!(key, "w" | "a" | "s" | "d")
    }
}

// Exercise both group tools and holes in the matrix without opening hardware.
fn smoke_keyboard() -> Device {
    let keys = ["W", "A", "S", "D", "↑", "←", "↓", "→"];
    let mut device = Device::new(Layout {
        id: Identity::Windows("mdc-smoke-test".into()),
        name: "模拟键盘".into(),
        category: "键盘",
        blocked: None,
        leds: keys
            .iter()
            .enumerate()
            .map(|(i, name)| Led {
                name: name.to_string(),
                cell: Some((usize::from(i % 4 != 0), [1, 0, 1, 2][i % 4] + 4 * (i / 4))),
                ..Led::linear(i, keys.len())
            })
            .collect(),
    });
    device.fill(0x00bbaa, |_, name| key_group(name, false));
    device.fill(0xff8855, |_, name| key_group(name, true));
    device
}

impl Devices {
    pub(in crate::desktop) fn open_smoke_editor(&mut self) {
        self.groups[Source::Windows as usize].devices = vec![smoke_keyboard()];
        self.editing = Some((Source::Windows, 0));
    }
}

impl Desktop {
    pub(in crate::desktop) fn extension_preview(&self, t: f32, cx: &mut Context<Self>) -> Div {
        let mut preview = col().gap(px(10.)).bg(rgb(PANEL)).p(px(14.)).child(
            row()
                .justify_between()
                .child(heading("扩展设备 · 桌面会话"))
                .child(link("管理扩展设备", cx, |s| s.page = Page::Devices)),
        );
        for source in Source::ALL {
            let group = &self.devices.groups[source as usize];
            if !group.devices.iter().any(|d| d.selected) && group.playing.is_none() {
                continue;
            }
            preview = preview.child(
                label(format!("{} · {}", source.name(), group.status), 13., MUTED)
                    .whitespace_normal(),
            );
            for device in group.devices.iter().filter(|d| d.selected) {
                let mut bar = row().w_full().h(px(6.));
                let n = device.paint.len();
                let e = self.lights.shared;
                for i in (0..n).step_by(n.div_ceil(48).max(1)) {
                    let led = &device.layout.leds[i];
                    let color = if device.custom {
                        scale(device.paint[i], e.brightness as f32 / 100.)
                    } else {
                        e.hardware_color(
                            if e.mode == 4 {
                                led.rainbow
                            } else {
                                led.position
                            },
                            t,
                        )
                    };
                    bar = bar.child(div().flex_1().h_full().bg(rgb(color)));
                }
                preview = preview
                    .child(label(device.layout.name.clone(), 13., TEXT).truncate())
                    .child(bar);
            }
        }
        preview
    }

    pub(in crate::desktop) fn devices_page(&self, w: f32, cx: &mut Context<Self>) -> Div {
        let selected = self.devices.count();
        let running = self.devices.running();
        let effect = self.lights.shared;
        let actions = row()
            .gap(px(12.))
            .child(label(
                format!("已选 {selected} · 亮度 {}%", effect.brightness),
                13.,
                MUTED,
            ))
            .child(link("编辑同步灯效", cx, |s| s.page = Page::Effects))
            .child(btn_enabled(
                if running {
                    "停止扩展输出"
                } else {
                    "仅应用到扩展设备"
                },
                running || (selected > 0 && !self.devices.scanning()),
                cx,
                move |s| {
                    if running {
                        s.devices.stop()
                    } else if !s.smoke {
                        s.devices.apply(effect)
                    }
                },
            ));
        let mut page = col().gap(px(18.)).child(self.tabs(cx))
            .child(row().justify_between().child(heading("扩展设备")).child(actions))
            .child(div().text_size(px(13.)).text_color(rgb(MUTED)).child(
                "扩展设备使用同步灯效，逐灯配色只跟随亮度。每台设备请选择一种控制方式，避免与原生通道或其他软件重复接管。退出桌面会停止扩展输出。"));
        for source in Source::ALL {
            let g = &self.devices.groups[source as usize];
            let (button, hint) = match source {
                Source::Windows => (
                    "检测动态光效",
                    "支持 Windows LampArray 的设备。请保持窗口在前台。",
                ),
                Source::Sdk => (
                    "连接 OpenRGB",
                    "请先启动本机 OpenRGB SDK 服务器（127.0.0.1:6742）。",
                ),
            };
            let mut panel = col()
                .bg(rgb(PANEL))
                .p(px(18.))
                .gap(px(10.))
                .child(
                    row()
                        .justify_between()
                        .child(
                            col()
                                .gap(px(5.))
                                .child(heading(source.name()))
                                .child(label(hint, 13., MUTED)),
                        )
                        .child(btn_enabled(
                            button,
                            !g.scanning && g.playing.is_none(),
                            cx,
                            move |s| {
                                if !s.smoke {
                                    s.devices.scan(source)
                                }
                            },
                        )),
                )
                .when(!g.status.is_empty(), |p| {
                    p.child(label(g.status.clone(), 13., RED_LIGHT).whitespace_normal())
                });
            for (i, d) in g.devices.iter().enumerate() {
                let key = source as usize * MAX_DEVICES + i;
                let checked = d.selected;
                let edit = self.devices.editing == Some((source, i));
                let info = &d.layout;
                let count = info.leds.len();
                let blocked = info.blocked.is_some() || g.scanning;
                let title = format!("{} · {} · {} 颗", info.category, info.name, count);
                let select = tap(("extra-device", key), cx, move |s| {
                    let group = &mut s.devices.groups[source as usize];
                    if !blocked
                        && !group.scanning
                        && let Some(d) = group.devices.get_mut(i)
                    {
                        d.selected = !d.selected;
                    }
                })
                .gap(px(12.))
                .flex_1()
                .min_w_0()
                .child(
                    row()
                        .size(px(17.))
                        .flex_none()
                        .border_1()
                        .border_color(rgb(MUTED))
                        .justify_center()
                        .when(checked, |b| b.bg(rgb(RED)).child(icon("check", 14., TEXT))),
                )
                .child(label(title, 14., if blocked { DIM } else { TEXT }).truncate());
                panel = panel.child(
                    row()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .pt(px(10.))
                        .gap(px(16.))
                        .child(select)
                        .child(label(
                            info.blocked.unwrap_or(if d.custom {
                                "逐灯配色"
                            } else {
                                "同步灯效"
                            }),
                            13.,
                            MUTED,
                        ))
                        .when(!blocked, |r| {
                            r.child(link_id(
                                ("extra-edit", key),
                                if edit { "收起" } else { "配色" },
                                cx,
                                move |s| s.devices.editing = (!edit).then_some((source, i)),
                            ))
                        }),
                );
                if edit && !blocked {
                    panel = panel.child(self.led_editor(source, i, d, w, cx));
                }
            }
            page = page.child(panel);
        }
        page
    }

    fn led_editor(
        &self,
        source: Source,
        index: usize,
        d: &Device,
        w: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let brush = self.devices.brush;

        let mut palette = row().gap(px(7.));
        for (i, c) in lighting::SWATCH.into_iter().chain([0]).enumerate() {
            palette = palette.child(
                tap(("extra-color", i), cx, move |s| s.devices.brush = c)
                    .size(px(25.))
                    .rounded(px(4.))
                    .bg(rgb(c))
                    .border_2()
                    .border_color(rgb(if c == brush { TEXT } else { LINE })),
            );
        }
        palette = palette.child(
            tap("brush", cx, move |s| {
                s.picker = Some(picker::Picker::new(brush, s.palette))
            })
            .gap(px(6.))
            .child(div().size(px(20.)).bg(rgb(brush)))
            .child(label(format!("#{brush:06X}"), 13., TEXT)),
        );
        let mut tools = row().gap(px(8.)).child(btn("全部", cx, move |s| {
            s.devices.groups[source as usize].devices[index].fill(brush, |_, _| true)
        }));
        for (name, arrows) in [("WASD", false), ("方向键", true)] {
            if d.layout.leds.iter().any(|led| key_group(&led.name, arrows)) {
                tools = tools.child(btn(name, cx, move |s| {
                    s.devices.groups[source as usize].devices[index]
                        .fill(brush, |_, name| key_group(name, arrows))
                }));
            }
        }
        tools = tools
            .child(btn_enabled("撤销", !d.undo.is_empty(), cx, move |s| {
                let d = &mut s.devices.groups[source as usize].devices[index];
                if let Some(prev) = d.undo.pop() {
                    d.draft_note = "";
                    d.paint = prev
                }
            }))
            .child(btn("清空", cx, move |s| {
                s.devices.groups[source as usize].devices[index].fill(0, |_, _| true)
            }))
            .child(btn("保存配色", cx, move |s| {
                if s.smoke {
                    return;
                }
                let d = &mut s.devices.groups[source as usize].devices[index];
                d.draft_note = if drafts::save(d).is_ok() {
                    "已保存配色"
                } else {
                    "保存失败"
                };
            }))
            .child(label(d.draft_note, 12., MUTED));
        let mut editor = col()
            .bg(rgb(BG))
            .p(px(14.))
            .gap(px(12.))
            .child(
                row()
                    .justify_between()
                    .child(label(
                        "逐灯配色 · 点击灯珠或按键上色，未上色的灯珠熄灭",
                        13.,
                        MUTED,
                    ))
                    .child(btn(
                        if d.custom {
                            "改用同步灯效"
                        } else {
                            "使用逐灯配色"
                        },
                        cx,
                        move |s| {
                            let d = &mut s.devices.groups[source as usize].devices[index];
                            d.custom = !d.custom;
                            if d.custom {
                                d.selected = true
                            }
                        },
                    )),
            )
            .child(palette)
            .child(tools);
        let len = d.paint.len();
        let first = d.page * PAGE_SIZE;
        let end = (first + PAGE_SIZE).min(len);
        let grid = if matches!(d.layout.category, "键盘" | "小键盘") {
            keyboard_grid(&d.layout.leds)
        } else {
            None
        };
        if grid.is_none() && len > PAGE_SIZE {
            editor = editor.child(
                row()
                    .gap(px(12.))
                    .child(btn_enabled("上一页", first > 0, cx, move |s| {
                        s.devices.groups[source as usize].devices[index].page -= 1
                    }))
                    .child(label(format!("{}–{end} / {len}", first + 1), 13., MUTED))
                    .child(btn_enabled("下一页", end < len, cx, move |s| {
                        s.devices.groups[source as usize].devices[index].page += 1
                    })),
            );
        }
        let cols = ((w - 64.) / 76.).floor().max(1.) as usize;
        let rows = grid.unwrap_or_else(|| {
            (first..end)
                .step_by(cols)
                .map(|start| (start..(start + cols).min(end)).map(Some).collect())
                .collect()
        });
        let width = ((w - 64.) / rows.first().map_or(1, Vec::len) as f32 - 5.).min(71.);
        for keys in rows {
            let mut strip = row().gap(px(5.));
            for key in keys {
                let Some(i) = key else {
                    strip = strip.child(div().w(px(width)));
                    continue;
                };
                let led = &d.layout.leds[i];
                let name = led.name.strip_prefix("Key: ").unwrap_or(&led.name);
                let name = if name.is_empty() {
                    format!("#{}", i + 1)
                } else {
                    name.to_owned()
                };
                let color = d.paint[i];
                strip = strip.child(
                    tap(("lamp", i), cx, move |s| {
                        let d = &mut s.devices.groups[source as usize].devices[index];
                        d.fill(brush, |k, _| k == i);
                    })
                    .w(px(width))
                    .h(px(33.))
                    .px(px(4.))
                    .justify_center()
                    .bg(rgb(if color == 0 {
                        PANEL
                    } else {
                        scale(color, 0.38)
                    }))
                    .border_b_2()
                    .border_color(rgb(color))
                    .rounded(px(3.))
                    .child(label(name, 12., TEXT).truncate()),
                );
            }
            editor = editor.child(strip);
        }
        editor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_tools_paint_by_name_and_preserve_each_others_colors() {
        let device = smoke_keyboard();
        assert!(device.selected && device.custom);
        assert_eq!(device.paint[..4], [0x00bbaa; 4]);
        assert_eq!(device.paint[4..], [0xff8855; 4]);
        assert_eq!(device.undo.last().unwrap()[4..], [0; 4]);
        let grid = keyboard_grid(&device.layout.leds).unwrap();
        assert_eq!(grid[0][1], Some(0));
        assert_eq!(grid[1][3], None);
        assert_eq!(grid[1][5], Some(6));
    }

    #[test]
    fn keyboard_grid_preserves_sparse_rows_and_rejects_ambiguous_layouts() {
        let mut leds = [Led::linear(0, 2), Led::linear(1, 2)];
        leds[0].cell = Some((1, 0));
        leds[1].cell = Some((0, 1));
        assert_eq!(
            keyboard_grid(&leds).unwrap(),
            vec![vec![None, Some(1)], vec![Some(0), None]]
        );
        leds[1].cell = leds[0].cell;
        assert!(keyboard_grid(&leds).is_none());
        leds[1].cell = Some((usize::MAX, usize::MAX));
        assert!(keyboard_grid(&leds).is_none());
        assert!(key_group("Key: A", false));
        assert!(key_group("Key: Left Arrow", true));
        assert!(!key_group("Key: Left Shift", true));
    }
}
