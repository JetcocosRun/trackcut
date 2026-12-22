use super::*;
use trackcut_core::sync::{waveform, SyncPattern, HOP_MS};

struct Wave {
    start: i64,
    data: Result<Vec<f32>, String>,
}
const CACHE: i64 = 60_000;
impl Wave {
    fn covers(&self, start: i64, span: i64) -> bool {
        self.start <= start.max(0) && self.start + CACHE >= start + span
    }
    fn paint(&self, ui: &egui::Ui, r: egui::Rect, start: i64, span: i64, color: Color32) {
        let painter = ui.painter_at(r);
        let y = r.center().y;
        painter.hline(r.x_range(), y, (1., color.gamma_multiply(0.4)));
        let data = match &self.data {
            Ok(data) => data,
            Err(msg) => {
                painter.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    msg,
                    egui::FontId::proportional(12.),
                    ORANGE,
                );
                return;
            }
        };
        let scale = r.height() * 0.47 / data.iter().copied().fold(0.001f32, f32::max);
        let width = r.width().ceil().max(1.) as i64;
        let index = |x: i64| (start - self.start + x * span / width).div_euclid(HOP_MS);
        for x in 0..width {
            let a = index(x);
            if a < 0 || a >= data.len() as i64 {
                continue;
            }
            let b = index(x + 1).max(a + 1).min(data.len() as i64);
            let amp = data[a as usize..b as usize]
                .iter()
                .copied()
                .fold(0f32, f32::max)
                * scale;
            painter.vline(r.left() + x as f32, y - amp..=y + amp, (1., color));
        }
    }
}

pub(super) struct Alignment {
    pub owner: PathBuf,
    pub target: PathBuf,
    pub estimate: Option<OffsetEstimate>,
    indices: Option<[usize; 2]>,
    audio: bool,
    waves: Option<[Wave; 2]>,
    rx: Option<Receiver<[Wave; 2]>>,
    span: i64,
    fps: [f64; 2],
    pub tempo: f64,
    pub export: bool,
}

impl Alignment {
    pub fn new(entry: &FileEntry, source: usize, uid: usize, internal: bool) -> Self {
        let main = entry.info.as_ref().unwrap();
        let target = if internal {
            main
        } else {
            &entry.extras[source].info
        };
        let reference = main_audio_uid(main, &entry.keep)
            .filter(|&i| !internal || i != uid)
            .or_else(|| {
                main.streams
                    .iter()
                    .enumerate()
                    .position(|(i, s)| s.kind == StreamKind::Audio && (!internal || i != uid))
            });
        let stream = &target.streams[uid];
        let audio = stream.kind == StreamKind::Audio && stream.ff_index.is_some();
        let indices = reference.and_then(|i| Some([main.streams[i].ff_index?, stream.ff_index?]));
        let fps = |info: &MediaInfo| {
            info.streams
                .iter()
                .find_map(|s| s.fps.filter(|v| *v > 0.))
                .unwrap_or(24.)
        };
        Self {
            owner: main.path.clone(),
            target: target.path.clone(),
            estimate: None,
            indices,
            audio,
            waves: None,
            rx: None,
            span: 10000,
            fps: [fps(target), fps(main)],
            tempo: 1.,
            export: false,
        }
    }

    fn load(&mut self, ui: &egui::Ui, tools: &ToolPaths, starts: [i64; 2], indices: [usize; 2]) {
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(waves) => self.waves = Some(waves),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => {}
            }
            self.rx = None;
        }
        if self
            .waves
            .as_ref()
            .is_some_and(|w| (0..2).all(|i| w[i].covers(starts[i], self.span)))
        {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let paths = [self.owner.clone(), self.target.clone()];
        let tools = tools.clone();
        let ctx = ui.ctx().clone();
        let span = self.span;
        std::thread::spawn(move || {
            let waves = std::array::from_fn(|i| {
                let start = (starts[i] - (CACHE - span) / 2).max(0);
                Wave {
                    start,
                    data: waveform(&tools, &paths[i], indices[i], start as u64, CACHE as u64)
                        .map_err(|e| e.to_string()),
                }
            });
            let _ = tx.send(waves);
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, app: &App, time: &mut u64, delay: &mut i64) -> bool {
        let mut changed = false;
        let lang = app.lang;
        if !self.audio || app.tools.ffmpeg.is_none() {
            return false;
        }
        if let Some(ids) = self.indices {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ACCENT, format!("A · #{}", ids[0]));
                ui.colored_label(
                    GREEN,
                    format!("B · #{}  {:+} {}", ids[1], delay, tr(lang, "мс")),
                );
                ui.small(tr(lang, "Перетащите нижнюю волну"));
                for s in [2, 10, 30] {
                    ui.selectable_value(&mut self.span, s * 1000, format!("{s} s"));
                }
                if self.rx.is_some() {
                    ui.spinner();
                }
            });
            let start = (*time as i64 - self.span / 2).max(0);
            let (r, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 94.), egui::Sense::hover());
            let bottom = egui::Rect::from_min_max(egui::pos2(r.left(), r.center().y), r.max);
            let drag = ui
                .interact(bottom, ui.id().with("audio_delay"), egui::Sense::drag())
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if drag.dragged() {
                *delay = (*delay
                    + (drag.drag_delta().x * self.span as f32 / r.width().max(1.)).round() as i64)
                    .clamp(-600000, 600000);
                changed = true;
            }
            let starts = [start, start - *delay];
            self.load(ui, &app.tools, starts, ids);
            ui.painter()
                .rect_filled(r, 4., ui.visuals().extreme_bg_color);
            for i in 1..10 {
                ui.painter().vline(
                    r.left() + r.width() * i as f32 / 10.,
                    r.y_range(),
                    (1., MUTED.gamma_multiply(0.22)),
                );
            }
            if let Some(w) = &self.waves {
                w[0].paint(
                    ui,
                    bottom.translate(egui::vec2(0., -bottom.height())),
                    starts[0],
                    self.span,
                    ACCENT,
                );
                w[1].paint(ui, bottom, starts[1], self.span, GREEN);
            }
            ui.painter().vline(
                r.left() + r.width() * (*time as i64 - start) as f32 / self.span as f32,
                r.y_range(),
                (1.5, ORANGE),
            );
        }
        if let Some(e) = &self.estimate {
            ui.horizontal_wrapped(|ui| {
                for p in &e.points {
                    let text = format!(
                        "{}  {:+} {}",
                        format_duration(p.time_ms),
                        p.delay_ms,
                        tr(lang, "мс")
                    );
                    if ui
                        .small_button(RichText::new(text).color(if p.score >= 0.2 {
                            ACCENT
                        } else {
                            MUTED
                        }))
                        .on_hover_text(format!("r = {:.2}", p.score))
                        .clicked()
                    {
                        *time = p.time_ms;
                        changed = true;
                    }
                }
            });
            if let SyncPattern::Drift { tempo, offset_ms } = e.pattern {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(format!("{} → {:.5}%", tr(lang, "Темп"), tempo * 100.))
                        .clicked()
                    {
                        self.tempo = tempo;
                    }
                    ui.label(format!(
                        "{} {offset_ms:+} {}",
                        tr(lang, "Сдвиг после экспорта"),
                        tr(lang, "мс")
                    ));
                });
            }
        }
        ui.collapsing(tr(lang,"Коррекция темпа · MKA / FLAC"),|ui|{
            ui.colored_label(ORANGE,tr(lang,"Звук будет перекодирован. Добавьте MKA вместо исходной дорожки. Сдвиг задаётся отдельно."));
            ui.horizontal_wrapped(|ui|{
                ui.label("FPS");
                ui.add(egui::DragValue::new(&mut self.fps[0]).speed(0.001).range(1.0..=240.).fixed_decimals(3));
                ui.label("→");
                ui.add(egui::DragValue::new(&mut self.fps[1]).speed(0.001).range(1.0..=240.).fixed_decimals(3));
                let ratio=self.fps[1]/self.fps[0];
                if ui.add_enabled((0.8..=1.25).contains(&ratio),egui::Button::new("FPS → ×")).clicked(){self.tempo=ratio;}
                ui.label(tr(lang,"Темп"));
                ui.add(egui::DragValue::new(&mut self.tempo).speed(0.00001).range(0.8..=1.25).fixed_decimals(7).prefix("×"));
                self.export=ui.add_enabled(!app.is_busy() && self.tempo!=1.,egui::Button::new(tr(lang,"Сохранить MKA"))).clicked();
            });
        });
        changed
    }
}
