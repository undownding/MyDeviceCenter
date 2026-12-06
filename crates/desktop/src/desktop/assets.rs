use gpui::{AssetSource, SharedString};
use std::borrow::Cow;
use std::sync::Arc;

// Thin traces can disappear when the Windows renderer samples a large image
// directly into a thumbnail. Filter the three display sizes once at startup.
pub struct BoardArt([Arc<gpui::RenderImage>; 3]);
impl BoardArt {
    pub fn load() -> Option<Self> {
        let path = resource("design/assets/board.png")?;
        let source = image::open(path).ok()?.to_rgba8();
        Some(Self([104, 154, 336].map(|side| {
            let mut buf =
                image::imageops::resize(&source, side, side, image::imageops::FilterType::Triangle);
            for pixel in buf.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Arc::new(gpui::RenderImage::new(vec![image::Frame::new(buf)]))
        })))
    }
    pub fn for_size(&self, side: f32) -> Arc<gpui::RenderImage> {
        self.0[if side <= 120. {
            0
        } else if side <= 180. {
            1
        } else {
            2
        }]
        .clone()
    }
}

pub struct Icons;

// Scalable, monochrome paths shared by the sidebar, controls and device previews.
const PATHS: &[(&str, &str)] = &[
    ("menu", "M3 5h18M3 12h18M3 19h18"),
    ("home", "M2 11 12 2l10 9M5 9v12h5v-7h4v7h5V9"),
    (
        "keyboard",
        "M2 5h20v14H2zM5 9h.4m3 0h.4m3 0h.4m3 0h.4m3 0h.4M5 12h.4m3 0h.4m3 0h.4m3 0h.4m3 0h.4M8 15h8",
    ),
    (
        "lighting",
        "M7 3h10l5 9-5 9H7l-5-9zM12 3l-5 9 5 9m0-18 5 9-5 9",
    ),
    (
        "fan",
        "M12 9C8 6 10 1 14 2c5 1 3 6 0 8m1 2c3-4 8-2 7 2-1 5-6 3-8 0m-2 1c4 3 2 8-2 7-5-1-3-6 0-8m-1-2c-3 4-8 2-7-2 1-5 6-3 8 0M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
    ),
    (
        "settings",
        "M9 3V1.8h6V4l3 2 2-1 2 5-2 1v3l2 1-2 4-2-1-3 2v2H9v-2l-3-2-2 1-2-4 2-1v-3l-2-1 2-5 2 1 3-2zM16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0",
    ),
    ("go", "M9 5l7 7-7 7"),
    ("check", "M4 12l5 5L20 6"),
    ("quiet", "M3 10h12a3 3 0 1 0-3-3M3 14h8a3 3 0 1 1-3 3"),
    (
        "normal",
        "M2 8h9a3 3 0 1 0-3-3M2 12h17a3 3 0 1 0-3-3M2 16h11a3 3 0 1 1-3 3",
    ),
    (
        "fast",
        "M1 7h9a2.5 2.5 0 1 0-2.5-2.5M1 11h18a3 3 0 1 0-3-3M1 15h17a3 3 0 1 1-3 3M1 19h9",
    ),
    ("full", "M1 3h22M3 7h18M5 11h14M8 15h8m-6 4h4m-2 3h.1"),
    (
        "tune",
        "M5 2v4m0 4v12M3 6h4v4H3ZM12 2v12m0 4v4m-2-8h4v4h-4zM19 2v6m0 4v10m-2-14h4v4h-4Z",
    ),
    (
        "solid",
        "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0",
    ),
    ("pulse", "M1 13h4l4-9 6 16 3-7h5"),
    (
        "gradient",
        "M2 5h20v14H2zM5 6v12m2.5-12v12m3-12v12m4-12v12m5-12v12",
    ),
    (
        "cycle",
        "M21 9A9.5 9.5 0 0 0 4 6L2 9m0-6v6h6M3 15a9.5 9.5 0 0 0 17 3l2-3m0 6v-6h-6",
    ),
    (
        "rainbow",
        "M2 18a10 10 0 1 1 20 0m-16 0a6 6 0 1 1 12 0m-8 0a2 2 0 1 1 4 0",
    ),
    (
        "off",
        "M4 4l16 16M7 3a10 10 0 0 1 14 14M3 7a10 10 0 0 0 14 14",
    ),
    ("flash", "M14 2 4 14h7l-1 8 10-13h-7z"),
    (
        "info",
        "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 11v6m0-10v.5",
    ),
    ("min", "M5 12h14"),
    ("max", "M5 5h14v14H5z"),
    ("restore", "M5 8h11v11H5zM8 8V5h11v11h-3"),
    ("close", "M5 5l14 14M5 19 19 5"),
    (
        "ram",
        "M2 4h20v6H2zM2 14h20v6H2zM5 6v2m3-2v2m3-2v2m3-2v2m3-2v2M5 16v2m3-2v2m3-2v2m3-2v2m3-2v2",
    ),
    (
        "strip",
        "M16 14v-4a7 7 0 1 0-7 7h13v3H9a10 10 0 1 1 10-10v4z",
    ),
    (
        "brand",
        "M2 5 12 1 22 5 17 8 12 6 7 8 7 13 12 16 12 22 2 16Z M22 8 17 11 17 14 14 16 14 22 22 17Z",
    ),
    (
        "stripes",
        "M1 8H5L13 16H9ZM8 8H12L20 16H16ZM15 8H19L27 16H23Z",
    ),
    (
        "game_mode",
        "M6 17.5h12M8.5 17.5c0-2 1.6-3.2 3.5-3.2s3.5 1.2 3.5 3.2M12 14.3V8.5M14.2 6.3a2.2 2.2 0 1 1-4.4 0 2.2 2.2 0 0 1 4.4 0",
    ),
    (
        "brightness",
        "M15.8 12a3.8 3.8 0 1 1-7.6 0 3.8 3.8 0 0 1 7.6 0M12 3.2v2.4M12 18.4v2.4M3.2 12h2.4M18.4 12h2.4M5.8 5.8l1.7 1.7M16.5 16.5l1.7 1.7M18.2 5.8l-1.7 1.7M7.5 16.5l-1.7 1.7",
    ),
    ("media_prev", "M6.5 6.5v11M17.5 6.5 9.5 12l8 5.5Z"),
    (
        "media_play",
        "M4.5 6.5 12.5 12l-8 5.5ZM15.5 6.5v11M19.5 6.5v11",
    ),
    ("media_next", "M6.5 6.5 14.5 12l-8 5.5ZM17.5 6.5v11"),
    (
        "media_mute",
        "M4 9.5h3.5L12 5.5v13l-4.5-4H4ZM15.8 9.2l4.6 5.6M20.4 9.2l-4.6 5.6",
    ),
];

impl AssetSource for Icons {
    fn load(&self, name: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if name == "board" {
            return Ok(Some(Cow::Borrowed(include_bytes!("board.svg"))));
        }
        let Some((_, path)) = PATHS.iter().find(|(id, _)| *id == name) else {
            return Ok(None);
        };
        let paint = if matches!(name, "brand" | "stripes") {
            r#"fill="white""#
        } else {
            r#"fill="none" stroke="white" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round""#
        };
        let width = if name == "stripes" { 28 } else { 24 };
        Ok(Some(Cow::Owned(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="24" viewBox="0 0 {width} 24"><path {paint} d="{path}"/></svg>"#).into_bytes())))
    }
    fn list(&self, prefix: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(PATHS
            .iter()
            .chain([&("board", "")])
            .filter_map(|(id, _)| id.starts_with(prefix).then_some((*id).into()))
            .collect())
    }
}

fn resource(relative: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let parent = exe.parent()?;
    // Installed layout first, followed by the Cargo target/{debug,release} layout.
    std::iter::once(parent.join(relative))
        .chain(
            parent
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.join(relative)),
        )
        .find(|path| path.is_file())
}
