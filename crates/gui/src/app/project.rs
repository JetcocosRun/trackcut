use super::*;
use std::io::Write;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct TrackId {
    kind: StreamKind,
    codec: String,
    language: Option<String>,
    title: Option<String>,
}
impl From<&StreamInfo> for TrackId {
    fn from(s: &StreamInfo) -> Self {
        Self {
            kind: s.kind,
            codec: s.codec.clone(),
            language: s.language.clone(),
            title: s.title.clone(),
        }
    }
}
impl ProjectFile {
    pub(super) fn matches(&self, entry: &FileEntry) -> bool {
        let Some(info) = &entry.info else {
            return false;
        };
        let n = info.streams.len();
        if !self.order.is_empty() {
            let mut ids = self.order.clone();
            ids.sort_unstable();
            if !ids.into_iter().eq(0..n) {
                return false;
            }
        }
        [
            self.keep.len(),
            self.default_flag.len(),
            self.forced_flag.len(),
            self.keep_delay.len(),
        ]
        .iter()
        .all(|&len| len == 0 || len == n)
            && (self.streams.is_empty()
                || info
                    .streams
                    .iter()
                    .map(TrackId::from)
                    .eq(self.streams.iter().cloned()))
    }
}
impl App {
    pub(super) fn project_buttons(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let ready = self.project_ready();
            if ui
                .add_enabled(ready, egui::Button::new(tr(self.lang, "Открыть проект…")))
                .on_hover_text("Ctrl+Shift+O")
                .clicked()
            {
                self.open_project();
            }
            if ui
                .add_enabled(
                    ready && !self.files.is_empty(),
                    egui::Button::new(tr(self.lang, "Сохранить проект…")),
                )
                .on_hover_text("Ctrl+S")
                .clicked()
            {
                self.save_project();
            }
        });
    }

    fn snapshot(&self) -> Project {
        let files: Vec<ProjectFile> = self
            .files
            .iter()
            .map(|entry| {
                let mut extras = Vec::new();
                for extra in &entry.extras {
                    for track in &extra.tracks {
                        extras.push(ProjectTrackSpec {
                            identity: extra.info.streams.get(track.uid).map(TrackId::from),
                            path: extra.info.path.display().to_string(),
                            uid: track.uid,
                            delay_ms: track.delay_ms,
                            default: track.default,
                        });
                    }
                }
                ProjectFile {
                    edits: entry.edits.clone(),
                    order: entry.order.clone(),
                    streams: entry
                        .info
                        .iter()
                        .flat_map(|i| &i.streams)
                        .map(TrackId::from)
                        .collect(),
                    path: entry.path.display().to_string(),
                    include: entry.include,
                    keep: entry.keep.clone(),
                    default_flag: entry.default_flag.clone(),
                    forced_flag: entry.forced_flag.clone(),
                    keep_delay: entry.keep_delay.clone(),
                    extras,
                    chapters_file: entry
                        .chapters_file
                        .as_ref()
                        .map(|path| path.display().to_string()),
                    append: entry
                        .append
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect(),
                }
            })
            .collect();
        Project {
            version: 3,
            files,
            options: Some(Options::from_app(self)),
        }
    }
    pub(super) fn project_ready(&self) -> bool {
        !self.is_busy()
            && self.probe_pending == 0
            && self.sync_window.is_none()
            && self.extra_pick.is_none()
            && !self
                .files
                .iter()
                .flat_map(|e| &e.extras)
                .flat_map(|e| &e.tracks)
                .any(|t| t.syncing)
    }
    pub(super) fn save_project(&mut self) {
        if !self.project_ready() || self.files.is_empty() {
            return;
        }
        let project = self.snapshot();
        let Some(path) = rfd::FileDialog::new()
            .add_filter(tr(self.lang, "Проект TrackCut"), &["trackcut", "json"])
            .set_file_name("project.trackcut")
            .save_file()
        else {
            return;
        };
        let text = match serde_json::to_string_pretty(&project) {
            Ok(text) => text,
            Err(err) => {
                self.status = format!("{}: {err}", tr(self.lang, "Не удалось сохранить проект"));
                return;
            }
        };
        if self.source_paths().any(|p| paths_equal(p, &path)) {
            self.status = tr(self.lang, "Не удалось сохранить проект").into();
            return;
        }
        self.status = match write_project(&path, &text) {
            Ok(()) => format!("{}: {}", tr(self.lang, "Проект сохранён"), path.display()),
            Err(err) => format!("{}: {err}", tr(self.lang, "Не удалось сохранить проект")),
        };
    }

    /// Загружает проект: файлы добавляются заново, отметки применяются после чтения метаданных.
    pub(super) fn open_project(&mut self) {
        if !self.project_ready() {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter(tr(self.lang, "Проект TrackCut"), &["trackcut", "json"])
            .pick_file()
        else {
            return;
        };
        self.load_project(&path);
    }
    pub(super) fn open_inputs(&mut self, paths: Vec<PathBuf>) {
        if let [path] = paths.as_slice() {
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("trackcut"))
            {
                self.load_project(path);
                return;
            }
        }
        self.add_paths(paths);
    }
    fn load_project(&mut self, path: &Path) {
        if !self.project_ready() {
            return;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                self.status = format!("{}: {err}", tr(self.lang, "Не удалось открыть проект"));
                return;
            }
        };
        let project: Project = match serde_json::from_str(&text) {
            Ok(project) => project,
            Err(err) => {
                self.status = format!("{}: {err}", tr(self.lang, "Не удалось открыть проект"));
                return;
            }
        };
        if project.files.is_empty() {
            self.status = tr(self.lang, "В проекте нет файлов").to_string();
            return;
        }

        if let Err(reason) = project.validate(self.lang) {
            self.status = format!("{}: {reason}", tr(self.lang, "Не удалось открыть проект"));
            return;
        }
        self.overwrite = false;
        self.preview.stop();
        self.tags_open = None;
        self.workspace_tab = WorkspaceTab::Tracks;
        let selected = project.options.as_ref().map_or(0, |o| o.selected);
        if let Some(options) = project.options {
            options.restore(self);
        }
        self.files.clear();
        self.selected = 0;
        self.extra_pick = None;
        self.pending_restore.clear();
        let mut paths: Vec<PathBuf> = Vec::new();
        for file in project.files {
            let path = PathBuf::from(&file.path);
            if !path.is_file() {
                continue;
            }
            if paths.iter().any(|other| paths_equal(other, &path)) {
                continue;
            }
            paths.push(path.clone());
            self.pending_restore.push((path, file));
        }
        let count = paths.len();
        self.add_paths(paths);
        self.selected = selected.min(self.files.len().saturating_sub(1));
        self.status = format!("{} {count}", tr(self.lang, "Проект открыт — файлов:"));
    }
}
fn write_project(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub(super) struct Options {
    selected: usize,
    container: String,
    output_dir: Option<PathBuf>,
    suffix: String,
    keep_chapters: bool,
    keep_tags: bool,
    keep_attachments: bool,
    mov_text: bool,
    split: String,
    split_minutes: f32,
    split_ranges: String,
    filter: String,
    sort: i8,
    series: series::Rule,
}
impl Options {
    fn from_app(app: &App) -> Self {
        Self {
            selected: app.selected,
            container: container_code(app.output_container).into(),
            output_dir: app.output_dir.clone(),
            suffix: app.suffix.clone(),
            keep_chapters: app.keep_chapters,
            keep_tags: app.keep_tags,
            keep_attachments: app.keep_attachments,
            mov_text: app.mov_text,
            split: split_code(app.split).into(),
            split_minutes: app.split_minutes,
            split_ranges: app.split_ranges.clone(),
            filter: app.filter.clone(),
            sort: app.sort,
            series: app.series.rule.clone(),
        }
    }
    fn restore(self, app: &mut App) {
        app.output_container = container_from_code(&self.container);
        app.output_dir = self.output_dir;
        app.suffix = self.suffix;
        app.keep_chapters = self.keep_chapters;
        app.keep_tags = self.keep_tags;
        app.keep_attachments = self.keep_attachments;
        app.mov_text = self.mov_text;
        app.split = split_from_code(&self.split);
        app.split_minutes = self.split_minutes.clamp(1., 240.);
        app.split_ranges = self.split_ranges;
        app.filter = self.filter;
        app.sort = self.sort;
        app.series = series::Editor {
            rule: self.series,
            ..Default::default()
        };
    }
}
impl Project {
    fn validate(&self, lang: Lang) -> Result<(), String> {
        if self.version > 3 || (self.version >= 2 && self.options.is_none()) {
            return Err(format!(
                "{} · v{}",
                tr(lang, "Проект TrackCut"),
                self.version
            ));
        }
        if let Some(o) = &self.options {
            if !(-11..=11).contains(&o.sort)
                || o.suffix.contains(['\r', '\n', '/', '\\', ':'])
                || o.split_ranges.contains(['\r', '\n'])
                || o.output_dir
                    .as_ref()
                    .is_some_and(|p| p.to_string_lossy().contains(['\r', '\n']))
                || container_code(container_from_code(&o.container)) != o.container
                || split_code(split_from_code(&o.split)) != o.split
            {
                return Err(tr(lang, "Настройки").into());
            }
        }
        for file in &self.files {
            for path in std::iter::once(&file.path)
                .chain(&file.append)
                .chain(&file.chapters_file)
                .chain(file.extras.iter().map(|e| &e.path))
            {
                if !Path::new(path).is_file() {
                    return Err(format!("{}: {path}", tr(lang, "Файл не найден")));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(tools: ToolPaths) -> App {
        App::with_settings(
            Settings {
                auto_update: false,
                ..Default::default()
            },
            tools,
        )
    }
    #[test]
    fn legacy_and_invalid_projects() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("test.trackcut");
        let mut app = app(ToolPaths::default());
        app.files.push(FileEntry::new("existing".into()));
        let old: Project =
            serde_json::from_str(r#"{"version":1,"files":[{"path":"missing.mkv"}]}"#).unwrap();
        assert!(old.files[0].include && old.options.is_none());
        for text in [
            r#"{"version":1,"files":[{"path":"missing.mkv"}]}"#,
            r#"{"version":9,"files":[{"path":"missing.mkv"}]}"#,
            "{",
        ] {
            write_project(&path, text).unwrap();
            app.load_project(&path);
            assert_eq!(app.files[0].path, Path::new("existing"));
        }
    }
    #[test]
    fn reordered_audio_requires_review() {
        let mut app = app(ToolPaths::default());
        let mut entry = FileEntry::new("episode.mkv".into());
        let mut info = MediaInfo::new("episode.mkv");
        for lang in ["rus", "eng"] {
            info.streams.push(StreamInfo {
                kind: StreamKind::Audio,
                language: Some(lang.into()),
                ..Default::default()
            });
        }
        entry.info = Some(info);
        entry.reset_flags();
        app.files.push(entry);
        let project = app.snapshot();
        assert!(project.files[0].matches(&app.files[0]));
        app.files[0].info.as_mut().unwrap().streams.reverse();
        assert!(!project.files[0].matches(&app.files[0]));
    }
    #[test]
    fn restore_project_after_probing() {
        let tools = ToolPaths::detect();
        if tools.ffprobe.is_none() {
            return;
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo");
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("первый сезон.trackcut");
        let file = root.join("sample.mkv");
        let mut app = app(tools);
        let mut entry = FileEntry::new(file.clone());
        entry.info = Some(probe::probe(&file, &app.tools).unwrap());
        entry.reset_flags();
        entry.order.swap(1, 2);
        entry.edits.chapters = Some(vec![trackcut_core::model::Chapter::new(
            0,
            None,
            Some("Вступление".into()),
        )]);
        entry.edits.tracks.insert(
            1,
            trackcut_core::editing::TrackEdit {
                title: Some("Озвучка".into()),
                language: Some("rus".into()),
            },
        );
        entry.edits.title = Some("Серия".into());
        entry.keep[2] = false;
        entry.keep_delay[1] = -250;
        entry.default_flag[1] = true;
        entry.forced_flag[3] = true;
        entry.extras.push(ExtraSource {
            info: probe::probe(&root.join("ru.srt"), &app.tools).unwrap(),
            tracks: vec![ExtraTrackUi {
                uid: 0,
                delay_ms: 175,
                default: false,
                syncing: false,
                sync_note: None,
            }],
        });
        let second = tmp.path().join("Серия 2.mkv");
        std::fs::copy(&file, &second).unwrap();
        let mut other = FileEntry::new(second);
        other.include = false;
        other.info = entry.info.clone();
        other.reset_flags();
        app.files = vec![entry, other];
        app.selected = 1;
        app.output_container = ContainerChoice::Mkv;
        app.output_dir = Some(tmp.path().into());
        app.split = SplitChoice::Ranges;
        app.split_ranges = "00:00:01-00:00:03".into();
        app.filter = "Русский".into();
        app.sort = -8;
        app.keep_tags = false;
        app.suffix = "_season".into();
        let json = serde_json::to_string(&app.snapshot()).unwrap();
        write_project(&path, &json).unwrap();
        app.files.clear();
        app.filter.clear();
        app.selected = 0;
        app.sort = 0;
        app.overwrite = true;
        app.split = SplitChoice::None;
        app.suffix.clear();
        app.open_inputs(vec![path]);
        assert!(!app.project_ready());
        let ctx = egui::Context::default();
        let start = std::time::Instant::now();
        while !app.project_ready() {
            app.poll_channels(&ctx);
            assert!(start.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!app.overwrite);
        assert_eq!(serde_json::to_string(&app.snapshot()).unwrap(), json);
    }
}
