use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use trackcut_core::extract::{ExtractContainer, ExtractPlan};
use trackcut_core::model::{OutputContainer, StreamKind};
use trackcut_core::{
    estimate_delay, probe, run_extract, run_mux, ExtraInput, ExtraTrack, KeepTrack, MediaInfo,
    MuxPlan, ToolPaths,
};

fn tools() -> Option<ToolPaths> {
    let tools = ToolPaths::detect();
    if tools.ffmpeg.is_some() && tools.ffprobe.is_some() {
        Some(tools)
    } else {
        None
    }
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trackcut_test_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(program: &Path, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("не удалось запустить {}: {err}", program.display()));
    assert!(
        output.status.success(),
        "{} {:?} завершился с ошибкой:\n{}",
        program.display(),
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Создаёт MKV: видео + два аудио (rus/eng) + два субтитра (rus/eng).
fn make_fixture(tools: &ToolPaths, dir: &Path) -> PathBuf {
    let input = dir.join("fixture.mkv");
    let sub_ru = dir.join("ru.srt");
    let sub_en = dir.join("en.srt");
    std::fs::write(
        &sub_ru,
        "1\n00:00:00,000 --> 00:00:02,000\nПривет\n\n2\n00:00:02,000 --> 00:00:04,000\nМир\n",
    )
    .unwrap();
    std::fs::write(
        &sub_en,
        "1\n00:00:00,000 --> 00:00:02,000\nHello\n\n2\n00:00:02,000 --> 00:00:04,000\nWorld\n",
    )
    .unwrap();

    let ffmpeg = tools.ffmpeg().unwrap();
    run(
        &ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=24:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:duration=4",
            "-i",
            sub_ru.to_str().unwrap(),
            "-i",
            sub_en.to_str().unwrap(),
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-map",
            "3:s",
            "-map",
            "4:s",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "24",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-c:s",
            "srt",
            "-metadata:s:a:0",
            "language=rus",
            "-metadata:s:a:0",
            "title=Дубляж",
            "-metadata:s:a:1",
            "language=eng",
            "-metadata:s:a:1",
            "title=Original",
            "-metadata:s:s:0",
            "language=rus",
            "-metadata:s:s:1",
            "language=eng",
            input.to_str().unwrap(),
        ],
    );
    input
}

fn find_stream(info: &MediaInfo, kind: StreamKind, language: &str) -> usize {
    info.streams
        .iter()
        .position(|stream| {
            stream.kind == kind
                && stream
                    .language
                    .as_deref()
                    .map(|value| value.eq_ignore_ascii_case(language))
                    .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("не найдена дорожка {kind:?}/{language}"))
}

#[test]
fn removes_unwanted_audio_and_subtitles_without_reencoding() {
    let Some(tools) = tools() else {
        eprintln!("пропуск: ffmpeg/ffprobe не найдены");
        return;
    };
    let dir = workdir("mkv");
    let input = make_fixture(&tools, &dir);
    let info = probe::probe(&input, &tools).expect("probe исходника");

    assert_eq!(info.kind_count(StreamKind::Video), 1);
    assert_eq!(info.kind_count(StreamKind::Audio), 2);
    assert_eq!(info.kind_count(StreamKind::Subtitle), 2);

    let media_streams: Vec<_> = info
        .streams
        .iter()
        .filter(|stream| matches!(stream.kind, StreamKind::Video | StreamKind::Audio))
        .collect();
    assert!(
        media_streams.iter().all(|stream| stream.bitrate.is_some()),
        "битрейт должен оцениваться даже без статистических тегов: {media_streams:?}"
    );

    let rus_audio = find_stream(&info, StreamKind::Audio, "rus");
    let eng_audio = find_stream(&info, StreamKind::Audio, "eng");
    let eng_sub = find_stream(&info, StreamKind::Subtitle, "eng");

    assert_eq!(
        info.streams[rus_audio].title.as_deref(),
        Some("Дубляж"),
        "название перевода должно читаться из контейнера"
    );

    let output = dir.join("clean.mkv");
    let keep = info
        .streams
        .iter()
        .enumerate()
        .filter(|(uid, stream)| stream.kind.is_selectable() && *uid != eng_audio && *uid != eng_sub)
        .map(|(uid, _)| KeepTrack::new(uid))
        .collect();

    let plan = MuxPlan {
        input: input.clone(),
        output: output.clone(),
        container: OutputContainer::Mkv,
        keep,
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
    };

    let outcome = run_mux(
        &info,
        &plan,
        &tools,
        Arc::new(AtomicBool::new(false)),
        |_event| {},
    )
    .expect("mux");

    assert!(outcome.output.exists());
    let cleaned = probe::probe(&outcome.output, &tools).expect("probe результата");
    assert_eq!(cleaned.kind_count(StreamKind::Video), 1);
    assert_eq!(cleaned.kind_count(StreamKind::Audio), 1);
    assert_eq!(cleaned.kind_count(StreamKind::Subtitle), 1);

    let audio = cleaned
        .streams
        .iter()
        .find(|stream| stream.kind == StreamKind::Audio)
        .unwrap();
    assert_eq!(
        audio.language.as_deref().map(str::to_ascii_lowercase),
        Some("rus".to_string()),
        "должна остаться русская дорожка"
    );
}

#[test]
fn remuxes_to_mp4_with_ffmpeg() {
    let Some(tools) = tools() else {
        eprintln!("пропуск: ffmpeg/ffprobe не найдены");
        return;
    };
    let dir = workdir("mp4");
    let input = make_fixture(&tools, &dir);
    let info = probe::probe(&input, &tools).expect("probe исходника");
    let rus_audio = find_stream(&info, StreamKind::Audio, "rus");

    let keep = info
        .streams
        .iter()
        .enumerate()
        .filter(|(uid, stream)| {
            (stream.kind == StreamKind::Video && *uid == 0) || *uid == rus_audio
        })
        .map(|(uid, _)| KeepTrack::new(uid))
        .collect();

    let plan = MuxPlan {
        input: input.clone(),
        output: dir.join("clean.mp4"),
        container: OutputContainer::Mp4,
        keep,
        keep_chapters: false,
        edits: Default::default(),
        keep_tags: true,
        keep_attachments: false,
        convert_subtitles_to_mov_text: false,
        overwrite: true,
        backend: None,
        extras: Vec::new(),
        chapters_file: None,
        split: None,
        append: Vec::new(),
    };

    let outcome = run_mux(
        &info,
        &plan,
        &tools,
        Arc::new(AtomicBool::new(false)),
        |_event| {},
    )
    .expect("mux mp4");

    let cleaned = probe::probe(&outcome.output, &tools).expect("probe mp4");
    assert_eq!(cleaned.kind_count(StreamKind::Video), 1);
    assert_eq!(cleaned.kind_count(StreamKind::Audio), 1);
    assert_eq!(cleaned.kind_count(StreamKind::Subtitle), 0);
}

#[cfg(test)]
fn ffprobe_stream_count(path: &Path) -> usize {
    let tools = ToolPaths::detect();
    let info = probe::probe(path, &tools).unwrap();
    info.streams.len()
}

#[test]
fn extracts_audio_then_attaches_it_to_another_file() {
    let Some(tools) = tools() else {
        eprintln!("пропуск: ffmpeg/ffprobe не найдены");
        return;
    };
    let dir = workdir("attach");
    let input = make_fixture(&tools, &dir);
    let info = probe::probe(&input, &tools).expect("probe исходника");
    let eng_audio = find_stream(&info, StreamKind::Audio, "eng");

    // 1. Сохраняем английскую дорожку отдельным файлом.
    let track_file = dir.join("eng.mka");
    let extract_plan = ExtractPlan {
        input: input.clone(),
        output: track_file.clone(),
        tracks: vec![eng_audio],
        container: ExtractContainer::Mka,
        overwrite: true,
        backend: None,
    };
    run_extract(
        &info,
        &extract_plan,
        &tools,
        Arc::new(AtomicBool::new(false)),
        |_event| {},
    )
    .expect("извлечение дорожки");

    let track_info = probe::probe(&track_file, &tools).expect("probe mka");
    assert_eq!(track_info.kind_count(StreamKind::Audio), 1);
    assert_eq!(track_info.kind_count(StreamKind::Video), 0);
    assert_eq!(
        track_info.streams[0]
            .language
            .as_deref()
            .map(str::to_ascii_lowercase),
        Some("eng".to_string()),
        "язык должен пережить извлечение"
    );

    // 2. Делаем «второй релиз»: только видео, без звука.
    let video_only = dir.join("video_only.mkv");
    run(
        &tools.ffmpeg().unwrap(),
        &[
            "-hide_banner",
            "-y",
            "-i",
            input.to_str().unwrap(),
            "-map",
            "0:v",
            "-c",
            "copy",
            "-an",
            "-sn",
            video_only.to_str().unwrap(),
        ],
    );
    let video_info = probe::probe(&video_only, &tools).expect("probe видео");
    assert_eq!(video_info.kind_count(StreamKind::Audio), 0);

    let keep = video_info
        .streams
        .iter()
        .enumerate()
        .filter(|(_, stream)| stream.kind == StreamKind::Video)
        .map(|(uid, _)| KeepTrack::new(uid))
        .collect();

    let output = dir.join("attached.mkv");
    let plan = MuxPlan {
        input: video_only.clone(),
        output: output.clone(),
        container: OutputContainer::Mkv,
        keep,
        keep_chapters: true,
        edits: Default::default(),
        keep_tags: true,
        keep_attachments: true,
        convert_subtitles_to_mov_text: false,
        overwrite: true,
        backend: None,
        extras: vec![ExtraInput {
            info: track_info,
            tracks: vec![ExtraTrack {
                uid: 0,
                delay_ms: 0,
                default: Some(true),
                forced: None,
            }],
        }],
        chapters_file: None,
        split: None,
        append: Vec::new(),
    };

    let outcome = run_mux(
        &video_info,
        &plan,
        &tools,
        Arc::new(AtomicBool::new(false)),
        |_event| {},
    )
    .expect("пришивание дорожки");

    let result = probe::probe(&outcome.output, &tools).expect("probe результата");
    assert_eq!(result.kind_count(StreamKind::Video), 1);
    assert_eq!(result.kind_count(StreamKind::Audio), 1);
    let audio = result
        .streams
        .iter()
        .find(|stream| stream.kind == StreamKind::Audio)
        .unwrap();
    assert_eq!(
        audio.language.as_deref().map(str::to_ascii_lowercase),
        Some("eng".to_string())
    );
    assert!(audio.default, "дорожка должна стать default");
    assert!(outcome.output.exists());
}

#[test]
fn estimates_delay_between_two_encodes_of_the_same_audio() {
    let Some(tools) = tools() else {
        eprintln!("пропуск: ffmpeg/ffprobe не найдены");
        return;
    };
    let dir = workdir("sync");
    let ffmpeg = tools.ffmpeg().unwrap();

    // Один и тот же шум, но вторая дорожка задержана на 400 мс.
    let wav = dir.join("noise.wav");
    run(
        &ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anoisesrc=duration=30:color=pink:amplitude=0.3",
            "-ac",
            "1",
            "-ar",
            "44100",
            wav.to_str().unwrap(),
        ],
    );

    let main = dir.join("main.mka");
    run(
        &ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            main.to_str().unwrap(),
        ],
    );

    let extra = dir.join("extra.mka");
    run(
        &ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-af",
            "adelay=400",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            extra.to_str().unwrap(),
        ],
    );

    let main_info = probe::probe(&main, &tools).expect("probe основной дорожки");
    let extra_info = probe::probe(&extra, &tools).expect("probe внешней дорожки");
    let estimate = estimate_delay(&tools, &main_info, 0, &extra_info, 0).expect("подбор сдвига");

    assert!(
        (estimate.delay_ms + 400).abs() <= 20,
        "ожидали -400 мс, получили {} мс (score={})",
        estimate.delay_ms,
        estimate.score
    );
    assert!(
        estimate.score > 0.4,
        "слабое совпадение: {}",
        estimate.score
    );
}

#[test]
fn ignores_helpers_without_tools() {
    let Some(tools) = tools() else { return };
    let dir = workdir("probe");
    let input = make_fixture(&tools, &dir);
    assert_eq!(ffprobe_stream_count(&input), 5);
}

#[test]
fn split_checks_every_target_before_publishing_and_protects_sources() {
    let Some(tools) = tools().filter(|tools| tools.mkvmerge.is_some()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("source-002.mkv");
    std::fs::rename(make_fixture(&tools, dir.path()), &input).unwrap();
    let original = std::fs::read(&input).unwrap();
    let info = probe::probe(&input, &tools).unwrap();
    let mut plan = MuxPlan::keep_all(&info, dir.path().join("cut.mkv"), OutputContainer::Mkv);
    plan.split = Some(trackcut_core::SplitSpec::by_duration(1500));
    let first = dir.path().join("cut-001.mkv");
    let second = dir.path().join("cut-002.mkv");
    let unrelated = dir.path().join("cut.part-001.mkv");
    std::fs::write(&unrelated, b"old part").unwrap();
    std::fs::write(&second, b"existing").unwrap();
    let execute = |plan: &MuxPlan| {
        run_mux(
            &info,
            plan,
            &tools,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
    };
    assert!(
        matches!(execute(&plan), Err(trackcut_core::Error::OutputExists(path)) if path == second)
    );
    assert!(!first.exists());
    assert_eq!(std::fs::read(&second).unwrap(), b"existing");

    plan.overwrite = true;
    let result = execute(&plan).unwrap();
    assert!(result.verified);
    assert_eq!(result.output, first);
    assert!(second.metadata().unwrap().len() > 1000);
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"old part");

    plan.output = dir.path().join("source.mkv");
    assert!(matches!(
        execute(&plan),
        Err(trackcut_core::Error::InvalidPlan(_))
    ));
    assert!(!dir.path().join("source-001.mkv").exists());
    assert_eq!(std::fs::read(input).unwrap(), original);
}

#[test]
fn ffmpeg_respects_individual_offsets_and_dispositions_and_preserves_part_input() {
    let Some(mut tools) = tools() else { return };
    tools.mkvmerge = None;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("result.part.mkv");
    std::fs::rename(make_fixture(&tools, dir.path()), &input).unwrap();
    let original = std::fs::read(&input).unwrap();
    let info = probe::probe(&input, &tools).unwrap();
    let mut plan = MuxPlan::keep_all(&info, dir.path().join("result.mkv"), OutputContainer::Mkv);
    let ru = find_stream(&info, StreamKind::Audio, "rus");
    let en = find_stream(&info, StreamKind::Audio, "eng");
    plan.keep[ru].default = Some(false);
    plan.keep[en].default = Some(true);
    plan.keep[en].delay_ms = 500;
    let sub = find_stream(&info, StreamKind::Subtitle, "eng");
    plan.keep[sub].forced = Some(true);
    let result = run_mux(
        &info,
        &plan,
        &tools,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(input).unwrap(), original);
    let output = probe::probe(&result.output, &tools).unwrap();
    assert!(!output.streams[ru].default);
    assert!(output.streams[en].default);
    assert!(output.streams[sub].forced);
    let delta = output.streams[en].delay_ms.unwrap_or(0) - output.streams[ru].delay_ms.unwrap_or(0);
    assert!((delta - 500).abs() < 5, "сдвиг {delta} мс");

    plan.keep.retain(|track| track.uid != sub);
    assert!(matches!(
        trackcut_core::verify_output(&result.output, &info, &plan, &tools),
        Err(trackcut_core::Error::Verify(_))
    ));
}

#[test]
fn cancellation_leaves_existing_files_alone() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = make_fixture(&tools, dir.path());
    let info = probe::probe(&input, &tools).unwrap();
    let plan = MuxPlan::keep_all(&info, dir.path().join("stop.mkv"), OutputContainer::Mkv);
    let neighbors = ["stop.part.mkv", "stop.part-001.mkv", "stop.part-backup.mkv"];
    for name in neighbors {
        std::fs::write(dir.path().join(name), b"existing").unwrap();
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let result = run_mux(&info, &plan, &tools, cancel.clone(), |event| {
        if let trackcut_core::ExecEvent::Progress(_) = event {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    assert!(matches!(result, Err(trackcut_core::Error::Cancelled)));
    assert!(!plan.output.exists());
    for name in neighbors {
        assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), b"existing");
    }
    assert!(!std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .any(|entry| entry.path().is_dir()));
}

#[test]
fn unavailable_probe_never_reports_verified_success() {
    let Some(mut tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = make_fixture(&tools, dir.path());
    let info = probe::probe(&input, &tools).unwrap();
    let plan = MuxPlan::keep_all(
        &info,
        dir.path().join("nested/output.mkv"),
        OutputContainer::Mkv,
    );
    tools.ffprobe = None;
    tools.mkvmerge = None;
    trackcut_core::prepare(&info, &plan, &tools).unwrap();
    assert!(!dir.path().join("nested").exists());
    let mut warnings = Vec::new();
    let result = run_mux(
        &info,
        &plan,
        &tools,
        Arc::new(AtomicBool::new(false)),
        |event| {
            if let trackcut_core::ExecEvent::Warning(warning) = event {
                warnings.push(warning);
            }
        },
    )
    .unwrap();
    assert!(result.output.is_file());
    assert!(!result.verified);
    assert!(!warnings.is_empty());
    assert_eq!(warnings, result.warnings);
}

#[test]
fn previews_render_video_and_mix_delayed_audio() {
    use trackcut_core::preview::{
        extract_frame, extract_pair_preview, extract_preview, extract_track_preview,
    };
    let Some(tools) = tools() else {
        eprintln!("пропуск: ffmpeg/ffprobe не найдены");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = make_fixture(&tools, dir.path());
    let (pixels, width, height) = extract_frame(&tools, &input, 0, 750, 160).unwrap();
    let (gpu_pixels, gw, gh) = trackcut_core::preview::extract_frame_with_decoder(
        &tools,
        &input,
        0,
        750,
        160,
        trackcut_core::preview::VideoDecoder::D3d11va,
    )
    .unwrap();
    assert_eq!((gw, gh, gpu_pixels.len()), (width, height, pixels.len()));
    let difference = pixels
        .iter()
        .zip(&gpu_pixels)
        .map(|(a, b)| a.abs_diff(*b) as usize)
        .sum::<usize>();
    assert!(difference < pixels.len() * 4);
    assert_eq!((width, height), (160, 120));
    assert_eq!(pixels.len(), 160 * 120 * 4);
    assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[0] != p[1]));

    let single = dir.path().join("single.wav");
    let delayed = dir.path().join("delayed.wav");
    let mixed = dir.path().join("mixed.wav");
    extract_preview(&tools, &input, 1, 500, &single).unwrap();
    extract_track_preview(&tools, &input, 1, 0, 250, 1.0, &delayed).unwrap();
    extract_pair_preview(&tools, &input, 1, &input, 2, 0, 250, 1.0, &mixed).unwrap();
    for file in [&single, &delayed, &mixed] {
        let audio = probe::probe(file, &tools).unwrap();
        let stream = &audio.streams[0];
        assert_eq!(stream.sample_rate, Some(48000));
        assert_eq!(stream.channels, Some(2));
        assert!(audio.duration_ms.unwrap() >= 990);
    }
    let samples = std::fs::read(delayed).unwrap();
    let start = samples.windows(4).position(|tag| tag == b"data").unwrap() + 8;
    assert!(samples[start..start + 48000].iter().all(|&v| v == 0));
    assert!(samples[start + 48000..].iter().any(|&v| v != 0));
}

#[test]
fn tempo_and_waveform_roundtrip() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = make_fixture(&tools, dir.path());
    let info = probe::probe(&input, &tools).unwrap();
    let wave =
        trackcut_core::sync::waveform(&tools, &input, info.streams[1].ff_index.unwrap(), 500, 1000)
            .unwrap();
    assert!((190..=210).contains(&wave.len()) && wave.iter().any(|&v| v > 0.01));
    let plan = ExtractPlan {
        input,
        output: dir.path().join("tempo.mka"),
        tracks: vec![1],
        container: ExtractContainer::Mka,
        overwrite: true,
        backend: None,
    };
    let export = |speed| {
        trackcut_core::exec::export_tempo(
            &info,
            &plan,
            speed,
            &tools,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
    };
    assert!(export(1.5).is_err());
    export(1.2).unwrap();
    let out = probe::probe(&plan.output, &tools).unwrap();
    assert_eq!(out.streams.len(), 1);
    assert!(out.streams[0].codec.to_lowercase().contains("flac"));
    assert!(out.duration_ms.unwrap().abs_diff(3333) < 100);
    assert!(export(1.2).is_err());
}

#[test]
fn detects_progressive_drift_in_audio() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    // A deterministic series of irregular pulses. Stretch the second audio by 0.3%.
    let mut seed = 101u32;
    let mut pcm = vec![0u8; 8000 * 2 * 80];
    for chunk in pcm.chunks_mut(1600) {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        if seed >> 31 == 1 {
            for (i, sample) in chunk.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                sample.copy_from_slice(
                    &(if i % 20 < 10 { 12000i16 } else { -12000i16 }).to_le_bytes(),
                );
            }
        }
    }
    let file = dir.path().join("in.pcm");
    std::fs::write(&file, pcm).unwrap();
    let make = |name: &str, rate: &str| {
        let path = dir.path().join(name);
        run(
            &tools.ffmpeg().unwrap(),
            &[
                "-v",
                "error",
                "-f",
                "s16le",
                "-ar",
                rate,
                "-ac",
                "1",
                "-i",
                file.to_str().unwrap(),
                "-c:a",
                "flac",
                path.to_str().unwrap(),
            ],
        );
        probe::probe(&path, &tools).unwrap()
    };
    let a = make("a.mka", "8000");
    let b = make("b.mka", "7976");
    let e = estimate_delay(&tools, &a, 0, &b, 0).unwrap();
    assert_eq!(e.points.len(), 5);
    assert!(
        matches!(e.pattern,trackcut_core::sync::SyncPattern::Drift{tempo,offset_ms} if (tempo-1.003).abs()<0.0005 && offset_ms.abs()<25),
        "{e:?}"
    );
}

#[test]
fn edited_metadata_chapters_and_track_order() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = make_fixture(&tools, dir.path());
    let info = probe::probe(&input, &tools).unwrap();
    let video = info
        .streams
        .iter()
        .position(|s| s.kind == StreamKind::Video)
        .unwrap();
    let audio: Vec<_> = info
        .streams
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.kind == StreamKind::Audio).then_some(i))
        .collect();
    for (container, ext) in [(OutputContainer::Mkv, "mkv"), (OutputContainer::Mp4, "mp4")] {
        let output = dir.path().join(format!("edited.{ext}"));
        let mut plan = MuxPlan::keep_all(&info, output.clone(), container);
        plan.keep = [video, audio[1], audio[0]]
            .into_iter()
            .map(KeepTrack::new)
            .collect();
        plan.edits.title = Some("Серия & 2".into());
        plan.edits.tags = Some(vec![("ARTIST".into(), "A & B".into())]);
        plan.edits.tracks.insert(
            audio[1],
            trackcut_core::editing::TrackEdit {
                title: Some("Дубляж".into()),
                language: Some("ita".into()),
            },
        );
        plan.edits.chapters = Some(vec![
            trackcut_core::model::Chapter::new(0, None, Some("A & <B>".into())),
            trackcut_core::model::Chapter::new(1250, None, Some("Финал".into())),
        ]);
        run_mux(
            &info,
            &plan,
            &tools,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        let out = probe::probe(&output, &tools).unwrap();
        for (key, value) in [("title", "Серия & 2"), ("artist", "A & B")] {
            assert!(
                out.tags
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case(key) && v == value),
                "{ext}: {:?}",
                out.tags
            );
        }
        let audios: Vec<_> = out
            .streams
            .iter()
            .filter(|s| s.kind == StreamKind::Audio)
            .collect();
        assert_eq!(audios[0].language.as_deref(), Some("ita"));
        assert_eq!(audios[1].language, info.streams[audio[0]].language);
        assert!(
            audios[0].title.as_deref() == Some("Дубляж")
                || audios[0].tags.values().any(|v| v == "Дубляж"),
            "{ext} {:?}",
            audios[0]
        );
        assert_eq!(out.chapters.len(), 2);
        assert_eq!(out.chapters[0].title.as_deref(), Some("A & <B>"));
        assert_eq!(out.chapters[1].start_ms, 1250);
    }
}
