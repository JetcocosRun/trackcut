use super::*;
use crate::preview::hidden_command;
use rodio::{OutputStream, Sink, Source};
use std::{
    io::Read,
    process::{Child, Stdio},
    sync::atomic::AtomicU64,
    time::Instant,
};
use trackcut_core::preview::VideoDecoder;

// Bounded pipes apply backpressure while paused. A seek drops both readers.
struct Pipe {
    child: DecoderProcess,
    data: Receiver<Vec<u8>>,
}
struct DecoderProcess(Child);
impl Drop for DecoderProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Pipe {
    fn open(
        mut command: std::process::Command,
        block: usize,
        depth: usize,
        partial: bool,
    ) -> Result<Self, String> {
        let mut child = command
            .arg("pipe:1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut out = child.stdout.take().unwrap();
        let (tx, data) = mpsc::sync_channel(depth);
        std::thread::spawn(move || loop {
            let mut buf = vec![0; block];
            let mut read = 0;
            while read < block {
                match out.read(&mut buf[read..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => read += n,
                }
            }
            if read < block {
                if partial && read >= 4 {
                    buf.truncate(read / 4 * 4);
                    let _ = tx.send(buf);
                }
                break;
            }
            if tx.send(buf).is_err() {
                break;
            }
        });
        Ok(Self {
            child: DecoderProcess(child),
            data,
        })
    }
}

// The output callback must never wait for FFmpeg. Silence during buffering
// does not advance the media clock.
struct Pcm {
    pipe: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    offset: usize,
    silent_right: bool,
    samples: Arc<AtomicU64>,
}
impl Iterator for Pcm {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if std::mem::take(&mut self.silent_right) {
            return Some(0);
        }
        if self.offset == self.buf.len() {
            match self.pipe.try_recv() {
                Ok(buf) => {
                    self.buf = buf;
                    self.offset = 0;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.silent_right = true;
                    return Some(0);
                }
                Err(mpsc::TryRecvError::Disconnected) => return None,
            }
        }
        let i = self.offset;
        self.offset += 2;
        self.samples.fetch_add(1, Ordering::Relaxed);
        Some(i16::from_le_bytes([self.buf[i], self.buf[i + 1]]))
    }
}
impl Source for Pcm {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        48000
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}
struct Sound {
    sink: Sink,
    _stream: OutputStream,
    process: DecoderProcess,
    samples: Arc<AtomicU64>,
}
impl Sound {
    fn new(command: std::process::Command) -> Result<Self, String> {
        let (stream, handle) = OutputStream::try_default().map_err(|e| e.to_string())?;
        let sink = Sink::try_new(&handle).map_err(|e| e.to_string())?;
        sink.pause();
        let Pipe {
            child: process,
            data: rx,
        } = Pipe::open(command, 3840, 25, true)?;
        let samples = Arc::new(AtomicU64::new(0));

        sink.append(Pcm {
            pipe: rx,
            buf: vec![],
            offset: 0,
            silent_right: false,
            samples: samples.clone(),
        });
        Ok(Self {
            sink,
            _stream: stream,
            process,
            samples,
        })
    }
}

pub(super) struct Player {
    path: PathBuf,
    tools: ToolPaths,
    video: usize,
    decoder: VideoDecoder,
    size: [usize; 2],
    fps: f64,
    subtitles: subtitles::Subtitles,
    tracks: Vec<(Option<usize>, String)>,
    selected: usize,
    duration: Option<u64>,
    position: u64,
    base: u64,
    frame: u64,
    playing: bool,
    ended: bool,
    volume: f32,
    picture: Option<egui::TextureHandle>,
    frames: Option<Pipe>,
    sound: Option<Sound>,
    clock: Option<(Instant, u64)>,
    error: String,
    seek: Option<u64>,
    fullscreen: bool,
}

impl Player {
    pub(super) fn new(
        info: &MediaInfo,
        tools: &ToolPaths,
        accel: config::Acceleration,
        lang: Lang,
    ) -> Self {
        let v = info
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Video && s.ff_index.is_some())
            .unwrap();
        let (w, h) = v.resolution.unwrap_or((1280, 720));
        let scale = (1280. / w.max(1) as f64)
            .min(720. / h.max(1) as f64)
            .min(1.);
        let size = [w, h].map(|x| ((x as f64 * scale).round() as usize).max(2));
        let mut tracks = vec![(None, tr(lang, "Без звука").to_string())];
        let mut selected = 0;
        for (uid, s) in info.streams.iter().enumerate() {
            if s.kind == StreamKind::Audio && s.ff_index.is_some() {
                if selected == 0 || s.default {
                    selected = tracks.len();
                }
                tracks.push((
                    s.ff_index,
                    format!(
                        "#{}  {}  {}  {}",
                        uid + 1,
                        stream_language(lang, s),
                        truncate_chars(&stream_name(lang, s), 32),
                        s.codec_display()
                    ),
                ));
            }
        }
        let mut p = Self {
            path: info.path.clone(),
            tools: tools.clone(),
            video: v.ff_index.unwrap(),
            decoder: accel.decoder(v.resolution, true),
            size,
            fps: v
                .fps
                .filter(|v| v.is_finite() && *v > 0.)
                .unwrap_or(25.)
                .clamp(1., 60.),
            subtitles: subtitles::Subtitles::new(info, lang),
            tracks,
            selected,
            duration: info.duration_ms.filter(|&v| v > 0),
            position: 0,
            base: 0,
            frame: 0,
            playing: true,
            ended: false,
            volume: 0.8,
            picture: None,
            frames: None,
            sound: None,
            clock: None,
            error: String::new(),
            seek: None,
            fullscreen: false,
        };
        p.restart(0);
        p
    }

    fn command(
        &self,
        index: usize,
        decoder: VideoDecoder,
    ) -> Result<std::process::Command, String> {
        let mut cmd = hidden_command(self.tools.ffmpeg().map_err(|e| e.to_string())?);
        cmd.args(["-nostdin", "-v", "error"])
            .args(decoder.input_args())
            .arg("-ss")
            .arg(format!("{:.3}", self.base as f64 / 1000.))
            .arg("-i")
            .arg(&self.path)
            .arg("-map")
            .arg(format!("0:{index}"))
            .args(["-sn", "-dn"]);
        Ok(cmd)
    }
    fn video_pipe(&self) -> Result<Pipe, String> {
        let [w, h] = self.size;
        let mut cmd = self.command(self.video, self.decoder)?;
        cmd.args([
            "-an",
            "-vf",
            &format!("fps=fps={:.6}:start_time=0,scale={w}:{h}", self.fps),
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
        ]);
        Pipe::open(cmd, w * h * 4, 4, false)
    }
    fn audio_command(&self, index: usize) -> Result<std::process::Command, String> {
        let mut cmd = self.command(index, VideoDecoder::Cpu)?;
        cmd.args([
            "-vn",
            "-af",
            "aresample=async=1:first_pts=0",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-f",
            "s16le",
        ]);
        Ok(cmd)
    }
    fn restart(&mut self, ms: u64) {
        self.frames = None;
        self.sound = None;
        self.clock = None;
        self.error.clear();
        self.ended = false;
        self.frame = 0;
        self.position = ms.min(
            self.duration
                .unwrap_or(u64::MAX)
                .saturating_sub((1000. / self.fps).ceil() as u64),
        );
        self.base = self.position;
        match self.video_pipe() {
            Ok(pipe) => self.frames = Some(pipe),
            Err(e) => {
                self.error = e;
                self.playing = false;
                return;
            }
        }
        if let Some(index) = self.tracks[self.selected].0 {
            match self.audio_command(index).and_then(Sound::new) {
                Ok(sound) => self.sound = Some(sound),
                Err(e) => {
                    self.error = e;
                    self.selected = 0;
                }
            }
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        if self.frames.is_none() {
            return;
        }
        if let Some(sound) = &mut self.sound {
            sound.sink.set_volume(self.volume);
            if self.playing && self.frame > 0 {
                sound.sink.play()
            } else {
                sound.sink.pause()
            }
            if sound.sink.empty() {
                if let Ok(Some(status)) = sound.process.0.try_wait() {
                    if !status.success() {
                        self.error = format!("FFmpeg (audio) · {status}");
                    }
                    self.sound = None;
                }
            } else {
                self.position = self.base + sound.samples.load(Ordering::Relaxed) / 96;
            }
        }
        if !self.playing {
            self.clock = None;
            if self.frame > 0 {
                return;
            }
        }
        if self.playing && self.frame > 0 && self.sound.is_none() {
            let (start, pos) = *self.clock.get_or_insert((Instant::now(), self.position));
            self.position = pos + start.elapsed().as_millis() as u64;
        }
        let target = ((self.position - self.base) as f64 * self.fps / 1000.) as u64;
        let mut newest = None;
        while self.frame <= target {
            let pipe = self.frames.as_mut().unwrap();
            match pipe.data.try_recv() {
                Ok(buf) => {
                    newest = Some(buf);
                    self.frame += 1;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.frame == 0 && matches!(self.decoder, VideoDecoder::D3d11va) {
                        self.decoder = VideoDecoder::Cpu;
                        self.restart(self.base);
                        return;
                    }
                    let Ok(Some(status)) = pipe.child.0.try_wait() else {
                        break;
                    };
                    if !status.success() || self.frame == 0 {
                        self.error = format!("FFmpeg (video) · {status}");
                    }
                    self.frames = None;
                    self.sound = None;
                    self.playing = false;
                    self.ended = true;
                    break;
                }
            }
        }
        if let Some(buf) = newest {
            let img = egui::ColorImage::from_rgba_unmultiplied(self.size, &buf);
            if let Some(tex) = &mut self.picture {
                tex.set(img, egui::TextureOptions::LINEAR);
            } else {
                self.picture = Some(ctx.load_texture("player", img, egui::TextureOptions::LINEAR));
            }
        }
        if self.playing || self.frame == 0 {
            ctx.request_repaint_after(Duration::from_millis(10));
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, lang: Lang) -> bool {
        self.tick(ctx);
        let key = |k| ctx.input(|i| i.key_pressed(k));
        let mut close = false;
        let mut toggle = key(egui::Key::Space);
        let mut full = key(egui::Key::F11);
        if key(egui::Key::Escape) {
            if self.fullscreen {
                full = true;
            } else {
                close = true;
            }
        }
        let mut back = key(egui::Key::ArrowLeft);
        let mut ahead = key(egui::Key::ArrowRight);
        let mut jump = None;
        let previous = self.selected;
        egui::TopBottomPanel::top("player_title").show(ctx, |ui| {
            ui.horizontal(|ui| {
                close |= ui.button(tr(lang, "Закрыть")).clicked();
                full |= ui.button("⛶  F11").clicked();
                ui.add(
                    egui::Label::new(self.path.file_name().unwrap_or_default().to_string_lossy())
                        .truncate(),
                );
            });
        });
        egui::TopBottomPanel::bottom("player_controls").show(ctx, |ui| {
            ui.add_space(6.);
            if !self.error.is_empty() {
                ui.colored_label(RED, &self.error);
            }
            if let Some(duration) = self.duration {
                let mut pos = self.seek.unwrap_or(self.position).min(duration);
                ui.spacing_mut().slider_width = (ui.available_width() - 6.).max(100.);
                let r = ui.add(egui::Slider::new(&mut pos, 0..=duration).show_value(false));
                if r.changed() {
                    self.seek = Some(pos);
                }
                if !r.dragged() {
                    jump = self.seek.take();
                }
            }
            ui.horizontal_wrapped(|ui| {
                toggle |= ui
                    .button(tr(
                        lang,
                        if self.playing {
                            "Пауза"
                        } else {
                            "Воспроизвести"
                        },
                    ))
                    .clicked();
                back |= ui.button("−10 s").clicked();
                ahead |= ui.button("+10 s").clicked();
                ui.label(format!(
                    "{} / {}",
                    format_duration(self.seek.unwrap_or(self.position)),
                    self.duration
                        .map(format_duration)
                        .unwrap_or_else(|| "—".into())
                ));
                ui.label(tr(lang, "Громкость"));
                ui.spacing_mut().slider_width = 85.;
                ui.add(
                    egui::Slider::new(&mut self.volume, 0.0..=1.0)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.)),
                );
                egui::ComboBox::from_id_salt("player_audio")
                    .width(260.)
                    .selected_text(&self.tracks[self.selected].1)
                    .show_ui(ui, |ui| {
                        for (i, (_, label)) in self.tracks.iter().enumerate() {
                            ui.selectable_value(&mut self.selected, i, label);
                        }
                    });
                self.subtitles.controls(ui, lang, &self.tools, &self.path);
            });
            ui.add_space(6.);
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                if let Some(tex) = &self.picture {
                    let size = tex.size_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    ui.painter().image(
                        tex.id(),
                        egui::Rect::from_center_size(rect.center(), size * scale),
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                        Color32::WHITE,
                    );
                    self.subtitles.draw(
                        ui,
                        egui::Rect::from_center_size(rect.center(), size * scale),
                        self.position,
                    );
                }
                if self.frame == 0 && self.frames.is_some() {
                    ui.put(
                        egui::Rect::from_center_size(rect.center(), egui::vec2(36., 36.)),
                        egui::Spinner::new(),
                    );
                }
                full |= ui
                    .allocate_rect(rect, egui::Sense::click())
                    .double_clicked();
            });
        if full || (close && self.fullscreen) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        if close {
            return false;
        }
        if toggle {
            self.playing = !self.playing;
            if self.ended || self.frames.is_none() {
                jump = Some(0);
            }
        }
        if back {
            jump = Some(self.position.saturating_sub(10000));
        }
        if ahead {
            jump = Some(self.position.saturating_add(10000));
        }
        if previous != self.selected || jump.is_some() {
            self.restart(jump.unwrap_or(self.position));
        }
        if toggle || self.frames.is_some() && (self.playing || self.frame == 0) {
            ctx.request_repaint_after(Duration::from_millis(10));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buffering_keeps_stereo_aligned_and_clock_still() {
        let (tx, pipe) = mpsc::channel();
        let samples = Arc::new(AtomicU64::new(0));
        let mut source = Pcm {
            pipe,
            buf: Vec::new(),
            offset: 0,
            silent_right: false,
            samples: samples.clone(),
        };
        assert_eq!(source.next(), Some(0));
        tx.send(vec![1, 0, 2, 0]).unwrap();
        drop(tx);
        assert_eq!(source.next(), Some(0));
        assert_eq!(samples.load(Ordering::Relaxed), 0);
        assert_eq!(source.collect::<Vec<_>>(), [1, 2]);
        assert_eq!(samples.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn seek_and_decode_both_dubs() {
        let mut tools = ToolPaths::detect();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        if tools.ffmpeg.is_none() && root.join("tools/ffmpeg/bin/ffmpeg.exe").exists() {
            tools.ffmpeg = Some(root.join("tools/ffmpeg/bin/ffmpeg.exe"));
            tools.ffprobe = Some(root.join("tools/ffmpeg/bin/ffprobe.exe"));
        }
        if tools.ffmpeg.is_none() || tools.ffprobe.is_none() {
            return;
        }
        let mut info = probe::probe(&root.join("demo/sample.mkv"), &tools).unwrap();
        let streams = std::mem::take(&mut info.streams);
        info.streams = streams
            .iter()
            .filter(|s| s.kind == StreamKind::Video)
            .cloned()
            .collect();
        let mut player = Player::new(&info, &tools, config::Acceleration::Cpu, Lang::Ru);
        player.playing = false;
        player.restart(3000);
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(8);
        while player.frame == 0 {
            let _ = ctx.run(Default::default(), |ctx| {
                assert!(player.show(ctx, Lang::Ru));
            });
            assert!(player.error.is_empty(), "{}", player.error);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(player.position, 3000);
        assert_eq!(player.frame, 1);
        let mut frequencies = vec![];
        for s in streams.iter().filter(|s| s.kind == StreamKind::Audio) {
            let cmd = player.audio_command(s.ff_index.unwrap()).unwrap();
            let pipe = Pipe::open(cmd, 192000, 1, true).unwrap();
            let bytes = pipe.data.recv_timeout(Duration::from_secs(8)).unwrap();
            let samples: Vec<_> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect();
            frequencies.push(samples.windows(2).filter(|v| v[0] < 0 && v[1] >= 0).count());
        }
        frequencies.sort();
        assert_eq!(frequencies.len(), 2);
        assert!(
            (430..450).contains(&frequencies[0]) && (650..670).contains(&frequencies[1]),
            "{frequencies:?}"
        );
    }
}
