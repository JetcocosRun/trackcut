use super::*;

#[derive(Default, Debug, PartialEq)]
pub(super) struct Estimate {
    before: u64,
    pub(super) after: u64,
    removed: usize,
}

pub(super) fn extras(entry: &FileEntry) -> Option<u64> {
    entry.extras.iter().try_fold(0u64, |sum, e| {
        e.tracks.iter().try_fold(sum, |n, t| {
            n.checked_add(
                e.info
                    .streams
                    .get(t.uid)?
                    .effective_size(e.info.duration_ms)?,
            )
        })
    })
}

pub(super) fn estimate(
    entry: &FileEntry,
    container: ContainerChoice,
    attachments: bool,
    split: SplitChoice,
) -> Option<Estimate> {
    let info = entry.info.as_ref()?;
    if entry.file_size == 0
        || entry.kept_count() == 0
        || !entry.append.is_empty()
        || split == SplitChoice::Ranges
    {
        return None;
    }
    let mut result = Estimate {
        before: entry.file_size,
        after: entry.file_size,
        removed: 0,
    };
    for (i, s) in info.streams.iter().enumerate() {
        if s.kind.is_selectable() && !*entry.keep.get(i)? {
            result.removed += 1;
            result.after = result
                .after
                .checked_sub(s.effective_size(info.duration_ms)?)?;
        }
    }
    if !attachments || !container.resolve(&entry.path).supports_mkvmerge() {
        for a in &info.attachments {
            result.after = result.after.checked_sub(a.size)?;
        }
    }
    if result.after == 0 {
        return None;
    }
    result.after = result.after.checked_add(extras(entry)?)?;
    Some(result)
}

pub(super) fn show(ui: &mut egui::Ui, lang: Lang, estimate: Option<Estimate>) {
    let Some(e) = estimate else {
        ui.small(tr(lang, "Оценка размера недоступна"));
        return;
    };
    let diff = e.before.abs_diff(e.after);
    let (color, sign) = match e.after.cmp(&e.before) {
        std::cmp::Ordering::Less => (GREEN, "−"),
        std::cmp::Ordering::Greater => (ORANGE, "+"),
        _ => (MUTED, ""),
    };
    ui.horizontal_wrapped(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(120., 14.), egui::Sense::hover());
        let max = e.before.max(e.after) as f32;
        for (y, n, c) in [(0., e.before, ACCENT), (8., e.after, color)] {
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    r.min + egui::vec2(0., y),
                    egui::vec2((r.width() * n as f32 / max).max(1.), 6.),
                ),
                2.,
                c,
            );
        }
        ui.strong(format!(
            "{} → ≈ {}",
            format_size(e.before),
            format_size(e.after)
        ));
        ui.colored_label(
            color,
            format!(
                "{sign}{} ({sign}{:.1}%)",
                format_size(diff),
                diff as f64 * 100. / e.before as f64
            ),
        );
        ui.small(format!(
            "{} {} · {}",
            tr(lang, "Исключено дорожек"),
            e.removed,
            tr(lang, "Без перекодирования")
        ));
    });
}

pub(super) fn queue(app: &App, ui: &mut egui::Ui) {
    let mut entries = app.files.iter().filter(|e| e.include && e.kept_count() > 0);
    let count = entries.clone().count();
    if count < 2 {
        return;
    }
    let sum = entries.try_fold(Estimate::default(), |mut total, e| {
        let item = estimate(e, app.output_container, app.keep_attachments, app.split)?;
        total.before = total.before.checked_add(item.before)?;
        total.after = total.after.checked_add(item.after)?;
        total.removed += item.removed;
        Some(total)
    });
    ui.horizontal(|ui| {
        ui.strong(format!("Σ ×{count}"));
        show(ui, app.lang, sum);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn savings_account_for_growth_attachments_and_unknown_sizes() {
        let mut e = FileEntry::new("sample.mkv".into());
        e.file_size = 1000;
        let audio = |size| StreamInfo {
            kind: StreamKind::Audio,
            size_bytes: size,
            ..Default::default()
        };
        let mut info = MediaInfo::new(&e.path);
        info.streams = vec![audio(None), audio(Some(200))];
        info.attachments.push(trackcut_core::model::AttachmentInfo {
            id: 1,
            file_name: "a".into(),
            mime_type: "font/ttf".into(),
            size: 50,
        });
        e.info = Some(info);
        e.reset_flags();
        let calc = |e: &FileEntry| estimate(e, ContainerChoice::Mkv, true, SplitChoice::None);
        assert_eq!(calc(&e).unwrap().after, 1000);
        e.keep[1] = false;
        assert_eq!(
            calc(&e),
            Some(Estimate {
                before: 1000,
                after: 800,
                removed: 1
            })
        );
        assert_eq!(
            estimate(&e, ContainerChoice::Mkv, false, SplitChoice::None)
                .unwrap()
                .after,
            750
        );
        let mut extra = MediaInfo::new("extra.mka");
        extra.streams.push(audio(Some(300)));
        e.extras.push(ExtraSource {
            info: extra,
            tracks: vec![ExtraTrackUi {
                uid: 0,
                default: false,
                delay_ms: 0,
                syncing: false,
                sync_note: None,
            }],
        });
        assert_eq!(calc(&e).unwrap().after, 1100);
        assert!(estimate(&e, ContainerChoice::Mkv, true, SplitChoice::Ranges).is_none());
        e.keep = vec![false, true];
        assert!(calc(&e).is_none());
    }
}
