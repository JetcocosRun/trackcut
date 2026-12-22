use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::model::{format_duration, Backend, MediaInfo, OutputContainer, StreamInfo, StreamKind};
use crate::tools::ToolPaths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeepTrack {
    /// Индекс дорожки в `MediaInfo.streams`.
    pub uid: usize,
    /// Переопределить флаг Default в выходном файле.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
    /// Переопределить флаг Forced в выходном файле.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced: Option<bool>,
    /// Сдвиг этой дорожки в миллисекундах: положительный — позже, отрицательный — раньше.
    #[serde(default)]
    pub delay_ms: i64,
}

impl KeepTrack {
    pub fn new(uid: usize) -> Self {
        Self {
            uid,
            default: None,
            forced: None,
            delay_ms: 0,
        }
    }

    pub fn with_delay(uid: usize, delay_ms: i64) -> Self {
        Self {
            delay_ms,
            ..Self::new(uid)
        }
    }
}

/// Дорожка, которую берут из другого файла.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtraTrack {
    /// Индекс дорожки в `ExtraInput::info.streams`.
    pub uid: usize,
    /// Сдвиг дорожки в миллисекундах: положительный — позже, отрицательный — раньше.
    #[serde(default)]
    pub delay_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtraInput {
    /// Метаданные файла-источника (mka/mks/mkv или целый фильм).
    pub info: MediaInfo,
    pub tracks: Vec<ExtraTrack>,
}

impl ExtraInput {
    pub fn streams(&self) -> impl Iterator<Item = &StreamInfo> {
        self.tracks
            .iter()
            .filter_map(|track| self.info.streams.get(track.uid))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitSpec {
    /// Максимальный размер каждой части, например `1000M`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// Длительность каждой части в миллисекундах.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Диапазоны (начало, конец) в миллисекундах; `None` — до конца файла.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<(u64, Option<u64>)>,
}

impl SplitSpec {
    pub fn by_size(size: impl Into<String>) -> Self {
        Self {
            size: Some(size.into()),
            duration_ms: None,
            ranges: Vec::new(),
        }
    }

    pub fn by_duration(ms: u64) -> Self {
        Self {
            size: None,
            duration_ms: Some(ms),
            ranges: Vec::new(),
        }
    }

    pub fn by_ranges(ranges: Vec<(u64, Option<u64>)>) -> Self {
        Self {
            size: None,
            duration_ms: None,
            ranges,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.size.is_none() && self.duration_ms.is_none() && self.ranges.is_empty()
    }

    /// Значение для `mkvmerge --split`.
    pub fn mkvmerge_value(&self, _duration_ms: Option<u64>) -> Option<String> {
        if let Some(size) = self.size.as_deref() {
            return Some(format!("size:{size}"));
        }
        if let Some(ms) = self.duration_ms {
            return Some(format!("duration:{}", format_timestamp(ms)));
        }
        if !self.ranges.is_empty() {
            let parts: Vec<String> = self
                .ranges
                .iter()
                .map(|(start, finish)| {
                    format!(
                        "{}-{}",
                        format_timestamp(*start),
                        finish.map(format_timestamp).unwrap_or_default()
                    )
                })
                .collect();
            return Some(format!("parts:{}", parts.join(",")));
        }
        None
    }

    /// Человеческая подпись для логов и GUI.
    pub fn label(&self) -> String {
        if let Some(size) = self.size.as_deref() {
            return format!("по {size}");
        }
        if let Some(ms) = self.duration_ms {
            return format!("по {}", format_duration(ms));
        }
        self.ranges
            .iter()
            .map(|(start, end)| match end {
                Some(end) => format!("{}–{}", format_duration(*start), format_duration(*end)),
                None => format!("с {}", format_duration(*start)),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// `HH:MM:SS.mmm` — формат времени mkvmerge.
pub fn format_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}

/// Разбирает время из `90`, `90s`, `01:30`, `00:01:30.500`.
pub fn parse_time_ms(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches(['s', 'с', 'S', 'С']);
    if text.is_empty() {
        return None;
    }
    let parts: Vec<&str> = text.split(':').collect();
    let to_ms = |value: &str| -> Option<f64> {
        let value = value.trim().replace(',', ".");
        if value.is_empty() {
            return None;
        }
        value.parse::<f64>().ok().filter(|v| *v >= 0.0)
    };
    let seconds = match parts.as_slice() {
        [seconds] => to_ms(seconds)?,
        [minutes, seconds] => to_ms(minutes)? * 60.0 + to_ms(seconds)?,
        [hours, minutes, seconds] => {
            to_ms(hours)? * 3600.0 + to_ms(minutes)? * 60.0 + to_ms(seconds)?
        }
        _ => return None,
    };
    let ms = (seconds * 1000.0).round();
    (ms < u64::MAX as f64).then_some(ms as u64)
}

/// Разбирает диапазоны вида `00:01:00-00:05:00, 00:10:00-`.
pub fn parse_ranges(text: &str) -> Option<Vec<(u64, Option<u64>)>> {
    let mut ranges = Vec::new();
    for item in text.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (start, end) = match item.split_once('-') {
            Some((start, end)) => (start.trim(), Some(end.trim())),
            None => (item, None),
        };
        let start = parse_time_ms(start)?;
        let end = match end {
            Some("") => None,
            Some(end) => Some(parse_time_ms(end)?),
            None => None,
        };
        if let Some(end) = end {
            if end <= start {
                return None;
            }
        }
        ranges.push((start, end));
    }
    if ranges.is_empty() {
        None
    } else {
        Some(ranges)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MuxPlan {
    pub input: PathBuf,
    pub output: PathBuf,
    pub container: OutputContainer,
    pub keep: Vec<KeepTrack>,
    pub keep_chapters: bool,
    #[serde(default)]
    pub edits: crate::editing::Edits,
    pub keep_tags: bool,
    pub keep_attachments: bool,
    #[serde(default)]
    pub convert_subtitles_to_mov_text: bool,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<Backend>,
    /// Файлы-источники дополнительных дорожек.
    #[serde(default)]
    pub extras: Vec<ExtraInput>,
    /// Импорт глав из внешнего файла вместо глав источника.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapters_file: Option<PathBuf>,
    /// Нарезка результата на части.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitSpec>,
    /// Файлы, которые приклеиваются к основному (mkvmerge `+файл`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub append: Vec<PathBuf>,
}

impl MuxPlan {
    pub fn keep_all(info: &MediaInfo, output: PathBuf, container: OutputContainer) -> Self {
        Self {
            input: info.path.clone(),
            output,
            container,
            keep: info
                .streams
                .iter()
                .enumerate()
                .filter(|(_, stream)| stream.kind.is_selectable())
                .map(|(uid, _)| KeepTrack::new(uid))
                .collect(),
            keep_chapters: true,
            edits: Default::default(),
            keep_tags: true,
            keep_attachments: true,
            convert_subtitles_to_mov_text: false,
            overwrite: false,
            backend: None,
            extras: Vec::new(),
            chapters_file: None,
            split: None,
            append: Vec::new(),
        }
    }

    pub fn kept_streams<'a>(&'a self, info: &'a MediaInfo) -> Vec<&'a StreamInfo> {
        self.keep
            .iter()
            .filter_map(|entry| info.streams.get(entry.uid))
            .collect()
    }

    /// Все дорожки из внешних файлов.
    pub fn extra_streams(&self) -> Vec<&StreamInfo> {
        self.extras.iter().flat_map(ExtraInput::streams).collect()
    }

    pub fn has_extras(&self) -> bool {
        self.extras.iter().any(|extra| !extra.tracks.is_empty())
    }

    pub fn is_kept(&self, uid: usize) -> bool {
        self.keep.iter().any(|entry| entry.uid == uid)
    }
}

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub backend: Backend,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub output_part: PathBuf,
    pub output_final: PathBuf,
    /// Если задано — инструмент создаст несколько файлов `<part>-NNN`.
    pub split: Option<SplitSpec>,
}

#[derive(Debug, Clone)]
pub struct PreparedCommand {
    pub(crate) _sidecars: crate::editing::Sidecars,
    pub spec: CommandSpec,
    pub warnings: Vec<String>,
}

pub fn prepare(info: &MediaInfo, plan: &MuxPlan, tools: &ToolPaths) -> Result<PreparedCommand> {
    let mut warnings = validate(info, plan)?;
    let backend = resolve_backend(info, plan, tools, &mut warnings)?;

    let output_final = plan.output.clone();
    let output_part = part_path(&output_final, plan.container.extension());

    let mut sidecars = crate::editing::Sidecars::default();
    let spec = match backend {
        Backend::Mkvmerge => {
            let program = tools.mkvmerge()?;
            let args = mkvmerge_args(info, plan, &output_part, &mut sidecars)?;
            CommandSpec {
                backend,
                program,
                args,
                output_part,
                output_final,
                split: plan.split.clone(),
            }
        }
        Backend::Ffmpeg => {
            let program = tools.ffmpeg()?;
            let args = ffmpeg_args(info, plan, &output_part, &mut sidecars)?;
            CommandSpec {
                backend,
                program,
                args,
                output_part,
                output_final,
                split: None,
            }
        }
    };

    Ok(PreparedCommand {
        spec,
        warnings,
        _sidecars: sidecars,
    })
}

fn resolve_backend(
    info: &MediaInfo,
    plan: &MuxPlan,
    tools: &ToolPaths,
    warnings: &mut Vec<String>,
) -> Result<Backend> {
    let all_have_mkv_ids = plan
        .keep
        .iter()
        .filter_map(|entry| info.streams.get(entry.uid))
        .chain(plan.extra_streams())
        .all(|stream| stream.mkv_id.is_some());

    let needs_mkvmerge =
        plan.split.is_some() || !plan.append.is_empty() || plan.chapters_file.is_some();

    let prefer_mkvmerge = needs_mkvmerge
        || (plan.container.supports_mkvmerge()
            && tools.mkvmerge.is_some()
            && all_have_mkv_ids
            && !info.has_buttons());

    let requested = plan.backend.unwrap_or(if prefer_mkvmerge {
        Backend::Mkvmerge
    } else {
        Backend::Ffmpeg
    });

    match requested {
        Backend::Mkvmerge => {
            if tools.mkvmerge.is_none() {
                if needs_mkvmerge {
                    return Err(Error::ToolMissing("mkvmerge"));
                }
                if tools.ffmpeg.is_some() {
                    warnings.push(
                        "mkvmerge не найден — использую ffmpeg (вложения и часть тегов могут не сохраниться)"
                            .to_string(),
                    );
                    return Ok(Backend::Ffmpeg);
                }
                return Err(Error::ToolMissing("mkvmerge"));
            }
            if !all_have_mkv_ids {
                if needs_mkvmerge {
                    return Err(Error::InvalidPlan(
                        "для нарезки, склейки или импорта глав нужны ID дорожек mkvmerge"
                            .to_string(),
                    ));
                }
                if tools.ffmpeg.is_some() {
                    warnings.push(
                        "для части дорожек нет ID mkvmerge — переключаюсь на ffmpeg".to_string(),
                    );
                    return Ok(Backend::Ffmpeg);
                }
                return Err(Error::InvalidPlan(
                    "не удалось определить ID дорожек для mkvmerge".to_string(),
                ));
            }
            if info.has_buttons() {
                warnings.push("кнопки (menu buttons) не переносятся".to_string());
            }
            Ok(Backend::Mkvmerge)
        }
        Backend::Ffmpeg => {
            if tools.ffmpeg.is_none() {
                return Err(Error::ToolMissing("ffmpeg"));
            }
            if plan.keep_attachments && !info.attachments.is_empty() {
                warnings.push(
                    "ffmpeg не переносит вложения (шрифты для ASS): выберите MKV + mkvmerge, чтобы их сохранить"
                        .to_string(),
                );
            }
            Ok(Backend::Ffmpeg)
        }
    }
}

/// Возвращает предупреждения или ошибку, если план невыполним.
pub fn validate(info: &MediaInfo, plan: &MuxPlan) -> Result<Vec<String>> {
    plan.edits.validate(info)?;
    if plan.keep.is_empty() {
        return Err(Error::InvalidPlan(
            "не выбрано ни одной дорожки — удалять нечего".to_string(),
        ));
    }

    let mut seen = std::collections::HashSet::new();
    for entry in &plan.keep {
        if !seen.insert(entry.uid) {
            return Err(Error::InvalidPlan(format!(
                "дорожка {} указана дважды",
                entry.uid + 1
            )));
        }
        let stream = info.streams.get(entry.uid).ok_or_else(|| {
            Error::InvalidPlan(format!("дорожка с индексом {} не найдена", entry.uid))
        })?;
        if !stream.kind.is_selectable() {
            return Err(Error::InvalidPlan(format!(
                "дорожку «{}» нельзя оставить: тип {}",
                stream.display_name(),
                stream.kind.label_ru()
            )));
        }
    }

    let same_path = paths_equal(&info.path, &plan.output) || paths_equal(&plan.input, &plan.output);
    if same_path {
        return Err(Error::InvalidPlan(
            "выходной файл совпадает с исходным — исходник перезаписывать нельзя".to_string(),
        ));
    }

    if plan.output.exists() && !plan.overwrite {
        return Err(Error::OutputExists(plan.output.clone()));
    }

    if plan.backend == Some(Backend::Mkvmerge) && !plan.container.supports_mkvmerge() {
        return Err(Error::InvalidPlan(
            "mkvmerge не поддерживает вывод в MP4/MOV".into(),
        ));
    }
    if plan.backend == Some(Backend::Ffmpeg)
        && (plan.split.is_some() || !plan.append.is_empty() || plan.chapters_file.is_some())
    {
        return Err(Error::InvalidPlan(
            "для нарезки, склейки и импорта глав требуется mkvmerge".into(),
        ));
    }

    if let Some(split) = &plan.split {
        if split.duration_ms == Some(0) {
            return Err(Error::InvalidPlan(
                "длительность части должна быть больше нуля".into(),
            ));
        }
        if split.is_empty() {
            return Err(Error::InvalidPlan(
                "нарезка выбрана, но не задан размер или диапазон".to_string(),
            ));
        }
        if !plan.container.supports_mkvmerge() {
            return Err(Error::InvalidPlan(
                "нарезка пока поддерживается только для MKV и WebM".to_string(),
            ));
        }
        if let Some(size) = split.size.as_deref() {
            if size.trim().is_empty() {
                return Err(Error::InvalidPlan(
                    "пустой размер части для нарезки".to_string(),
                ));
            }
        }
    }

    if !plan.append.is_empty() && !plan.container.supports_mkvmerge() {
        return Err(Error::InvalidPlan(
            "склейка (append) пока поддерживается только для MKV и WebM".to_string(),
        ));
    }

    for path in &plan.append {
        if !path.is_file() {
            return Err(Error::InvalidPlan(format!(
                "файл для склейки не найден: {}",
                path.display()
            )));
        }
        if paths_equal(path, &plan.output) {
            return Err(Error::InvalidPlan(
                "выходной файл совпадает с одним из склеиваемых".to_string(),
            ));
        }
    }

    if let Some(chapters) = &plan.chapters_file {
        if paths_equal(chapters, &plan.output) {
            return Err(Error::InvalidPlan(
                "выходной файл совпадает с файлом глав".into(),
            ));
        }
        if !chapters.is_file() {
            return Err(Error::InvalidPlan(format!(
                "файл глав не найден: {}",
                chapters.display()
            )));
        }
        if !plan.container.supports_mkvmerge() {
            return Err(Error::InvalidPlan(
                "импорт глав поддерживается только для MKV и WebM".to_string(),
            ));
        }
    }

    let mut warnings = Vec::new();
    validate_extras(plan, &mut warnings)?;

    let mut all_streams: Vec<&StreamInfo> = plan.kept_streams(info);
    all_streams.extend(plan.extra_streams());

    if !all_streams.iter().any(|s| s.kind == StreamKind::Video) {
        warnings.push("в выходе не останется видео".to_string());
    }
    if !all_streams.iter().any(|s| s.kind == StreamKind::Audio) {
        warnings.push("в выходе не останется аудио".to_string());
    }

    check_container_compatibility(info, plan, &all_streams, &mut warnings)?;
    Ok(warnings)
}

/// Проверяет файлы-источники дополнительных дорожек.
fn validate_extras(plan: &MuxPlan, warnings: &mut Vec<String>) -> Result<()> {
    if plan.extras.is_empty() {
        return Ok(());
    }

    let mut seen_paths: Vec<&Path> = Vec::new();
    for extra in &plan.extras {
        if extra.tracks.is_empty() {
            continue;
        }
        if paths_equal(&extra.info.path, &plan.output) {
            return Err(Error::InvalidPlan(
                "выходной файл совпадает с файлом-источником внешней дорожки".to_string(),
            ));
        }
        if seen_paths
            .iter()
            .any(|path| paths_equal(path, &extra.info.path))
        {
            return Err(Error::InvalidPlan(format!(
                "файл «{}» добавлен дважды",
                extra.info.path.display()
            )));
        }
        seen_paths.push(&extra.info.path);

        let mut seen_uids = std::collections::HashSet::new();
        for track in &extra.tracks {
            if !seen_uids.insert(track.uid) {
                return Err(Error::InvalidPlan(format!(
                    "дорожка {} из «{}» указана дважды",
                    track.uid + 1,
                    extra.info.path.display()
                )));
            }
            let stream = extra.info.streams.get(track.uid).ok_or_else(|| {
                Error::InvalidPlan(format!(
                    "в «{}» нет дорожки с индексом {}",
                    extra.info.path.display(),
                    track.uid
                ))
            })?;
            if !stream.kind.is_selectable() {
                return Err(Error::InvalidPlan(format!(
                    "из «{}» нельзя взять дорожку «{}»: тип {}",
                    extra.info.path.display(),
                    stream.display_name(),
                    stream.kind.label_ru()
                )));
            }
        }

        if !extra.info.attachments.is_empty() && plan.keep_attachments {
            warnings.push(format!(
                "вложения из «{}» не переносятся — берутся только дорожки",
                extra.info.path.display()
            ));
        }
    }

    Ok(())
}

fn check_container_compatibility(
    info: &MediaInfo,
    plan: &MuxPlan,
    kept: &[&StreamInfo],
    warnings: &mut Vec<String>,
) -> Result<()> {
    if plan.container == OutputContainer::Webm {
        let bad: Vec<String> = kept
            .iter()
            .filter(|stream| !webm_compatible(stream))
            .map(|stream| {
                format!(
                    "{} «{}» ({})",
                    stream.kind.label_ru(),
                    stream.display_name(),
                    stream.codec_display()
                )
            })
            .collect();
        if !bad.is_empty() {
            return Err(Error::InvalidPlan(format!(
                "WebM не поддерживает: {}. Выберите MKV — он принимает любые кодеки без перекодирования.",
                bad.join(", ")
            )));
        }
    }

    if plan.container.is_mp4_family() {
        if kept
            .iter()
            .any(|stream| stream.kind == StreamKind::Subtitle && stream.is_image_subtitle())
        {
            return Err(Error::InvalidPlan(
                "MP4/MOV не поддерживает графические субтитры (PGS/VobSub). Удалите их или выберите MKV."
                    .to_string(),
            ));
        }

        if kept.iter().any(|stream| stream.needs_mov_text()) {
            if plan.convert_subtitles_to_mov_text {
                warnings.push(
                    "субтитры будут сконвертированы в MOV text — это единственное исключение из правила «без перекодирования»"
                        .to_string(),
                );
            } else {
                return Err(Error::InvalidPlan(
                    "MP4/MOV не хранит SRT/ASS напрямую: включите «конвертировать субтитры в MOV text» или удалите субтитры"
                        .to_string(),
                ));
            }
        }
    }

    if info.duration_ms.is_none() {
        warnings.push("не удалось определить длительность файла".to_string());
    }

    Ok(())
}

fn webm_compatible(stream: &StreamInfo) -> bool {
    let raw = stream.codec_raw.to_ascii_lowercase();
    match stream.kind {
        StreamKind::Video => raw.contains("vp8") || raw.contains("vp9") || raw.contains("av1"),
        StreamKind::Audio => raw.contains("opus") || raw.contains("vorbis"),
        StreamKind::Subtitle => raw.contains("webvtt"),
        _ => false,
    }
}

fn mkvmerge_args(
    info: &MediaInfo,
    plan: &MuxPlan,
    output_part: &Path,
    sidecars: &mut crate::editing::Sidecars,
) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = Vec::new();
    args.push("--gui-mode".into());
    args.push("-o".into());
    args.push(output_part.into());

    let kept = plan.kept_streams(info);
    let order = kept
        .iter()
        .filter_map(|s| s.mkv_id)
        .map(|id| format!("0:{id}"))
        .collect::<Vec<_>>();
    if !order.is_empty() {
        args.extend(["--track-order".into(), order.join(",").into()]);
    }
    plan.edits.mkv(info, plan, sidecars, &mut args)?;
    let ids_for = |kind: StreamKind| -> Vec<String> {
        kept.iter()
            .filter(|stream| stream.kind == kind)
            .filter_map(|stream| stream.mkv_id)
            .map(|id| id.to_string())
            .collect()
    };

    let video = ids_for(StreamKind::Video);
    let audio = ids_for(StreamKind::Audio);
    let subtitles = ids_for(StreamKind::Subtitle);

    if video.is_empty() {
        args.push("-D".into());
    } else {
        args.push("-d".into());
        args.push(video.join(",").into());
    }
    if audio.is_empty() {
        args.push("-A".into());
    } else {
        args.push("-a".into());
        args.push(audio.join(",").into());
    }
    if subtitles.is_empty() {
        args.push("-S".into());
    } else {
        args.push("-s".into());
        args.push(subtitles.join(",").into());
    }
    args.push("-B".into());

    if !plan.keep_chapters || plan.chapters_file.is_some() || plan.edits.chapters.is_some() {
        args.push("--no-chapters".into());
    }
    if !plan.keep_tags {
        args.push("--no-global-tags".into());
        args.push("--no-track-tags".into());
    }
    if !plan.keep_attachments {
        args.push("--no-attachments".into());
    }

    if let Some(chapters) = &plan.chapters_file {
        args.push("--chapters".into());
        args.push(chapters.clone().into_os_string());
    }

    if let Some(split) = &plan.split {
        if let Some(value) = split.mkvmerge_value(info.duration_ms) {
            args.push("--split".into());
            args.push(value.into());
        }
    }

    for entry in &plan.keep {
        let Some(stream) = info.streams.get(entry.uid) else {
            continue;
        };
        let Some(id) = stream.mkv_id else {
            continue;
        };
        if let Some(default) = entry.default {
            args.push("--default-track".into());
            args.push(format!("{id}:{}", yes_no(default)).into());
        }
        if let Some(forced) = entry.forced {
            args.push("--forced-track".into());
            args.push(format!("{id}:{}", yes_no(forced)).into());
        }
        if entry.delay_ms != 0 {
            args.push("--sync".into());
            args.push(format!("{id}:{}", entry.delay_ms).into());
        }
    }

    args.push(info.path.clone().into_os_string());

    for path in &plan.append {
        args.push("+".into());
        args.push(path.clone().into_os_string());
    }

    for extra in &plan.extras {
        if extra.tracks.is_empty() {
            continue;
        }
        let selected: Vec<&StreamInfo> = extra.streams().collect();
        let ids_for = |kind: StreamKind| -> Vec<String> {
            selected
                .iter()
                .filter(|stream| stream.kind == kind)
                .filter_map(|stream| stream.mkv_id)
                .map(|id| id.to_string())
                .collect()
        };
        let video = ids_for(StreamKind::Video);
        let audio = ids_for(StreamKind::Audio);
        let subtitles = ids_for(StreamKind::Subtitle);
        if video.is_empty() {
            args.push("-D".into());
        } else {
            args.push("-d".into());
            args.push(video.join(",").into());
        }
        if audio.is_empty() {
            args.push("-A".into());
        } else {
            args.push("-a".into());
            args.push(audio.join(",").into());
        }
        if subtitles.is_empty() {
            args.push("-S".into());
        } else {
            args.push("-s".into());
            args.push(subtitles.join(",").into());
        }
        args.push("-B".into());
        args.push("--no-chapters".into());
        args.push("--no-global-tags".into());
        args.push("--no-track-tags".into());
        args.push("--no-attachments".into());

        for track in &extra.tracks {
            let Some(stream) = extra.info.streams.get(track.uid) else {
                continue;
            };
            let Some(id) = stream.mkv_id else {
                continue;
            };
            if track.delay_ms != 0 {
                args.push("--sync".into());
                args.push(format!("{id}:{}", track.delay_ms).into());
            }
            if let Some(default) = track.default {
                args.push("--default-track".into());
                args.push(format!("{id}:{}", yes_no(default)).into());
            }
            if let Some(forced) = track.forced {
                args.push("--forced-track".into());
                args.push(format!("{id}:{}", yes_no(forced)).into());
            }
        }

        args.push(extra.info.path.clone().into_os_string());
    }

    Ok(args)
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

pub(crate) fn ffmpeg_index(stream: &StreamInfo) -> Result<usize> {
    stream.ff_index.ok_or_else(|| {
        Error::InvalidPlan(format!(
            "нет индекса ffmpeg для дорожки «{}» — проверьте ffprobe",
            stream.display_name()
        ))
    })
}

fn ffmpeg_args(
    info: &MediaInfo,
    plan: &MuxPlan,
    output_part: &Path,
    sidecars: &mut crate::editing::Sidecars,
) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-i".into(),
        info.path.clone().into_os_string(),
    ];
    // -itsoffset действует на весь вход. Открываем источник один раз на
    // каждый сдвиг, сохраняя порядок -map и вход 0 для тегов и глав.
    let mut inputs = std::collections::HashMap::from([((&info.path, 0i64), 0usize)]);
    let mut maps: Vec<OsString> = Vec::new();
    let mut convert = Vec::new();
    let tracks = plan
        .keep
        .iter()
        .map(|t| (info, t.uid, t.delay_ms, t.default, t.forced))
        .chain(plan.extras.iter().flat_map(|extra| {
            extra
                .tracks
                .iter()
                .map(move |t| (&extra.info, t.uid, t.delay_ms, t.default, t.forced))
        }));
    for (position, (source, uid, delay, default, forced)) in tracks.enumerate() {
        let stream = &source.streams[uid]; // проверено в validate
        let index = ffmpeg_index(stream)?;
        let next = inputs.len();
        let input = inputs.entry((&source.path, delay)).or_insert_with(|| {
            if delay != 0 {
                args.push("-itsoffset".into());
                args.push(format!("{:.3}", delay as f64 / 1000.0).into());
            }
            args.push("-i".into());
            args.push(source.path.clone().into_os_string());
            next
        });
        if plan.container.is_mp4_family()
            && plan.convert_subtitles_to_mov_text
            && stream.needs_mov_text()
        {
            convert.push(position);
        }
        maps.push("-map".into());
        maps.push(format!("{input}:{index}").into());
        let mut flags = String::new();
        for (flag, name) in [(default, "default"), (forced, "forced")] {
            if let Some(enabled) = flag {
                flags.push(if enabled { '+' } else { '-' });
                flags.push_str(name);
            }
        }
        if !flags.is_empty() {
            maps.push(format!("-disposition:{position}").into());
            maps.push(flags.into());
        }
    }
    let chapter_input = plan
        .edits
        .ffmpeg(info, plan, sidecars, &mut args, inputs.len())?;
    args.extend(maps);

    args.push("-c".into());
    args.push("copy".into());

    for position in convert {
        args.push(format!("-c:{position}").into());
        args.push("mov_text".into());
    }

    args.push("-map_metadata".into());
    args.push(if plan.keep_tags { "0" } else { "-1" }.into());

    args.push("-map_chapters".into());
    let copy_chapters = plan.keep_chapters && info.chapters_count > 0;
    args.push(
        chapter_input
            .unwrap_or(if copy_chapters { 0 } else { -1 })
            .to_string()
            .into(),
    );

    if plan.container.is_mp4_family() {
        args.push("-movflags".into());
        args.push(
            if plan.edits.tags.is_some() {
                "+faststart+use_metadata_tags"
            } else {
                "+faststart"
            }
            .into(),
        );
    }

    args.push("-progress".into());
    args.push("pipe:1".into());
    args.push("-nostats".into());
    args.push("-loglevel".into());
    args.push("error".into());

    args.push(output_part.into());
    Ok(args)
}

pub(crate) fn part_path(output: &Path, extension: &str) -> PathBuf {
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    let stem = output
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "output".to_string());
    parent.join(format!("{stem}.part.{extension}"))
}

pub fn paths_equal(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

fn path_key(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let cleaned = path_clean(&absolute);
    #[cfg(windows)]
    let cleaned = PathBuf::from(cleaned.to_string_lossy().to_lowercase());
    cleaned
}

fn path_clean(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// Имя выходного файла по умолчанию: `<stem>_clean.<ext>`.
pub fn default_output_path(input: &Path, container: OutputContainer, suffix: &str) -> PathBuf {
    let parent = input.parent().unwrap_or_else(|| Path::new("."));
    OutputNames::default().reserve(input, parent, container, suffix, false)
}

/// Имена, уже занятые исходниками или другими заданиями одной очереди.
#[derive(Default)]
pub struct OutputNames {
    taken: std::collections::HashSet<PathBuf>,
}

impl OutputNames {
    pub fn protect(&mut self, path: &Path) {
        self.taken.insert(path_key(path));
    }

    pub fn reserve(
        &mut self,
        input: &Path,
        dir: &Path,
        container: OutputContainer,
        suffix: &str,
        overwrite: bool,
    ) -> PathBuf {
        let stem = input
            .file_stem()
            .unwrap_or_else(|| std::ffi::OsStr::new("output"))
            .to_string_lossy();
        let ext = container.extension();
        let mut candidate = dir.join(format!("{stem}{suffix}.{ext}"));
        let mut index = 1;
        while (!overwrite && candidate.exists()) || !self.taken.insert(path_key(&candidate)) {
            candidate = dir.join(format!("{stem}{suffix} ({index}).{ext}"));
            index += 1;
        }
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StreamKind;
    use std::collections::BTreeMap;

    fn tools() -> ToolPaths {
        ToolPaths {
            ffmpeg: Some(PathBuf::from("ffmpeg")),
            ffprobe: Some(PathBuf::from("ffprobe")),
            mkvmerge: Some(PathBuf::from("mkvmerge")),
        }
    }

    fn stream(
        kind: StreamKind,
        mkv_id: u32,
        ff_index: usize,
        codec_raw: &str,
        language: &str,
    ) -> StreamInfo {
        StreamInfo {
            kind,
            mkv_id: Some(mkv_id),
            ff_index: Some(ff_index),
            codec: codec_raw.to_string(),
            codec_raw: codec_raw.to_string(),
            language: Some(language.to_string()),
            title: Some(format!("{language} track")),
            tags: BTreeMap::new(),
            channels: (kind == StreamKind::Audio).then_some(2),
            channel_layout: None,
            sample_rate: (kind == StreamKind::Audio).then_some(48_000),
            resolution: (kind == StreamKind::Video).then_some((1920, 1080)),
            fps: (kind == StreamKind::Video).then_some(23.976),
            bitrate: Some(4_000_000),
            delay_ms: None,
            duration_ms: None,
            default: mkv_id == 0,
            forced: false,
            size_bytes: None,
        }
    }

    fn sample_info() -> MediaInfo {
        MediaInfo {
            path: PathBuf::from("input.mkv"),
            container: "Matroska".to_string(),
            duration_ms: Some(3_600_000),
            streams: vec![
                stream(StreamKind::Video, 0, 0, "V_MPEGH/ISO/HEVC", "und"),
                stream(StreamKind::Audio, 1, 1, "A_AAC", "rus"),
                stream(StreamKind::Audio, 2, 2, "A_AC3", "eng"),
                stream(StreamKind::Subtitle, 3, 3, "S_TEXT/UTF8", "rus"),
            ],
            chapters: vec![
                crate::model::Chapter::new(0, Some(60_000), Some("Intro".to_string())),
                crate::model::Chapter::new(60_000, Some(120_000), None),
                crate::model::Chapter::new(120_000, None, Some("End".to_string())),
            ],
            chapters_count: 3,
            attachments: Vec::new(),
            tags: BTreeMap::new(),
        }
    }

    fn plan(container: OutputContainer, keep: Vec<usize>) -> MuxPlan {
        MuxPlan {
            input: PathBuf::from("input.mkv"),
            output: PathBuf::from("output.mkv"),
            container,
            keep: keep.into_iter().map(KeepTrack::new).collect(),
            keep_chapters: true,
            edits: Default::default(),
            keep_tags: true,
            keep_attachments: true,
            convert_subtitles_to_mov_text: false,
            overwrite: true,
            backend: None,
            extras: Vec::new(),
            chapters_file: None,
            split: None,
            append: Vec::new(),
        }
    }

    fn command_line(prepared: &PreparedCommand) -> String {
        prepared
            .spec
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn batch_names_respect_sources_and_prior_jobs_even_with_overwrite() {
        let mut names = OutputNames::default();
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        names.protect(&dir.join("clip_clean.mkv"));
        let mut reserve =
            |path: &str| names.reserve(Path::new(path), dir, OutputContainer::Mkv, "_clean", true);
        assert_eq!(reserve("a/clip.mp4"), dir.join("clip_clean (1).mkv"));
        assert_eq!(reserve("b/clip.mkv"), dir.join("clip_clean (2).mkv"));
    }

    #[test]
    fn ffmpeg_reuses_inputs_by_delay_and_keeps_track_order() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mp4, vec![0, 1, 2]);
        plan.keep[1].delay_ms = 250;
        plan.keep[2].delay_ms = 250;
        let mut extra = dub_extra(0);
        extra
            .info
            .streams
            .push(stream(StreamKind::Audio, 1, 1, "A_AAC", "eng"));
        extra.tracks.push(ExtraTrack {
            uid: 1,
            delay_ms: -125,
            default: None,
            forced: None,
        });
        plan.extras.push(extra);
        let line = command_line(&prepare(&info, &plan, &tools()).unwrap());
        assert_eq!(line.matches("-i input.mkv").count(), 2);
        assert!(
            line.contains("-i dub.mka -itsoffset -0.125 -i dub.mka"),
            "{line}"
        );
        assert!(
            line.contains("-map 0:0 -map 1:1 -map 1:2 -map 2:0 -disposition:3 +default -map 3:1"),
            "{line}"
        );
    }

    #[test]
    fn rejects_missing_indices_and_incompatible_backends() {
        let mut info = sample_info();
        info.streams[1].ff_index = None;
        let mut job = plan(OutputContainer::Mp4, vec![0, 1]);
        assert!(matches!(
            prepare(&info, &job, &tools()),
            Err(Error::InvalidPlan(_))
        ));
        job.backend = Some(Backend::Mkvmerge);
        assert!(matches!(
            prepare(&info, &job, &tools()),
            Err(Error::InvalidPlan(_))
        ));
        let mut split = plan(OutputContainer::Mkv, vec![0]);
        split.backend = Some(Backend::Ffmpeg);
        split.split = Some(SplitSpec::by_duration(5000));
        assert!(matches!(
            prepare(&info, &split, &tools()),
            Err(Error::InvalidPlan(_))
        ));
    }

    #[test]
    fn mp4_copies_existing_mov_text() {
        let mut info = sample_info();
        info.streams[3].codec_raw = "mov_text".into();
        let plan = plan(OutputContainer::Mp4, vec![0, 3]);
        let line = command_line(&prepare(&info, &plan, &tools()).unwrap());
        assert!(line.contains("-c copy") && !line.contains("mov_text"));
    }

    #[test]
    fn mkvmerge_keeps_only_selected_tracks() {
        let info = sample_info();
        let plan = plan(OutputContainer::Mkv, vec![0, 1]);
        let prepared = prepare(&info, &plan, &tools()).unwrap();
        assert_eq!(prepared.spec.backend, Backend::Mkvmerge);
        let line = command_line(&prepared);
        assert!(line.contains("-d 0"), "{line}");
        assert!(line.contains("-a 1"), "{line}");
        assert!(line.contains("-S"), "{line}");
        assert!(line.contains("-B"), "{line}");
        assert!(line.contains("input.mkv"), "{line}");
        assert!(prepared.spec.output_part.ends_with("output.part.mkv"));
    }

    #[test]
    fn mkvmerge_applies_default_and_forced_overrides() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mkv, vec![0, 1]);
        plan.keep[1].default = Some(false);
        plan.keep[1].forced = Some(true);
        let line = command_line(&prepare(&info, &plan, &tools()).unwrap());
        assert!(line.contains("--default-track 1:no"), "{line}");
        assert!(line.contains("--forced-track 1:yes"), "{line}");
    }

    #[test]
    fn ffmpeg_maps_global_stream_indices() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mp4, vec![0, 2]);
        plan.backend = Some(Backend::Ffmpeg);
        let prepared = prepare(&info, &plan, &tools()).unwrap();
        let line = command_line(&prepared);
        assert_eq!(prepared.spec.backend, Backend::Ffmpeg);
        assert!(line.contains("-map 0:0"), "{line}");
        assert!(line.contains("-map 0:2"), "{line}");
        assert!(line.contains("-c copy"), "{line}");
        assert!(line.contains("-movflags +faststart"), "{line}");
        assert!(!line.contains("-map 0:1"), "{line}");
    }

    #[test]
    fn mp4_text_subtitles_require_mov_text_or_blocking() {
        let info = sample_info();
        let blocked_plan = plan(OutputContainer::Mp4, vec![0, 3]);
        let err = prepare(&info, &blocked_plan, &tools()).unwrap_err();
        assert!(matches!(err, Error::InvalidPlan(_)), "{err:?}");

        let mut converted = plan(OutputContainer::Mp4, vec![0, 3]);
        converted.convert_subtitles_to_mov_text = true;
        converted.backend = Some(Backend::Ffmpeg);
        let line = command_line(&prepare(&info, &converted, &tools()).unwrap());
        assert!(line.contains("-c:1 mov_text"), "{line}");
    }

    #[test]
    fn webm_rejects_incompatible_codecs() {
        let info = sample_info();
        let plan = plan(OutputContainer::Webm, vec![0, 1]);
        let err = prepare(&info, &plan, &tools()).unwrap_err();
        match err {
            Error::InvalidPlan(message) => assert!(message.contains("WebM"), "{message}"),
            other => panic!("ожидалась InvalidPlan, получено {other:?}"),
        }
    }

    #[test]
    fn empty_selection_is_rejected() {
        let info = sample_info();
        let plan = plan(OutputContainer::Mkv, vec![]);
        assert!(prepare(&info, &plan, &tools()).is_err());
    }

    #[test]
    fn output_path_must_differ_from_input() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mkv, vec![0]);
        plan.input = PathBuf::from("video.mkv");
        plan.output = PathBuf::from("video.mkv");
        let err = prepare(&info, &plan, &tools()).unwrap_err();
        assert!(matches!(err, Error::InvalidPlan(_)), "{err:?}");
    }

    fn dub_extra(delay_ms: i64) -> ExtraInput {
        ExtraInput {
            info: MediaInfo {
                path: PathBuf::from("dub.mka"),
                duration_ms: Some(3_600_000),
                streams: vec![stream(StreamKind::Audio, 0, 0, "A_AC3", "rus")],
                ..Default::default()
            },
            tracks: vec![ExtraTrack {
                uid: 0,
                delay_ms,
                default: Some(true),
                forced: None,
            }],
        }
    }

    #[test]
    fn mkvmerge_attaches_tracks_from_another_file() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mkv, vec![0]);
        plan.extras.push(dub_extra(250));
        let prepared = prepare(&info, &plan, &tools()).unwrap();
        let line = command_line(&prepared);
        assert_eq!(prepared.spec.backend, Backend::Mkvmerge);
        assert!(line.contains("-a 0"), "{line}");
        assert!(line.contains("--sync 0:250"), "{line}");
        assert!(line.contains("--default-track 0:yes"), "{line}");
        assert!(line.contains("--no-chapters"), "{line}");
        assert!(line.contains("dub.mka"), "{line}");
    }

    #[test]
    fn ffmpeg_maps_extra_inputs() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mp4, vec![0]);
        plan.backend = Some(Backend::Ffmpeg);
        plan.extras.push(dub_extra(-120));
        let prepared = prepare(&info, &plan, &tools()).unwrap();
        let line = command_line(&prepared);
        assert!(line.contains("-itsoffset -0.120"), "{line}");
        assert!(line.contains("-i dub.mka"), "{line}");
        assert!(line.contains("-map 1:0"), "{line}");
    }

    #[test]
    fn output_must_differ_from_extra_source() {
        let info = sample_info();
        let mut plan = plan(OutputContainer::Mkv, vec![0]);
        plan.extras.push(dub_extra(0));
        plan.output = PathBuf::from("dub.mka");
        let err = prepare(&info, &plan, &tools()).unwrap_err();
        assert!(matches!(err, Error::InvalidPlan(_)), "{err:?}");
    }

    #[test]
    fn parses_times_and_ranges() {
        assert_eq!(parse_time_ms("90"), Some(90_000));
        assert_eq!(parse_time_ms("90s"), Some(90_000));
        assert_eq!(parse_time_ms("01:30"), Some(90_000));
        assert_eq!(parse_time_ms("00:01:30.5"), Some(90_500));
        assert_eq!(parse_time_ms("1:02:03"), Some(3_723_000));
        assert_eq!(parse_time_ms("abc"), None);
        assert_eq!(parse_time_ms("inf"), None);
        assert_eq!(parse_time_ms("1e30"), None);
        let open = SplitSpec::by_ranges(vec![(5000, None)]);
        assert_eq!(
            open.mkvmerge_value(None).as_deref(),
            Some("parts:00:00:05.000-")
        );
        assert_eq!(parse_time_ms("-5"), None);

        assert_eq!(
            parse_ranges("00:10:00-00:20:00, 00:30:00-"),
            Some(vec![(600_000, Some(1_200_000)), (1_800_000, None)])
        );
        assert_eq!(parse_ranges("00:20:00-00:10:00"), None);
        assert_eq!(parse_ranges(""), None);
    }

    #[test]
    fn split_becomes_mkvmerge_argument() {
        let info = sample_info();

        let mut by_duration = plan(OutputContainer::Mkv, vec![0]);
        by_duration.split = Some(SplitSpec::by_duration(600_000));
        let line = command_line(&prepare(&info, &by_duration, &tools()).unwrap());
        assert!(line.contains("--split duration:00:10:00.000"), "{line}");

        let mut by_ranges = plan(OutputContainer::Mkv, vec![0]);
        by_ranges.split = Some(SplitSpec::by_ranges(vec![(0, Some(20_000))]));
        let line = command_line(&prepare(&info, &by_ranges, &tools()).unwrap());
        assert!(
            line.contains("--split parts:00:00:00.000-00:00:20.000"),
            "{line}"
        );

        let mut by_size = plan(OutputContainer::Mkv, vec![0]);
        by_size.split = Some(SplitSpec::by_size("1000M"));
        let line = command_line(&prepare(&info, &by_size, &tools()).unwrap());
        assert!(line.contains("--split size:1000M"), "{line}");
    }

    fn temp_file(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("trackcut-plan-{}-{name}", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        path
    }

    #[test]
    fn chapters_import_and_append_become_arguments() {
        let info = sample_info();
        let chapters = temp_file("chapters.xml");
        let second = temp_file("second.mkv");

        let mut plan = plan(OutputContainer::Mkv, vec![0]);
        plan.chapters_file = Some(chapters.clone());
        plan.append = vec![second.clone()];

        let line = command_line(&prepare(&info, &plan, &tools()).unwrap());
        assert!(line.contains("--chapters"), "{line}");
        assert!(line.contains(&chapters.display().to_string()), "{line}");
        assert!(line.contains(&format!("+ {}", second.display())), "{line}");
        // При импорте главы заменяют исходные, иначе mkvmerge создаёт две редакции.
        assert!(line.contains("--no-chapters"), "{line}");

        let _ = std::fs::remove_file(chapters);
        let _ = std::fs::remove_file(second);
    }

    #[test]
    fn splitting_requires_mkvmerge_and_mkv_ids() {
        let mut info = sample_info();
        info.streams[0].mkv_id = None;
        let mut plan = plan(OutputContainer::Mkv, vec![0]);
        plan.split = Some(SplitSpec::by_duration(600_000));
        let err = prepare(&info, &plan, &tools()).unwrap_err();
        assert!(matches!(err, Error::InvalidPlan(_)), "{err:?}");
    }
}
