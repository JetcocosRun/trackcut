//! Настройки интерфейса: язык, контейнер, папка результата, тема, окно.
//!
//! Файл `ui.ini` лежит в `%APPDATA%\TrackCut\`. Если рядом с программой есть
//! `portable.ini` или `portable.txt`, настройки пишутся рядом с программой —
//! это портативный режим (например, с флешки).

use std::path::PathBuf;

use crate::i18n::Lang;

const FILE_NAME: &str = "ui.ini";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Acceleration {
    Auto,
    Gpu,
    Cpu,
}

impl Acceleration {
    pub fn decoder(
        self,
        resolution: Option<(u32, u32)>,
        playing: bool,
    ) -> trackcut_core::preview::VideoDecoder {
        use trackcut_core::preview::VideoDecoder;
        let large = resolution.is_some_and(|(w, h)| w.max(h) >= 3840 || w.min(h) >= 2160);
        if self == Self::Gpu || (self == Self::Auto && playing && large) {
            match std::env::consts::OS {
                "windows" => VideoDecoder::D3d11va,
                "linux" => VideoDecoder::Vaapi,
                _ => VideoDecoder::Cpu,
            }
        } else {
            VideoDecoder::Cpu
        }
    }
    fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
    fn parse(code: &str) -> Self {
        match code {
            "gpu" => Self::Gpu,
            "cpu" => Self::Cpu,
            _ => Self::Auto,
        }
    }
}

/// Всё, что переживает перезапуск.
#[derive(Clone, PartialEq)]
pub struct Settings {
    pub presets: std::collections::BTreeMap<String, crate::app::series::Rule>,
    pub filter: String,
    pub sort: i8,
    pub lang: Lang,
    /// `auto` | `mkv` | `webm` | `mp4` | `mov`
    pub container: String,
    pub output_dir: Option<PathBuf>,
    pub suffix: String,
    pub keep_chapters: bool,
    pub keep_tags: bool,
    pub keep_attachments: bool,
    pub mov_text: bool,
    pub overwrite: bool,
    /// `none` | `every` | `ranges`
    pub split: String,
    pub split_minutes: f32,
    pub split_ranges: String,
    /// `dark` | `light` | `system`
    pub theme: String,
    pub notify: bool,
    pub acceleration: Acceleration,
    pub auto_update: bool,
    /// Позиция и размер окна: x, y, ширина, высота.
    pub window: Option<(f32, f32, f32, f32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            presets: Default::default(),
            filter: String::new(),
            sort: 0,
            lang: Lang::Ru,
            container: "auto".to_string(),
            output_dir: None,
            suffix: "_clean".to_string(),
            keep_chapters: true,
            keep_tags: true,
            keep_attachments: true,
            mov_text: false,
            overwrite: false,
            split: "none".to_string(),
            split_minutes: 10.0,
            split_ranges: String::new(),
            theme: "dark".to_string(),
            notify: true,
            acceleration: Acceleration::Auto,
            auto_update: true,
            window: None,
        }
    }
}

impl Settings {
    /// Читает настройки; при любой проблеме — значения по умолчанию.
    pub fn load() -> Self {
        let Some(path) = config_file() else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let line = line.trim();
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "series" => settings.presets = serde_json::from_str(value).unwrap_or_default(),
                "filter" => settings.filter = serde_json::from_str(value).unwrap_or_default(),
                "sort" => {
                    settings.sort = value
                        .parse::<i8>()
                        .ok()
                        .filter(|v| (-11..=11).contains(v))
                        .unwrap_or_default()
                }
                "lang" => {
                    if let Some(lang) = Lang::from_code(value) {
                        settings.lang = lang;
                    }
                }
                "container" => settings.container = value.to_string(),
                "output_dir" => {
                    settings.output_dir = if value.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(value))
                    };
                }
                "suffix" => settings.suffix = value.to_string(),
                "keep_chapters" => settings.keep_chapters = flag(value),
                "keep_tags" => settings.keep_tags = flag(value),
                "keep_attachments" => settings.keep_attachments = flag(value),
                "mov_text" => settings.mov_text = flag(value),
                "overwrite" => settings.overwrite = flag(value),
                "split" => settings.split = value.to_string(),
                "split_minutes" => {
                    if let Ok(minutes) = value.parse::<f32>() {
                        settings.split_minutes = minutes.clamp(1.0, 240.0);
                    }
                }
                "split_ranges" => settings.split_ranges = value.to_string(),
                "theme" => settings.theme = value.to_string(),
                "acceleration" => settings.acceleration = Acceleration::parse(value),
                "auto_update" => settings.auto_update = flag(value),
                "notify" => settings.notify = flag(value),
                "window" => settings.window = parse_window(value),
                _ => {}
            }
        }
        settings
    }

    /// Сохраняет настройки. Ошибки записи не критичны — останутся прошлые.
    pub fn save(&self) {
        let Some(path) = config_file() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = path.with_extension("tmp");
        if std::fs::write(&temp, self.encode()).is_ok() {
            let _ = std::fs::rename(&temp, &path);
        }
    }

    fn encode(&self) -> String {
        let mut text = format!(
            "filter={}\nsort={}\n",
            serde_json::to_string(&self.filter).unwrap(),
            self.sort
        );
        text.push_str(&format!(
            "series={}\n",
            serde_json::to_string(&self.presets).unwrap()
        ));
        text.push_str(&format!("lang={}\n", self.lang.code()));
        text.push_str(&format!("container={}\n", self.container));
        text.push_str(&format!(
            "output_dir={}\n",
            self.output_dir
                .as_ref()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default()
        ));
        text.push_str(&format!("suffix={}\n", self.suffix));
        text.push_str(&format!("keep_chapters={}\n", number(self.keep_chapters)));
        text.push_str(&format!("keep_tags={}\n", number(self.keep_tags)));
        text.push_str(&format!(
            "keep_attachments={}\n",
            number(self.keep_attachments)
        ));
        text.push_str(&format!("mov_text={}\n", number(self.mov_text)));
        text.push_str(&format!("overwrite={}\n", number(self.overwrite)));
        text.push_str(&format!("split={}\n", self.split));
        text.push_str(&format!("split_minutes={:.1}\n", self.split_minutes));
        text.push_str(&format!("split_ranges={}\n", self.split_ranges));
        text.push_str(&format!("theme={}\n", self.theme));
        text.push_str(&format!("acceleration={}\n", self.acceleration.code()));
        text.push_str(&format!("auto_update={}\n", number(self.auto_update)));
        text.push_str(&format!("notify={}\n", number(self.notify)));
        if let Some((x, y, width, height)) = self.window {
            text.push_str(&format!("window={x:.0},{y:.0},{width:.0},{height:.0}\n"));
        }

        text
    }
}

/// Путь к файлу настроек (или None, если некуда писать).
pub fn config_file() -> Option<PathBuf> {
    if portable() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                return Some(dir.join(FILE_NAME));
            }
        }
    }
    #[cfg(target_os = "linux")]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    #[cfg(not(target_os = "linux"))]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    Some(base.join("TrackCut").join(FILE_NAME))
}

/// Портативный режим: рядом с программой лежит portable.ini или portable.txt.
pub fn portable() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    dir.join("portable.ini").is_file() || dir.join("portable.txt").is_file()
}

fn flag(value: &str) -> bool {
    value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("yes")
}

fn number(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}

fn parse_window(value: &str) -> Option<(f32, f32, f32, f32)> {
    let parts: Vec<f32> = value
        .split(',')
        .filter_map(|part| part.trim().parse::<f32>().ok())
        .collect();
    if parts.len() != 4 {
        return None;
    }
    if parts[2] < 400.0 || parts[3] < 300.0 {
        return None;
    }
    Some((parts[0], parts[1], parts[2], parts[3]))
}

#[cfg(test)]
mod acceleration_tests {
    use super::Acceleration;
    use super::Acceleration::*;
    use trackcut_core::preview::VideoDecoder::{Cpu as Software, D3d11va};
    #[test]
    fn decoder_policy() {
        let uhd = Some((3840, 2160));
        for mode in [Auto, Cpu, Gpu] {
            assert_eq!(Acceleration::parse(mode.code()), mode);
        }
        assert_eq!(Acceleration::parse("invalid"), Auto);
        assert_eq!(Auto.decoder(uhd, false), Software);
        assert_eq!(Auto.decoder(Some((1920, 1080)), true), Software);
        assert_eq!(Cpu.decoder(uhd, true), Software);
        if cfg!(windows) {
            assert_eq!(Auto.decoder(uhd, true), D3d11va);
            assert_eq!(Gpu.decoder(None, false), D3d11va);
        }
        #[cfg(target_os = "linux")]
        {
            use trackcut_core::preview::VideoDecoder::Vaapi;
            assert_eq!(Auto.decoder(uhd, true), Vaapi);
            assert_eq!(Gpu.decoder(None, false), Vaapi);
            assert_eq!(Vaapi.attempts().collect::<Vec<_>>(), [Vaapi, Software]);
        }
        assert_eq!(D3d11va.attempts().collect::<Vec<_>>(), [D3d11va, Software]);
        assert_eq!(Software.attempts().collect::<Vec<_>>(), [Software]);
    }
}

#[test]
fn table_settings_roundtrip() {
    let settings = Settings {
        presets: [("Сезон 1".to_string(), Default::default())].into(),
        filter: " Русский = AAC \nlang=en".into(),
        sort: -8,
        ..Settings::default()
    };
    let saved = Settings::parse(&settings.encode());
    assert_eq!(saved.presets, settings.presets);
    assert_eq!(saved.filter, settings.filter);
    assert_eq!(saved.sort, -8);
    assert_eq!(saved.lang, Lang::Ru);
    assert_eq!(Settings::parse("sort=-128").sort, 0);
}
