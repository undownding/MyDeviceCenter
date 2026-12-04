use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const KEY: &str = "board_monitor_on_startup";

#[derive(Default)]
pub struct Config {
    pub auto: bool,
    pub warning: Option<String>,
}
fn file() -> io::Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| io::Error::other("LOCALAPPDATA unavailable"))?,
    )
    .join("MyDeviceCenter/config.json"))
}
fn read(path: &Path) -> io::Result<Map<String, Value>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e),
    };
    let obj: Map<String, Value> =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))?;
    if obj.get(KEY).is_some_and(|v| !v.is_boolean()) {
        return Err(io::Error::other("Expected a boolean"));
    }
    Ok(obj)
}
fn save(path: &Path, enabled: bool) -> io::Result<()> {
    let mut obj = read(path)?;
    obj.insert(KEY.into(), Value::Bool(enabled));
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| io::Error::other("Missing config directory"))?,
    )?;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&temp, serde_json::to_vec_pretty(&obj)?)?;
    if let Err(e) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}
impl Config {
    pub fn load() -> Self {
        match file().and_then(|p| read(&p)) {
            Ok(obj) => Self {
                auto: obj.get(KEY).and_then(Value::as_bool).unwrap_or(false),
                warning: None,
            },
            Err(_) => Self {
                auto: false,
                warning: Some(
                    "配置文件无法读取，已跳过自动连接。请检查 config.json 的格式和访问权限。"
                        .into(),
                ),
            },
        }
    }
    pub fn should_connect(&self, smoke: bool) -> bool {
        self.auto && !smoke
    }
    pub fn toggle(&mut self) {
        match file().and_then(|p| save(&p, !self.auto)) {
            Ok(()) => {
                self.auto = !self.auto;
                self.warning = None;
            }
            Err(_) => {
                self.warning = Some("没有保存更改。请检查 config.json 格式和目录写入权限。".into())
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_requires_explicit_opt_in() {
        assert!(!Config::default().should_connect(false));
        let c = Config {
            auto: true,
            warning: None,
        };
        assert!(c.should_connect(false));
        assert!(!c.should_connect(true));
    }
    #[test]
    fn config_roundtrip_preserves_unrelated_preferences() {
        let path = std::env::temp_dir().join(format!("mdc-{}.json", uuid::Uuid::new_v4()));
        assert!(read(&path).unwrap().is_empty());
        fs::write(&path, r#"{"other":42}"#).unwrap();
        save(&path, true).unwrap();
        let v = read(&path).unwrap();
        assert_eq!(v[KEY], true);
        assert_eq!(v["other"], 42);
        save(&path, false).unwrap();
        assert_eq!(read(&path).unwrap()[KEY], false);
        fs::write(&path, r#"{"board_monitor_on_startup":"yes"}"#).unwrap();
        assert!(read(&path).is_err());
        assert!(save(&path, true).is_err());
        fs::remove_file(path).unwrap();
    }
}
