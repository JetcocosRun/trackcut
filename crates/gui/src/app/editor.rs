use super::*;
use trackcut_core::{
    editing::{chapters_xml, timestamp, Edits},
    model::Chapter,
    plan::parse_time_ms,
};

struct Dragged(usize);

fn move_track(order: &mut Vec<usize>, from: usize, target: usize, after: bool) {
    if from == target {
        return;
    }
    let Some(i) = order.iter().position(|&id| id == from) else {
        return;
    };
    let Some(j) = order.iter().position(|&id| id == target) else {
        return;
    };
    order.remove(i);
    order.insert(j + usize::from(after) - usize::from(i < j), from);
}

pub(super) fn handle(
    ui: &mut egui::Ui,
    order: &mut Vec<usize>,
    uid: usize,
    enabled: bool,
    lang: Lang,
) -> egui::Rect {
    let response = ui
        .add_enabled(
            enabled,
            egui::Label::new(RichText::new(format!("≡ {}", uid + 1)).color(ACCENT))
                .sense(egui::Sense::drag()),
        )
        .on_hover_text(tr(lang, "Перетащите для изменения порядка"));
    if !enabled {
        return response.rect;
    }
    response.dnd_set_drag_payload(Dragged(uid));
    if response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    let Some(src) = egui::DragAndDrop::payload::<Dragged>(ui.ctx()) else {
        return response.rect;
    };
    let Some(p) = ui.ctx().pointer_interact_pos() else {
        return response.rect;
    };
    let rect = ui.clip_rect();
    let mid = response.rect.center().y;
    if !rect.contains(p) || (p.y - mid).abs() > 17.5 {
        return response.rect;
    }
    let after = p.y >= mid;
    let y = mid + if after { 15. } else { -15. };
    ui.painter().hline(rect.x_range(), y, (2., ACCENT));
    if ui.input(|i| i.pointer.any_released()) {
        move_track(order, src.0, uid, after);
        egui::DragAndDrop::clear_payload(ui.ctx());
        ui.ctx().request_repaint();
    }
    response.rect
}

pub(super) fn chapters(
    ui: &mut egui::Ui,
    info: &MediaInfo,
    edits: &mut Edits,
    lang: Lang,
    export: &mut Option<String>,
) {
    let mut rows = edits
        .chapters
        .clone()
        .unwrap_or_else(|| info.chapters.clone());
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr(lang, "Добавить главу")).clicked() {
            let ms = rows.last().map_or(0, |c| c.start_ms.saturating_add(60000));
            let ms = ms.min(info.duration_ms.unwrap_or(u64::MAX).saturating_sub(1));
            rows.push(Chapter::new(ms, None, Some(String::new())));
            changed = true;
        }
        if ui.button(tr(lang, "Сбросить")).clicked() {
            rows = info.chapters.clone();
            edits.chapters = None;
        }
        if ui
            .add_enabled(
                !rows.is_empty(),
                egui::Button::new(tr(lang, "Экспорт XML…")),
            )
            .clicked()
        {
            if let Ok(xml) = chapters_xml(&rows, info.duration_ms) {
                *export = Some(xml);
            }
        }
        ui.small("HH:MM:SS.mmm");
    });
    let mut remove = None;
    egui::ScrollArea::vertical()
        .id_salt("chapters_editor")
        .max_height((ui.available_height() - 38.).max(80.))
        .show(ui, |ui| {
            for (i, c) in rows.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{:02}", i + 1));
                    let r = ui.add(
                        egui::DragValue::new(&mut c.start_ms)
                            .speed(100.)
                            .custom_formatter(|v, _| timestamp(v as u64))
                            .custom_parser(|s| parse_time_ms(s).map(|v| v as f64)),
                    );
                    changed |= r.changed();
                    let mut title = c.title.clone().unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut title)
                                .hint_text(tr(lang, "Название"))
                                .desired_width((ui.available_width() - 46.).max(80.)),
                        )
                        .changed()
                    {
                        c.title = Some(title);
                        changed = true;
                    }
                    if ui.small_button("×").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
    if let Some(i) = remove {
        rows.remove(i);
        changed = true;
    }
    if changed {
        edits.chapters = Some(rows);
    }
    if let Some(list) = &edits.chapters {
        if let Err(e) = chapters_xml(list, info.duration_ms) {
            ui.colored_label(ORANGE, e.to_string());
        }
    }
}

fn field(ui: &mut egui::Ui, edit: &mut Option<String>, original: &str, width: f32) {
    let mut text = edit.as_deref().unwrap_or(original).to_owned();
    if ui
        .add(egui::TextEdit::singleline(&mut text).desired_width(width))
        .changed()
    {
        *edit = (text != original).then_some(text);
    }
}

pub(super) fn tags(ui: &mut egui::Ui, info: &MediaInfo, edits: &mut Edits, lang: Lang) {
    egui::ScrollArea::both().id_salt("tag_edit").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.strong(tr(lang, "Название"));
            let title = info
                .tags
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("title"))
                .map_or("", |(_, v)| v.as_str());
            field(ui, &mut edits.title, title, 310.);
            if ui.button(tr(lang, "Сбросить")).clicked() {
                edits.title = None;
                edits.tracks.clear();
                edits.tags = None;
            }
        });
        ui.separator();
        ui.heading(tr(lang, "Дорожки"));
        egui::Grid::new("track_edit").striped(true).show(ui, |ui| {
            ui.label("№");
            ui.label(tr(lang, "Тип"));
            ui.label(tr(lang, "Название"));
            ui.label(format!("{} (ISO 639-2)", tr(lang, "Язык")));
            ui.end_row();
            for (uid, s) in info
                .streams
                .iter()
                .enumerate()
                .filter(|(_, s)| s.kind.is_selectable())
            {
                ui.label((uid + 1).to_string());
                ui.label(kind_label(lang, s.kind));
                let edit = edits.tracks.entry(uid).or_default();
                field(
                    ui,
                    &mut edit.title,
                    s.title.as_deref().unwrap_or_default(),
                    280.,
                );
                field(
                    ui,
                    &mut edit.language,
                    s.language.as_deref().unwrap_or("und"),
                    86.,
                );
                ui.end_row();
            }
        });
        edits
            .tracks
            .retain(|_, e| e.title.is_some() || e.language.is_some());
        ui.separator();
        ui.heading(tr(lang, "Теги контейнера"));
        let mut pairs = edits.tags.clone().unwrap_or_else(|| {
            info.tags
                .iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.to_lowercase().as_str(),
                        "title"
                            | "encoder"
                            | "major_brand"
                            | "minor_version"
                            | "compatible_brands"
                            | "creation_time"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        });
        let mut changed = false;
        let mut remove = None;
        for (i, (key, value)) in pairs.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(key)
                            .desired_width(150.)
                            .hint_text("ARTIST"),
                    )
                    .changed();
                changed |= ui
                    .add(egui::TextEdit::singleline(value).desired_width(320.))
                    .changed();
                if ui.small_button("×").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            pairs.remove(i);
            changed = true;
        }
        if ui.button(tr(lang, "Добавить тег")).clicked() {
            pairs.push(Default::default());
            changed = true;
        }
        if changed {
            edits.tags = Some(pairs);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_handle_in_grid() {
        let ctx = egui::Context::default();
        let mut order = vec![0, 1, 2];
        let mut frame = |events: Vec<egui::Event>| {
            let mut centers = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::Grid::new("tracks")
                            .min_row_height(30.)
                            .spacing([8., 5.])
                            .show(ui, |ui| {
                                for uid in order.clone() {
                                    ui.label("video");
                                    let rect = handle(ui, &mut order, uid, true, Lang::Ru);
                                    centers.push(rect.center());
                                    ui.end_row();
                                }
                            });
                    });
                },
            );
            centers
        };
        frame(vec![]);
        let positions = frame(vec![]);
        let from = positions[0];
        let to = positions[2] + egui::vec2(0., 6.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(from), button(from, true)]);
        frame(vec![egui::Event::PointerMoved(to)]);
        frame(vec![button(to, false)]);
        assert_eq!(order, [1, 2, 0]);
    }

    #[test]
    fn move_both_directions() {
        let mut ids = vec![0, 1, 2, 3];
        move_track(&mut ids, 1, 3, true);
        assert_eq!(ids, [0, 2, 3, 1]);
        move_track(&mut ids, 3, 0, false);
        assert_eq!(ids, [3, 0, 2, 1]);
        move_track(&mut ids, 3, 3, true);
        assert_eq!(ids, [3, 0, 2, 1]);
    }
}
