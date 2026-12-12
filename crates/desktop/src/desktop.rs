mod assets;
mod devices;
mod fan;
mod firmware;
mod home;
mod lighting;
mod picker;
mod telemetry;
mod widgets;

use gpui::{
    AnyElement, App, Application, Background, Bounds, Context, Div, ElementId, FocusHandle,
    FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, PathBuilder,
    Pixels, Point, SharedString, Stateful, StyledImage, Svg, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowOptions, canvas, div, fill, img, linear_color_stop, linear_gradient,
    point, prelude::*, px, relative, rgb, rgba, size, svg, transparent_black,
};
use std::time::Instant;
use telemetry::Telemetry;
use widgets::*;

const TITLEBAR_HEIGHT: f32 = 38.;
const PAGE_PADDING_Y: f32 = 24.;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Fan,
    Sync,
    Effects,
    Devices,
    Keyboard,
    Logitech,
    Firmware,
    Settings,
}

type NavItem = (Page, &'static str, &'static str, Option<&'static str>);

fn peripheral_items(firmware: bool, cherry: bool, logitech: bool) -> impl Iterator<Item = NavItem> {
    [
        (firmware, Page::Firmware, "键盘固件"),
        (cherry, Page::Keyboard, "CHERRY 键盘"),
        (logitech, Page::Logitech, "PRO X RAPID"),
    ]
    .into_iter()
    .filter(|(connected, ..)| *connected)
    .enumerate()
    .map(|(i, (_, page, name))| (page, name, "keyboard", (i == 0).then_some("外设")))
}

struct Desktop {
    data: Telemetry,
    page: Page,
    last_page: Page,
    last_window_active: bool,
    collapsed: bool,
    monitor_scroll: [gpui::ScrollHandle; 5],
    confirm_remove: bool,
    picker: Option<picker::Picker>,
    palette: [Option<u32>; 8],
    fan: fan::Fans,
    lights: lighting::Lights,
    devices: devices::Devices,
    firmware: firmware::Firmware,
    drag: Option<(Drag, Bounds<Pixels>)>,
    focus: FocusHandle,
    started: Instant,
    board_image: Option<assets::BoardArt>,
    smoke: bool,
}

impl Desktop {
    fn new(window: &mut Window, cx: &mut Context<Self>, smoke: bool) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let ui = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            ui.upgrade()
                .is_none_or(|ui| !ui.read(cx).firmware.writing())
        });
        Self {
            data: Telemetry::start(cx, smoke),
            page: Page::Home,
            last_page: Page::Home,
            last_window_active: true,
            collapsed: false,
            monitor_scroll: Default::default(),
            confirm_remove: false,
            picker: None,
            palette: picker::load(),
            fan: fan::Fans::load(),
            lights: lighting::Lights::load(),
            devices: devices::Devices::new(cx),
            firmware: Default::default(),
            drag: None,
            focus,
            started: Instant::now(),
            board_image: assets::BoardArt::load(),
            smoke,
        }
    }

    fn titlebar(&self, window: &Window) -> Div {
        use WindowControlArea::*;
        let mut bar = row()
            .h(px(TITLEBAR_HEIGHT))
            .flex_none()
            .bg(rgb(0x19191a))
            .border_b_1()
            .border_color(rgb(0x222224))
            .child(
                row()
                    .flex_1()
                    .h_full()
                    .px(px(14.))
                    .gap(px(10.))
                    .window_control_area(Drag)
                    .child(icon("brand", 24., RED))
                    .child(label("MyDeviceCenter", 14., TEXT).font_weight(FontWeight::SEMIBOLD)),
            );
        for (id, area) in [
            ("min", Min),
            (
                if window.is_maximized() {
                    "restore"
                } else {
                    "max"
                },
                Max,
            ),
            ("close", Close),
        ] {
            bar = bar.child(
                row()
                    .id(id)
                    .w(px(44.))
                    .h_full()
                    .justify_center()
                    .window_control_area(area)
                    .hover(move |s| s.bg(rgb(if id == "close" { 0xd62437 } else { 0x353539 })))
                    .child(icon(id, 15., TEXT)),
            );
        }
        bar
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let mut side = col()
            .flex_none()
            .w(px(self.rail_width()))
            .h_full()
            .bg(rgb(0x19191b))
            .child(
                tap("menu", cx, |s| s.collapsed = !s.collapsed)
                    .h(px(48.))
                    .pl(px(19.))
                    .child(icon("menu", 19., MUTED)),
            );
        let items = [
            (Page::Home, "控制面板", "home", None),
            (Page::Fan, "风扇调节", "fan", Some("硬件管理")),
            (Page::Sync, "灯效同步", "lighting", None),
        ]
        .into_iter()
        .chain(peripheral_items(
            self.data.firmware_connected,
            self.data.cherry_connected(),
            self.data.logitech_connected(),
        ));
        for (page, name, glyph, section) in items {
            if let Some(title) = section {
                side = side.child(
                    div()
                        .h(px(if self.collapsed { 16. } else { 42. }))
                        .pl(px(19.))
                        .pt(px(16.))
                        .when(!self.collapsed, |d| d.child(label(title, 12., DIM))),
                );
            }
            let active = self.page == page
                || (matches!(self.page, Page::Effects | Page::Devices) && page == Page::Sync);
            side = side.child(
                tap(("nav", page as usize), cx, move |s| s.page = page)
                    .h(px(44.))
                    .pl(px(15.))
                    .gap(px(12.))
                    .border_l_4()
                    .border_color(if active {
                        rgb(RED).into()
                    } else {
                        transparent_black()
                    })
                    .when(active, |d| d.bg(gradient(0x511b24, 0x20191c)))
                    .child(icon(glyph, 19., if active { TEXT } else { MUTED }))
                    .when(!self.collapsed, |d| {
                        d.child(label(name, 14., if active { TEXT } else { MUTED }))
                    }),
            );
        }
        side.child(div().flex_1()).child(
            tap("settings", cx, |s| s.page = Page::Settings)
                .when(self.page == Page::Settings, |d| {
                    d.bg(gradient(0x511b24, 0x20191c))
                        .border_l_4()
                        .border_color(rgb(RED))
                })
                .h(px(52.))
                .gap(px(12.))
                .pl(px(19.))
                .border_t_1()
                .border_color(rgb(LINE))
                .child(icon("settings", 19., MUTED))
                .when(!self.collapsed, |d| d.child("监控与服务")),
        )
    }

    fn rail_width(&self) -> f32 {
        if self.collapsed { 58. } else { 176. }
    }

    fn key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        if k == "escape" {
            self.picker = None;
            if self.firmware.modal() {
                self.firmware.cancel();
            } else if self.confirm_remove {
                self.confirm_remove = false;
            } else if self.drag.take().is_some() {
                self.fan.cancel_drag();
            } else if self.page == Page::Settings {
                self.page = Page::Home;
            }
        } else if let Some(p) = &mut self.picker {
            if k == "enter" {
                self.commit_color()
            } else {
                p.input(k)
            }
        } else if self.page == Page::Fan && self.data.fan_read_only().is_none() {
            self.fan.nudge(k)
        }
        cx.notify()
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.page != Page::Fan {
            self.fan.clear_history();
        }
        let window_active = window.is_window_active();
        if window_active && !self.last_window_active && !self.smoke {
            self.data.wake_probe();
        }
        self.last_window_active = window_active;
        if self.page != self.last_page {
            if self.last_page == Page::Firmware {
                self.firmware.leave();
            }
            self.last_page = self.page;
            self.data
                .set_keyboard_page_active(matches!(self.page, Page::Keyboard | Page::Logitech));
            match self.page {
                Page::Keyboard if !self.smoke => self.data.auto_refresh_cherry(),
                Page::Logitech if !self.smoke => {
                    self.data.auto_refresh_logitech();
                    self.data.wake_probe();
                }
                Page::Sync | Page::Settings if !self.smoke => self.data.wake_probe(),
                _ => {}
            }
        }
        if (self.page == Page::Keyboard && !self.data.cherry_connected())
            || (self.page == Page::Logitech && !self.data.logitech_connected())
        {
            self.picker = None;
            self.drag = None;
        }
        self.lights.update_device_selection(
            self.page,
            self.data.probe.as_ref().map(|p| &p.hid_interfaces),
            self.data.system().map(|s| s.memory_rgb.is_some()),
            self.data.lighting_devices,
            self.data.logitech_device,
        );
        let viewport = window.viewport_size();
        let inset = if viewport.width < px(1200.) { 24. } else { 32. };
        let w = f32::from(viewport.width) - self.rail_width() - 2. * inset;
        let h = f32::from(viewport.height) - TITLEBAR_HEIGHT;
        let page = match self.page {
            Page::Home => self.home(w, h - 2. * PAGE_PADDING_Y, cx),
            Page::Fan => self.fans(w, h, cx),
            Page::Sync => self.sync(w, cx),
            Page::Effects => self.effects(w, window, cx),
            Page::Devices => self.devices_page(w, cx),
            Page::Keyboard => self.keyboard(w, h, window, cx),
            Page::Logitech => self.logitech_keyboard(w, h, window, cx),
            Page::Firmware => self.firmware_page(cx),
            Page::Settings => self.settings_panel(cx),
        };
        let main = div()
            .id(("page", self.page as usize))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child(
                col()
                    .w_full()
                    .px(px(inset))
                    .py(px(PAGE_PADDING_Y))
                    .child(page),
            );
        let mut root = col()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font(ui_font())
            .text_size(px(14.))
            .line_height(relative(1.5))
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) && s.drag.is_some() {
                    s.adjust(e.position, false);
                    cx.notify()
                } else if s.drag.take().is_some() {
                    s.fan.commit_drag();
                    cx.notify()
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    if s.drag.take().is_some() {
                        s.fan.commit_drag();
                        cx.notify()
                    }
                }),
            )
            .child(self.titlebar(window))
            .child(
                // A tracked focus handle prevents the default mouse-down action.
                // Keep it off the non-client area so Windows handles caption commands.
                row()
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.sidebar(cx))
                    .child(main),
            );
        if self.firmware.modal() || self.confirm_remove || self.picker.is_some() {
            let dialog = if self.firmware.modal() {
                self.firmware_dialog(cx)
            } else if self.confirm_remove {
                self.remove_service_dialog(cx)
            } else {
                self.color_dialog(cx)
            };
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(TITLEBAR_HEIGHT))
                    .occlude()
                    .bg(rgba(0x000000aa))
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(dialog),
            );
        }
        root
    }
}

pub fn run(smoke: bool) -> std::io::Result<()> {
    Application::new()
        .with_assets(assets::Icons)
        .run(move |cx: &mut App| {
            let mut initial = size(px(1440.), px(900.));
            if let Some(display) = cx.primary_display() {
                let size = display.bounds().size;
                initial.width = initial.width.min(size.width * 0.94);
                initial.height = initial.height.min(size.height * 0.90);
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, initial, cx))),
                window_min_size: Some(size(px(980.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("MyDeviceCenter".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                focus: !smoke,
                ..Default::default()
            };
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            cx.open_window(options, |window, cx| {
                if !smoke {
                    crate::instance::register(window, cx).expect("Failed to mark desktop window");
                }
                cx.new(|cx| Desktop::new(window, cx, smoke))
            })
            .expect("Failed to create desktop window");
            if !smoke {
                cx.activate(true);
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peripherals_show_only_detected_devices_under_one_heading() {
        let links = |firmware, cherry, logitech| {
            peripheral_items(firmware, cherry, logitech)
                .map(|(page, _, _, heading)| (page, heading))
                .collect::<Vec<_>>()
        };
        assert!(links(false, false, false).is_empty());
        assert_eq!(links(false, true, false), [(Page::Keyboard, Some("外设"))]);
        assert_eq!(links(false, false, true), [(Page::Logitech, Some("外设"))]);
        assert_eq!(
            links(false, true, true),
            [(Page::Keyboard, Some("外设")), (Page::Logitech, None)]
        );
        assert_eq!(links(true, false, false), [(Page::Firmware, Some("外设"))]);
        assert_eq!(
            links(true, true, true),
            [
                (Page::Firmware, Some("外设")),
                (Page::Keyboard, None),
                (Page::Logitech, None),
            ]
        );
    }
}
