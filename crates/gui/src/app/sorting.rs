use super::*;

// Signed, one-based column number in ui.ini. Zero restores container order.
fn next(current: i8, column: i8) -> i8 {
    if current == column {
        -column
    } else if current == -column {
        0
    } else {
        column
    }
}

pub(super) fn headers(ui: &mut egui::Ui, lang: Lang, sort: &mut i8) {
    for (index, title) in [
        "✓",
        "Тип",
        "№",
        "Кодек",
        "Язык дорожки",
        "Название",
        "Параметры",
        "Размер",
        "По умолч.",
        "Принуд.",
        "Файл",
    ]
    .into_iter()
    .enumerate()
    {
        let column = index as i8 + 1;
        let arrow = if *sort == column {
            " ↑"
        } else if *sort == -column {
            " ↓"
        } else {
            ""
        };
        let label = RichText::new(format!("{}{arrow}", tr(lang, title)))
            .strong()
            .small();
        if ui.add(egui::Button::new(label).frame(false)).clicked() {
            *sort = next(*sort, column);
        }
    }
    ui.label("");
    ui.label("");
    ui.end_row();
}

pub(super) fn order(
    info: &MediaInfo,
    [keep, default, forced]: [&[bool]; 3],
    lang: Lang,
    sort: i8,
) -> Vec<usize> {
    let mut ids: Vec<_> = (0..info.streams.len()).collect();
    let streams = &info.streams;
    ids.sort_by(|&i, &j| {
        let (a, b) = (&streams[i], &streams[j]);
        let ext = |s: &StreamInfo| match s.kind {
            StreamKind::Audio => "mka",
            StreamKind::Subtitle => "mks",
            _ => "",
        };
        let cmp = match sort.unsigned_abs() {
            1 => keep[i].cmp(&keep[j]),
            2 => kind_label(lang, a.kind).cmp(kind_label(lang, b.kind)),
            4 => a
                .codec_display()
                .to_lowercase()
                .cmp(&b.codec_display().to_lowercase()),
            5 => stream_language(lang, a)
                .to_lowercase()
                .cmp(&stream_language(lang, b).to_lowercase()),
            6 => stream_name(lang, a)
                .to_lowercase()
                .cmp(&stream_name(lang, b).to_lowercase()),
            7 => (a.resolution, a.channels, a.sample_rate, a.bitrate)
                .cmp(&(b.resolution, b.channels, b.sample_rate, b.bitrate))
                .then_with(|| params_for(lang, a).cmp(&params_for(lang, b))),
            8 => a
                .effective_size(info.duration_ms)
                .cmp(&b.effective_size(info.duration_ms)),
            9 => default[i].cmp(&default[j]),
            10 => forced[i].cmp(&forced[j]),
            11 => ext(a).cmp(ext(b)),
            _ => i.cmp(&j),
        };
        if sort < 0 {
            cmp.reverse()
        } else {
            cmp
        }
    });
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_sort_preserves_track_identity() {
        let mut entry = FileEntry::new(PathBuf::new());
        let mut info = MediaInfo::new("");
        for bytes in [100, 9, 100] {
            info.streams.push(StreamInfo {
                size_bytes: Some(bytes),
                ..Default::default()
            });
        }
        entry.keep = vec![false, true, false];
        assert_eq!(
            order(&info, [&entry.keep, &[], &[]], Lang::Ru, 8),
            [1, 0, 2]
        );
        assert_eq!(
            order(&info, [&entry.keep, &[], &[]], Lang::Ru, -8),
            [0, 2, 1]
        );
        assert_eq!(
            order(&info, [&entry.keep, &[], &[]], Lang::Ru, -1),
            [1, 0, 2]
        );
        assert_eq!(next(next(next(0, 8), 8), 8), 0);
        assert_eq!(entry.keep, [false, true, false]);
    }
}
