use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::model::{Backend, MediaInfo};
use crate::plan::{paths_equal, prepare, CommandSpec, MuxPlan, PreparedCommand};
use crate::sys::hidden_command;
use crate::tools::ToolPaths;

#[derive(Debug, Clone)]
pub enum ExecEvent {
    Progress(f32),
    Message(String),
    Warning(String),
}

#[derive(Debug, Clone)]
pub struct MuxOutcome {
    /// Все выходные файлы удалось прочитать и сверить с планом.
    pub verified: bool,
    pub output: PathBuf,
    pub backend: Backend,
    pub warnings: Vec<String>,
    pub log: Vec<String>,
}

pub fn run_mux(
    info: &MediaInfo,
    plan: &MuxPlan,
    tools: &ToolPaths,
    cancel: Arc<AtomicBool>,
    on_event: impl FnMut(ExecEvent),
) -> Result<MuxOutcome> {
    run_mux_protected(info, plan, tools, &[], cancel, on_event)
}

/// При пакетной сборке даже нумерованные части не должны заменять исходники других заданий.
pub fn run_mux_protected(
    info: &MediaInfo,
    plan: &MuxPlan,
    tools: &ToolPaths,
    protected: &[PathBuf],
    cancel: Arc<AtomicBool>,
    on_event: impl FnMut(ExecEvent),
) -> Result<MuxOutcome> {
    let prepared = prepare(info, plan, tools)?;
    let mut inputs = vec![info.path.as_path(), &plan.input];
    inputs.extend(protected.iter().map(PathBuf::as_path));
    inputs.extend(plan.append.iter().map(PathBuf::as_path));
    inputs.extend(plan.chapters_file.as_deref());
    inputs.extend(plan.extras.iter().map(|extra| extra.info.path.as_path()));
    run_prepared(
        prepared,
        info.duration_ms,
        plan.overwrite,
        &inputs,
        cancel,
        on_event,
        |part| crate::verify::verify_output(part, info, plan, tools),
    )
}

/// Сохраняет выбранные дорожки в отдельный файл (mka/mks/mkv).
pub fn run_extract(
    info: &MediaInfo,
    plan: &crate::extract::ExtractPlan,
    tools: &ToolPaths,
    cancel: Arc<AtomicBool>,
    on_event: impl FnMut(ExecEvent),
) -> Result<MuxOutcome> {
    let prepared = crate::extract::prepare_extract(info, plan, tools)?;
    run_prepared(
        prepared,
        info.duration_ms,
        plan.overwrite,
        &[&info.path, &plan.input],
        cancel,
        on_event,
        |part| crate::verify::verify_extract_report(part, info, plan, tools),
    )
}

/// Отдельная операция с явным перекодированием аудио. Обычный mux остаётся без изменений.
pub fn export_tempo(
    info: &MediaInfo,
    plan: &crate::extract::ExtractPlan,
    tempo: f64,
    tools: &ToolPaths,
    cancel: Arc<AtomicBool>,
    on_event: impl FnMut(ExecEvent),
) -> Result<MuxOutcome> {
    if plan.tracks.len() != 1
        || plan.container != crate::extract::ExtractContainer::Mka
        || !(0.8..=1.25).contains(&tempo)
    {
        return Err(Error::InvalidPlan(
            "Нужна одна аудиодорожка, MKA и темп от 80 до 125%".into(),
        ));
    }
    let mut job = plan.clone();
    job.backend = Some(Backend::Ffmpeg);
    job.overwrite = false;
    let mut prepared = crate::extract::prepare_extract(info, &job, tools)?;
    let args = &mut prepared.spec.args;
    let codec = args
        .windows(2)
        .position(|a| a[0] == "-c" && a[1] == "copy")
        .ok_or_else(|| Error::InvalidPlan("Не найден кодек вывода".into()))?;
    args.splice(
        codec..codec + 2,
        [
            "-af".into(),
            format!("atempo={tempo:.9}").into(),
            "-c:a".into(),
            "flac".into(),
        ],
    );
    run_prepared(
        prepared,
        info.duration_ms.map(|ms| (ms as f64 / tempo) as u64),
        false,
        &[&info.path],
        cancel,
        on_event,
        |part| crate::verify::verify_extract_report(part, info, &job, tools),
    )
}

fn run_prepared(
    prepared: PreparedCommand,
    duration_ms: Option<u64>,
    overwrite: bool,
    inputs: &[&Path],
    cancel: Arc<AtomicBool>,
    mut on_event: impl FnMut(ExecEvent),
    verify: impl Fn(&Path) -> Result<crate::verify::VerifyReport>,
) -> Result<MuxOutcome> {
    let mut spec = prepared.spec;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    for warning in &prepared.warnings {
        on_event(ExecEvent::Warning(warning.clone()));
    }

    // Изолируем и обычный .part, и все части mkvmerge. TempDir убирает
    // только файлы этого запуска, в том числе при отмене и ошибках.
    let parent = spec
        .output_final
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".trackcut-")
        .tempdir_in(parent)?;
    let part = staging.path().join("output.part").with_added_extension(
        spec.output_part
            .extension()
            .ok_or_else(|| Error::InvalidPlan("не задан формат результата".into()))?,
    );
    // Меняем только аргумент вывода: путь исходника может совпадать с шаблоном .part.
    let output_arg = match spec.backend {
        Backend::Mkvmerge => spec.args.get_mut(2), // --gui-mode -o <путь>
        Backend::Ffmpeg => spec.args.last_mut(),
    }
    .filter(|arg| **arg == spec.output_part.as_os_str())
    .ok_or_else(|| Error::InvalidPlan("не найден аргумент выходного файла".into()))?;
    *output_arg = part.as_os_str().to_owned();
    spec.output_part = part;

    let mut command = hidden_command(&spec.program);
    command
        .args(spec.args.iter().map(|arg| arg.as_os_str()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|source| Error::Spawn {
        program: spec.program.display().to_string(),
        source,
    })?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel::<String>();

    if let Some(stdout) = stdout {
        spawn_reader(stdout, tx.clone());
    }
    if let Some(stderr) = stderr {
        spawn_reader(stderr, tx.clone());
    }
    drop(tx);

    let mut log: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = prepared.warnings;
    let mut last_percent: f32 = 0.0;

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Cancelled);
        }

        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(line) => {
                process_line(
                    &line,
                    &spec.backend,
                    duration_ms,
                    &mut log,
                    &mut warnings,
                    &mut last_percent,
                    &mut on_event,
                );
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    break status;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                break child.wait()?;
            }
        }
    };

    // Забираем хвост вывода, который успел появиться до завершения процесса.
    while let Ok(line) = rx.try_recv() {
        process_line(
            &line,
            &spec.backend,
            duration_ms,
            &mut log,
            &mut warnings,
            &mut last_percent,
            &mut on_event,
        );
    }

    let code = status.code().unwrap_or(-1);
    let success = match spec.backend {
        Backend::Mkvmerge => code == 0 || code == 1,
        Backend::Ffmpeg => code == 0,
    };

    if !success {
        let stderr_tail = log[log.len().saturating_sub(20)..].join("\n");
        return Err(Error::CommandFailed {
            program: spec.program.display().to_string(),
            code,
            stderr: stderr_tail,
        });
    }

    let reported = warnings.len();
    if code == 1 {
        warnings.push(
            "mkvmerge завершился с предупреждениями — проверьте лог (результат обычно корректен)"
                .to_string(),
        );
    }

    let outputs = output_files(&spec)?;
    // Проверяем весь набор до публикации первой части.
    for (part, target) in &outputs {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if std::fs::metadata(part)?.len() == 0 {
            return Err(Error::Other(format!(
                "создан пустой файл: {}",
                target.display()
            )));
        }
        if target.try_exists()? {
            if !overwrite {
                return Err(Error::OutputExists(target.clone()));
            }
            let resolved = target.canonicalize()?;
            if inputs.iter().any(|input| {
                paths_equal(input, target)
                    || input
                        .canonicalize()
                        .is_ok_and(|path| paths_equal(&path, &resolved))
            }) {
                return Err(Error::InvalidPlan(format!(
                    "результат совпадает с исходным файлом: {}",
                    target.display()
                )));
            }
            if !target.is_file() {
                return Err(Error::OutputExists(target.clone()));
            }
        }
    }
    let mut verified = true;
    for (part, _) in &outputs {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let report = verify(part)?;
        verified &= report.verified;
        warnings.extend(report.warnings);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    for (part, target) in &outputs {
        publish(part, target, overwrite)?;
    }
    for warning in &warnings[reported..] {
        on_event(ExecEvent::Warning(warning.clone()));
    }
    if spec.split.is_some() {
        on_event(ExecEvent::Message(format!(
            "нарезка: {} файл(ов) — {}",
            outputs.len(),
            parent.display()
        )));
    }
    on_event(ExecEvent::Progress(1.0));
    Ok(MuxOutcome {
        verified,
        output: outputs[0].1.clone(),
        backend: spec.backend,
        warnings,
        log,
    })
}

fn publish(part: &Path, target: &Path, overwrite: bool) -> Result<()> {
    // Без предварительного удаления старого файла. При запрете перезаписи
    // защищаемся и от файла, появившегося после предварительной проверки.
    if overwrite {
        std::fs::rename(part, target)?;
    } else {
        tempfile::TempPath::try_from_path(part)?
            .persist_noclobber(target)
            .map_err(|err| {
                if err.error.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::OutputExists(target.to_path_buf())
                } else {
                    Error::Io(err.error)
                }
            })?;
    }
    Ok(())
}

fn output_files(spec: &CommandSpec) -> Result<Vec<(PathBuf, PathBuf)>> {
    if spec.split.is_none() || spec.output_part.is_file() {
        return Ok(vec![(spec.output_part.clone(), spec.output_final.clone())]);
    }
    let dir = spec
        .output_part
        .parent()
        .ok_or_else(|| Error::InvalidPlan("не задан каталог нарезки".into()))?;
    let stem = spec
        .output_final
        .file_stem()
        .ok_or_else(|| Error::InvalidPlan("не задано имя файла".into()))?;
    let mut outputs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let part = entry.path();
        if !entry.file_type()?.is_file() || part.extension() != spec.output_part.extension() {
            continue;
        }
        let Some(number) = part
            .file_stem()
            .and_then(OsStr::to_str)
            .and_then(|name| name.strip_prefix("output.part-"))
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let mut name = stem.to_owned();
        name.push("-");
        name.push(number);
        let target = spec
            .output_final
            .with_file_name(name)
            .with_added_extension(part.extension().unwrap());
        outputs.push((part, target));
    }
    if outputs.is_empty() {
        return Err(Error::Other(
            "нарезка не создала ни одного файла — проверьте диапазон и лог mkvmerge".into(),
        ));
    }
    outputs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(outputs)
}

fn spawn_reader<R: Read + Send + 'static>(reader: R, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let reader = BufReader::new(reader);
        for line in reader.split(b'\n') {
            match line {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).trim_end().to_string();
                    if !text.is_empty() && tx.send(text).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
}

fn process_line(
    line: &str,
    backend: &Backend,
    duration_ms: Option<u64>,
    log: &mut Vec<String>,
    warnings: &mut Vec<String>,
    last_percent: &mut f32,
    on_event: &mut impl FnMut(ExecEvent),
) {
    let text = line.trim();
    if text.is_empty() {
        return;
    }

    log.push(text.to_string());
    if log.len() > 5000 {
        log.drain(0..1000);
    }

    if let Some(percent) = parse_progress(text, backend, duration_ms) {
        // Последний процент оставляем для проверки и переименования.
        let percent = percent.min(0.99);
        if percent - *last_percent >= 0.005 {
            *last_percent = percent;
            on_event(ExecEvent::Progress(percent.clamp(0.0, 1.0)));
        }
        return;
    }

    if let Some(rest) = text.strip_prefix("#GUI#warning") {
        let rest = rest.trim();
        if !rest.is_empty() {
            warnings.push(rest.to_string());
            on_event(ExecEvent::Warning(rest.to_string()));
        }
        return;
    }
    if text.starts_with("#GUI#error") {
        return;
    }
    if let Some(rest) = text.strip_prefix("#GUI#message") {
        let rest = rest.trim();
        if !rest.is_empty() {
            on_event(ExecEvent::Message(rest.to_string()));
        }
        return;
    }

    if !text.starts_with("#GUI#") {
        on_event(ExecEvent::Message(text.to_string()));
    }
}

fn parse_progress(text: &str, backend: &Backend, duration_ms: Option<u64>) -> Option<f32> {
    match backend {
        Backend::Mkvmerge => {
            let rest = text
                .strip_prefix("#GUI#progress")
                .or_else(|| text.strip_prefix("Progress:"))?
                .trim();
            let value = rest.trim_end_matches('%').trim();
            let percent: f32 = value.parse().ok()?;
            Some(percent / 100.0)
        }
        Backend::Ffmpeg => {
            if text.starts_with("progress=end") {
                return Some(1.0);
            }
            let value = text
                .strip_prefix("out_time_us=")
                .or_else(|| text.strip_prefix("out_time_ms="))?;
            let micros: u64 = value.trim().parse().ok()?;
            let elapsed_ms = micros / 1000;
            let total = duration_ms.filter(|d| *d > 0)?;
            Some((elapsed_ms as f32 / total as f32).min(1.0))
        }
    }
}

/// Проверяет, что инструмент отвечает, и возвращает первую строку версии.
pub fn version_of(program: &OsStr) -> Option<String> {
    let output = hidden_command(std::path::Path::new(program))
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_without_overwrite_rejects_a_late_collision() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("temp.mkv");
        let target = dir.path().join("target.mkv");
        std::fs::write(&part, b"new").unwrap();
        std::fs::write(&target, b"original").unwrap();
        assert!(matches!(
            publish(&part, &target, false),
            Err(Error::OutputExists(_))
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
    }

    #[test]
    fn parses_mkvmerge_gui_progress() {
        let value = parse_progress("#GUI#progress 42%", &Backend::Mkvmerge, None).unwrap();
        assert!((value - 0.42).abs() < 1e-6);
    }

    #[test]
    fn parses_legacy_mkvmerge_progress() {
        let value = parse_progress("Progress: 100%", &Backend::Mkvmerge, None).unwrap();
        assert!((value - 1.0).abs() < 1e-6);
    }

    #[test]
    fn parses_ffmpeg_time_into_percent() {
        let value = parse_progress("out_time_us=5000000", &Backend::Ffmpeg, Some(10_000)).unwrap();
        assert!((value - 0.5).abs() < 1e-6);
    }

    #[test]
    fn ffmpeg_end_means_finished() {
        let value = parse_progress("progress=end", &Backend::Ffmpeg, Some(10_000)).unwrap();
        assert_eq!(value, 1.0);
    }

    #[test]
    fn ffmpeg_progress_without_duration_is_ignored() {
        assert!(parse_progress("out_time_us=5000000", &Backend::Ffmpeg, None).is_none());
    }
}
