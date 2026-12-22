use super::*;
use trackcut_core::model::language_name;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Subs {
    None,
    #[default]
    Forced,
    Language,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Rule {
    primary: String,
    title: String,
    second: String,
    subtitles: Subs,
    sub_lang: String,
    all_matches: bool,
}
impl Default for Rule {
    fn default() -> Self {
        Self {
            primary: "rus".into(),
            title: String::new(),
            second: String::new(),
            subtitles: Subs::Forced,
            sub_lang: "rus".into(),
            all_matches: false,
        }
    }
}
#[derive(Default)]
pub(super) struct Editor {
    pub open: bool,
    pub rule: Rule,
    pub name: String,
}
fn language(code: &str) -> String {
    let code = code
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    language_name(&code).map(str::to_owned).unwrap_or(code)
}
fn matches_language(wanted: &str, stream: &StreamInfo) -> bool {
    wanted.is_empty()
        || wanted == "*"
        || language(stream.language.as_deref().unwrap_or("und")) == wanted
}
struct Selection {
    keep: Vec<bool>,
    main: usize,
}
impl Rule {
    fn select(&self, info: &MediaInfo) -> Option<Selection> {
        if !info.streams.iter().any(|s| s.kind == StreamKind::Video) {
            return None;
        }
        let primary = language(&self.primary);
        let second = language(&self.second);
        let title = self.title.trim().to_lowercase();
        let sub = language(&self.sub_lang);
        let matches = |s: &StreamInfo, lang: &str, filter: &str| {
            s.kind == StreamKind::Audio
                && matches_language(lang, s)
                && (filter.is_empty()
                    || s.title
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(filter))
        };
        let best = |lang: &str, filter: &str, except: Option<usize>| {
            info.streams
                .iter()
                .enumerate()
                .filter(|(i, s)| Some(*i) != except && matches(s, lang, filter))
                .max_by_key(|(i, s)| {
                    (
                        s.channels.unwrap_or(0),
                        s.bitrate.unwrap_or(0),
                        s.default,
                        std::cmp::Reverse(*i),
                    )
                })
                .map(|(i, _)| i)
        };
        let main = best(&primary, &title, None)?;
        let other = if second.is_empty() {
            None
        } else {
            best(&second, "", Some(main))
        };
        let keep = info
            .streams
            .iter()
            .enumerate()
            .map(|(i, s)| match s.kind {
                StreamKind::Video => true,
                StreamKind::Audio => {
                    i == main
                        || Some(i) == other
                        || (self.all_matches
                            && (matches(s, &primary, &title)
                                || (!second.is_empty() && matches(s, &second, ""))))
                }
                StreamKind::Subtitle => match self.subtitles {
                    Subs::None => false,
                    Subs::All => true,
                    Subs::Language => matches_language(&sub, s),
                    Subs::Forced => s.forced && matches_language(&sub, s),
                },
                _ => false,
            })
            .collect();
        Some(Selection { main, keep })
    }
}

impl Selection {
    fn apply(self, entry: &mut FileEntry) {
        if let Some(info) = &entry.info {
            for (i, s) in info.streams.iter().enumerate() {
                if s.kind == StreamKind::Audio {
                    entry.default_flag[i] = i == self.main;
                }
            }
            entry.keep = self.keep;
        }
    }
    fn description(&self, info: &MediaInfo, lang: Lang) -> String {
        info.streams
            .iter()
            .enumerate()
            .filter(|(i, s)| self.keep[*i] && s.kind != StreamKind::Video)
            .map(|(i, s)| {
                format!(
                    "{}#{} {} {} {}",
                    if i == self.main { "★ " } else { "" },
                    i + 1,
                    kind_label(lang, s.kind),
                    stream_language(lang, s),
                    stream_name(lang, s)
                )
            })
            .collect::<Vec<_>>()
            .join("  ·  ")
    }
}
impl App {
    pub(super) fn show_series(&mut self, ctx: &egui::Context) {
        if !self.series.open {
            return;
        }
        let lang = self.lang;
        let mut close = false;
        let mut apply = false;
        let editor = &mut self.series;
        let presets = &mut self.cfg.presets;
        let modal = egui::Modal::new(egui::Id::new("series_editor")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 70.).clamp(280., 680.));
            ui.horizontal(|ui| {
                ui.heading(tr(lang, "Пресеты сериалов…"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.button(tr(lang, "Закрыть")).clicked();
                });
            });
            let (matched, missed) = egui::ScrollArea::vertical()
                .max_height((ctx.screen_rect().height() - 150.).max(160.))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (label, rule) in [
                            ("RU · Forced", Rule::default()),
                            (
                                "RU + EN · RU",
                                Rule {
                                    second: "eng".into(),
                                    subtitles: Subs::Language,
                                    ..Default::default()
                                },
                            ),
                            (
                                "EN · RU",
                                Rule {
                                    primary: "eng".into(),
                                    subtitles: Subs::Language,
                                    ..Default::default()
                                },
                            ),
                            (
                                "JA · RU",
                                Rule {
                                    primary: "jpn".into(),
                                    subtitles: Subs::Language,
                                    ..Default::default()
                                },
                            ),
                        ] {
                            if ui.button(label).clicked() {
                                editor.rule = rule;
                                editor.name.clear();
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("custom_rules")
                            .selected_text(tr(lang, "Мои пресеты"))
                            .show_ui(ui, |ui| {
                                for (name, rule) in presets.iter() {
                                    if ui.selectable_label(editor.name == *name, name).clicked() {
                                        editor.rule = rule.clone();
                                        editor.name = name.clone();
                                    }
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut editor.name)
                                .hint_text(tr(lang, "Название"))
                                .desired_width(160.),
                        );
                        let name = editor.name.trim();
                        let exists = presets.contains_key(name);
                        let action = if exists {
                            "Обновить"
                        } else {
                            "Сохранить"
                        };
                        if ui
                            .add_enabled(!name.is_empty(), egui::Button::new(tr(lang, action)))
                            .clicked()
                        {
                            presets.insert(name.into(), editor.rule.clone());
                        }
                        if ui
                            .add_enabled(exists, egui::Button::new(tr(lang, "Удалить")))
                            .clicked()
                        {
                            presets.remove(name);
                            editor.name.clear();
                        }
                    });
                    ui.separator();
                    let rule = &mut editor.rule;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(lang, "Основной язык"));
                        ui.add(
                            egui::TextEdit::singleline(&mut rule.primary)
                                .desired_width(60.)
                                .hint_text("*"),
                        );
                        ui.label(tr(lang, "Название"));
                        ui.add(
                            egui::TextEdit::singleline(&mut rule.title)
                                .hint_text("LostFilm")
                                .desired_width(140.),
                        );
                        ui.label(tr(lang, "Второй язык"));
                        ui.add(
                            egui::TextEdit::singleline(&mut rule.second)
                                .desired_width(60.)
                                .hint_text("eng"),
                        );
                    });
                    ui.small(tr(lang, "Коды языков: rus, eng, jpn. * — любой язык."));
                    ui.checkbox(&mut rule.all_matches, tr(lang, "Все подходящие озвучки"));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(lang, "Субтитры"));
                        for (mode, label) in [
                            (Subs::None, "Нет"),
                            (Subs::Forced, "Принуд."),
                            (Subs::Language, "Язык"),
                            (Subs::All, "Всё"),
                        ] {
                            ui.selectable_value(&mut rule.subtitles, mode, tr(lang, label));
                        }
                        if matches!(rule.subtitles, Subs::Forced | Subs::Language) {
                            ui.add(
                                egui::TextEdit::singleline(&mut rule.sub_lang)
                                    .desired_width(70.)
                                    .hint_text("*"),
                            );
                        }
                    });
                    ui.separator();
                    let mut matched = 0;
                    let mut missed = 0;
                    for entry in self.files.iter().filter(|e| e.include) {
                        if let Some((info, selection)) = entry
                            .info
                            .as_ref()
                            .and_then(|info| rule.select(info).map(|s| (info, s)))
                        {
                            matched += 1;
                            ui.strong(entry.name());
                            ui.small(selection.description(info, lang));
                        } else {
                            missed += 1;
                            ui.colored_label(
                                ORANGE,
                                format!("{} · {}", entry.name(), tr(lang, "Нет совпадения")),
                            );
                        }
                    }
                    (matched, missed)
                })
                .inner;
            ui.separator();
            if missed > 0 {
                ui.colored_label(
                    ORANGE,
                    format!("{}: {missed}", tr(lang, "Будут сняты с обработки")),
                );
            }
            ui.horizontal_wrapped(|ui| {
                apply = ui
                    .add_enabled(
                        matched > 0,
                        egui::Button::new(format!(
                            "{} ({matched})",
                            tr(lang, "Применить к отмеченным")
                        ))
                        .fill(PRIMARY),
                    )
                    .clicked();
                ui.small(tr(lang, "★ — аудио по умолчанию"));
            });
        });
        if modal.should_close() {
            close = true;
        }
        if close {
            self.series.open = false;
        }
        if apply {
            self.apply_series();
        }
    }
    fn apply_series(&mut self) {
        let mut count = 0;
        for entry in self.files.iter_mut().filter(|e| e.include) {
            if let Some(selection) = entry
                .info
                .as_ref()
                .and_then(|info| self.series.rule.select(info))
            {
                selection.apply(entry);
                count += 1;
            } else {
                entry.include = false;
            }
        }
        self.status = format!("{}: {count}", tr(self.lang, "Применено"));
        self.series.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn episode() -> FileEntry {
        let mut info = MediaInfo::new("S01E01.mkv");
        for (kind, lang, name, channels, forced) in [
            (StreamKind::Video, "und", "", 0, false),
            (StreamKind::Audio, "en-US", "Original", 6, false),
            (StreamKind::Audio, "ru", "Дубляж", 2, false),
            (StreamKind::Audio, "rus", "Дубляж 5.1", 6, false),
            (StreamKind::Audio, "rus", "Commentary", 8, false),
            (StreamKind::Subtitle, "rus", "Full", 0, false),
            (StreamKind::Subtitle, "ru", "Signs", 0, true),
            (StreamKind::Subtitle, "eng", "Signs", 0, true),
        ] {
            info.streams.push(StreamInfo {
                kind,
                language: Some(lang.into()),
                title: Some(name.into()),
                channels: Some(channels),
                forced,
                default: lang == "en-US",
                ..Default::default()
            });
        }
        let mut e = FileEntry::new(info.path.clone());
        e.info = Some(info);
        e.reset_flags();
        e
    }
    #[test]
    fn matches_content_after_reorder() {
        let mut e = episode();
        let rule = Rule {
            title: "дУБ".into(),
            second: "eng".into(),
            ..Default::default()
        };
        for _ in 0..2 {
            let info = e.info.as_mut().unwrap();
            info.streams.reverse();
            e.reset_flags();
            let chosen = rule.select(e.info.as_ref().unwrap()).unwrap();
            chosen.apply(&mut e);
            let mut kept = Vec::new();
            for (i, s) in e.info.as_ref().unwrap().streams.iter().enumerate() {
                assert_eq!(e.default_flag[i], s.display_name() == "Дубляж 5.1");
                if e.keep[i] {
                    kept.push(s.display_name());
                    if s.kind == StreamKind::Subtitle {
                        assert_eq!(s.language.as_deref(), Some("ru"));
                    }
                }
            }
            kept.sort();
            assert_eq!(kept, ["Original", "Signs", "Без названия", "Дубляж 5.1"]);
        }
    }
    #[test]
    fn only_checked_episodes_are_changed() {
        let mut app = App::with_settings(
            Settings {
                auto_update: false,
                ..Default::default()
            },
            ToolPaths::default(),
        );
        let mut missing = episode();
        missing
            .info
            .as_mut()
            .unwrap()
            .streams
            .retain(|s| s.language.as_deref() == Some("en-US") || s.kind == StreamKind::Video);
        missing.reset_flags();
        let mut skipped = episode();
        skipped.include = false;
        app.files = vec![episode(), missing, skipped];
        app.series.rule.all_matches = true;
        app.series.rule.subtitles = Subs::Language;
        app.series.open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| app.show_series(ctx));
        assert!(app.files[1].include);
        app.apply_series();
        assert_eq!(
            app.files[0].keep,
            [true, false, true, true, true, true, true, false]
        );
        assert!(!app.files[1].include);
        assert!(app.files[1].keep.iter().all(|v| *v));
        assert!(app.files[2].keep.iter().all(|v| *v));
    }
    #[test]
    fn named_rule_survives_settings() {
        let mut cfg = Settings::default();
        let rule = Rule {
            title: "Команда = 1".into(),
            subtitles: Subs::None,
            ..Default::default()
        };
        cfg.presets.insert("Сезон".into(), rule.clone());
        let encoded = serde_json::to_string(&cfg.presets).unwrap();
        let restored: std::collections::BTreeMap<String, Rule> =
            serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored["Сезон"], rule);
    }
}
