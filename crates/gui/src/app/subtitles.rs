use super::*;
use crate::preview::hidden_command;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Stdio},
};
use trackcut_core::plan::parse_time_ms;

struct Cue {
    start: u64,
    end: u64,
    text: String,
}
fn parse(block: &str) -> Option<Cue> {
    let mut lines = block.lines();
    let (left, right) = lines.find(|s| s.contains("-->"))?.split_once("-->")?;
    let start = parse_time_ms(left.trim())?;
    let end = parse_time_ms(right.split_whitespace().next()?)?;
    let mut text = lines.collect::<Vec<_>>().join("\n");
    for tag in ["<i>", "</i>", "<u>", "</u>", "<b>", "</b>", "</font>"] {
        text = text.replace(tag, "");
    }
    while let Some(i) = text.find("<font ") {
        let Some(j) = text[i..].find('>') else {
            break;
        };
        text.replace_range(i..=i + j, "");
    }
    (start < end && !text.is_empty()).then_some(Cue { start, end, text })
}

struct Reader {
    child: Child,
    rx: Receiver<Cue>,
}
impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Reader {
    fn new(tools: &ToolPaths, path: &Path, index: usize) -> Result<Self, String> {
        let mut child = hidden_command(tools.ffmpeg().map_err(|e| e.to_string())?)
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(path)
            .arg("-map")
            .arg(format!("0:{index}"))
            .args(["-c:s", "srt", "-flush_packets", "1", "-f", "srt", "pipe:1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(256);
        std::thread::spawn(move || {
            let mut block = String::new();
            for line in BufReader::new(out.take(32 * 1024 * 1024))
                .lines()
                .map_while(Result::ok)
                .chain(std::iter::once(String::new()))
            {
                if line.trim().is_empty() {
                    if let Some(cue) = parse(block.trim_end()) {
                        if tx.send(cue).is_err() {
                            break;
                        }
                    }
                    block.clear();
                } else if block.len() < 65536 {
                    block.push_str(&line);
                    block.push('\n');
                }
            }
        });
        Ok(Self { child, rx })
    }
}
pub(super) struct Subtitles {
    tracks: Vec<(usize, String)>,
    selected: Option<usize>,
    reader: Option<Reader>,
    cues: Vec<Cue>,
    longest: u64,
    error: Option<String>,
}
impl Subtitles {
    pub(super) fn new(info: &MediaInfo, lang: Lang) -> Self {
        let tracks = info
            .streams
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind == StreamKind::Subtitle && s.is_text_subtitle())
            .filter_map(|(i, s)| {
                Some((
                    s.ff_index?,
                    format!(
                        "#{}  {}  {}",
                        i + 1,
                        stream_language(lang, s),
                        truncate_chars(&stream_name(lang, s), 25)
                    ),
                ))
            })
            .collect();
        Self {
            tracks,
            selected: None,
            reader: None,
            cues: vec![],
            longest: 0,
            error: None,
        }
    }
    pub(super) fn controls(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tools: &ToolPaths,
        path: &Path,
    ) {
        if self.tracks.is_empty() {
            return;
        }
        let before = self.selected;
        let off = format!("{} · {}", tr(lang, "Субтитры"), tr(lang, "Нет"));
        egui::ComboBox::from_id_salt("subtitles")
            .width(195.)
            .selected_text(
                self.selected
                    .map_or(off.as_str(), |i| self.tracks[i].1.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.selected, None, &off);
                for (i, (_, label)) in self.tracks.iter().enumerate() {
                    ui.selectable_value(&mut self.selected, Some(i), label);
                }
            });
        if self.selected != before {
            self.reader = None;
            self.cues.clear();
            self.longest = 0;
            self.error = None;
            if let Some(i) = self.selected {
                match Reader::new(tools, path, self.tracks[i].0) {
                    Ok(reader) => self.reader = Some(reader),
                    Err(e) => self.error = Some(e),
                }
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(ORANGE, e);
        }
    }
    fn active(&self, ms: u64) -> String {
        let end = self.cues.partition_point(|c| c.start <= ms);
        self.cues[..end]
            .iter()
            .rev()
            .take_while(|c| ms - c.start <= self.longest)
            .filter(|c| ms < c.end)
            .take(4)
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(super) fn draw(&mut self, ui: &egui::Ui, video: egui::Rect, ms: u64) {
        if let Some(reader) = &mut self.reader {
            let mut sort = false;
            for _ in 0..1024 {
                match reader.rx.try_recv() {
                    Ok(cue) => {
                        sort |= self.cues.last().is_some_and(|c| c.start > cue.start);
                        self.longest = self.longest.max(cue.end - cue.start);
                        self.cues.push(cue);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if let Ok(Some(status)) = reader.child.try_wait() {
                            if !status.success() {
                                self.error = Some(format!("FFmpeg · {status}"));
                            }
                            self.reader = None;
                        }
                        break;
                    }
                }
            }
            if sort {
                self.cues.sort_by_key(|c| c.start);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        if self.cues.is_empty() {
            return;
        }
        let text = self.active(ms);
        if text.is_empty() {
            return;
        }
        let painter = ui.painter_at(video);
        let font = egui::FontId::proportional((video.height() * 0.047).clamp(15., 50.));
        let mut job =
            egui::text::LayoutJob::simple(text, font, Color32::WHITE, video.width() * 0.88);
        job.halign = Align::Center;
        let galley = painter.layout_job(job);
        let bottom = video.bottom() - video.height() * 0.06;
        let pos = egui::pos2(video.center().x, bottom - galley.size().y);
        painter.rect_filled(
            galley
                .rect
                .translate(pos.to_vec2())
                .expand2(egui::vec2(8., 3.)),
            4.,
            Color32::from_black_alpha(185),
        );
        painter.galley(pos, galley, Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decode_switch_and_seek() {
        let tools = ToolPaths::detect();
        if tools.ffprobe.is_none() || tools.ffmpeg.is_none() {
            return;
        }
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/sample.mkv");
        let info = probe::probe(&path, &tools).unwrap();
        let mut subs = Subtitles::new(&info, Lang::Ru);
        assert_eq!(subs.tracks.len(), 2);
        let mut lines = vec![];
        for (index, _) in &subs.tracks {
            let reader = Reader::new(&tools, &path, *index).unwrap();
            let first = reader.rx.recv_timeout(Duration::from_secs(8)).unwrap();
            let start = first.start;
            let end = first.end;
            subs.longest = end - start;
            subs.cues = vec![first];
            assert!(subs.active(end).is_empty());
            assert!(!subs.active(start).is_empty());
            lines.push(subs.active(start));
        }
        assert_ne!(lines[0], lines[1]);
        assert!(lines.join(" ").contains("Привет"));
    }
}
