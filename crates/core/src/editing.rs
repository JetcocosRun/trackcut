//! Non-destructive output metadata. Temporary inputs live until the mux finishes.
use crate::error::Result;
use crate::{model::Chapter, Error, MediaInfo, MuxPlan};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::OsString, io::Write, sync::Arc};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackEdit {
    pub title: Option<String>,
    pub language: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Edits {
    pub title: Option<String>,
    pub tracks: BTreeMap<usize, TrackEdit>,
    pub tags: Option<Vec<(String, String)>>,
    pub chapters: Option<Vec<Chapter>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Sidecars(Vec<Arc<tempfile::TempPath>>);
impl Sidecars {
    fn write(&mut self, text: &str) -> Result<OsString> {
        let mut f = tempfile::NamedTempFile::new()?;
        f.write_all(text.as_bytes())?;
        let path = f.path().as_os_str().to_owned();
        self.0.push(Arc::new(f.into_temp_path()));
        Ok(path)
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
pub fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}
pub fn chapters_xml(list: &[Chapter], duration: Option<u64>) -> Result<String> {
    let mut xml =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Chapters><EditionEntry>\n");
    for (i, c) in list.iter().enumerate() {
        if duration.is_some_and(|d| d > 0 && c.start_ms >= d)
            || (i > 0 && c.start_ms <= list[i - 1].start_ms)
        {
            return Err(Error::InvalidPlan(format!(
                "Глава {}: время должно возрастать и быть меньше длительности видео",
                i + 1
            )));
        }
        xml.push_str(&format!("<ChapterAtom><ChapterTimeStart>{}</ChapterTimeStart><ChapterDisplay><ChapterString>{}</ChapterString><ChapterLanguage>und</ChapterLanguage></ChapterDisplay></ChapterAtom>\n",timestamp(c.start_ms),escape(c.title.as_deref().unwrap_or_default())));
    }
    xml.push_str("</EditionEntry></Chapters>");
    Ok(xml)
}
impl Edits {
    pub(crate) fn validate(&self, info: &MediaInfo) -> Result<()> {
        if let Some(chapters) = &self.chapters {
            chapters_xml(chapters, info.duration_ms)?;
        }
        for (&uid, edit) in &self.tracks {
            if uid >= info.streams.len()
                || edit
                    .language
                    .as_ref()
                    .is_some_and(|s| s.len() != 3 || !s.bytes().all(|b| b.is_ascii_alphabetic()))
            {
                return Err(Error::InvalidPlan(format!(
                    "Дорожка {}: нужен трёхбуквенный код языка (rus, eng, und)",
                    uid.saturating_add(1)
                )));
            }
        }
        if let Some(tags) = &self.tags {
            let mut keys = std::collections::HashSet::new();
            for (key, _) in tags {
                if key.trim().is_empty()
                    || key.contains(['=', '\n', '\r', '\0'])
                    || key.eq_ignore_ascii_case("title")
                    || !keys.insert(key.to_lowercase())
                {
                    return Err(Error::InvalidPlan(format!("Проверьте имя тега: {key}")));
                }
            }
        }
        Ok(())
    }
    pub(crate) fn mkv(
        &self,
        info: &MediaInfo,
        plan: &MuxPlan,
        files: &mut Sidecars,
        args: &mut Vec<OsString>,
    ) -> Result<()> {
        if plan.keep_chapters {
            if let Some(list) = self.chapters.as_ref().filter(|l| !l.is_empty()) {
                args.extend([
                    "--chapters".into(),
                    files.write(&chapters_xml(list, info.duration_ms)?)?,
                ]);
            }
        }
        if let Some(title) = &self.title {
            args.extend(["--title".into(), title.into()]);
        }
        if let Some(tags) = &self.tags {
            if plan.keep_tags {
                args.push("--no-global-tags".into());
            }
            if !tags.is_empty() {
                let mut xml = String::from("<Tags><Tag><Targets/>");
                for (k, v) in tags {
                    xml.push_str(&format!(
                        "<Simple><Name>{}</Name><String>{}</String></Simple>",
                        escape(k),
                        escape(v)
                    ));
                }
                xml.push_str("</Tag></Tags>");
                args.extend(["--global-tags".into(), files.write(&xml)?]);
            }
        }
        for (&uid, edit) in &self.tracks {
            if !plan.is_kept(uid) {
                continue;
            }
            if let Some(id) = info.streams[uid].mkv_id {
                for (flag, value) in [
                    ("--track-name", &edit.title),
                    ("--language", &edit.language),
                ] {
                    if let Some(v) = value {
                        args.extend([flag.into(), format!("{id}:{v}").into()]);
                    }
                }
            }
        }
        Ok(())
    }
    pub(crate) fn ffmpeg(
        &self,
        info: &MediaInfo,
        plan: &MuxPlan,
        files: &mut Sidecars,
        args: &mut Vec<OsString>,
        index: usize,
    ) -> Result<Option<i64>> {
        let mut mapping = None;
        if let Some(list) = &self.chapters {
            mapping = Some(-1);
            if plan.keep_chapters && !list.is_empty() {
                let mut text = String::from(";FFMETADATA1\n");
                for (i, c) in list.iter().enumerate() {
                    let end = list
                        .get(i + 1)
                        .map(|c| c.start_ms)
                        .or(info.duration_ms)
                        .unwrap_or(c.start_ms.saturating_add(1));
                    let name = c
                        .title
                        .as_deref()
                        .unwrap_or_default()
                        .replace('\\', "\\\\")
                        .replace('=', "\\=")
                        .replace(';', "\\;")
                        .replace('#', "\\#")
                        .replace(['\r', '\n'], " ");
                    text.push_str(&format!(
                        "[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={end}\ntitle={name}\n",
                        c.start_ms
                    ));
                }
                args.extend([
                    "-f".into(),
                    "ffmetadata".into(),
                    "-i".into(),
                    files.write(&text)?,
                ]);
                mapping = Some(index as i64);
            }
        }
        if let Some(title) = &self.title {
            args.extend(["-metadata".into(), format!("title={title}").into()]);
        }
        if let Some(tags) = &self.tags {
            for key in info.tags.keys() {
                if !key.eq_ignore_ascii_case("title")
                    && !tags.iter().any(|(k, _)| k.eq_ignore_ascii_case(key))
                {
                    args.extend(["-metadata".into(), format!("{key}=").into()]);
                }
            }
            for (k, v) in tags {
                args.extend(["-metadata".into(), format!("{k}={v}").into()]);
            }
        }
        for (idx, track) in plan.keep.iter().enumerate() {
            if let Some(edit) = self.tracks.get(&track.uid) {
                for (key, value) in [("title", &edit.title), ("language", &edit.language)] {
                    if let Some(v) = value {
                        args.extend([
                            format!("-metadata:s:{idx}").into(),
                            format!("{key}={v}").into(),
                        ]);
                        if key == "title" && plan.container.is_mp4_family() {
                            args.extend([
                                format!("-metadata:s:{idx}").into(),
                                format!("handler_name={v}").into(),
                            ]);
                        }
                    }
                }
            }
        }
        Ok(mapping)
    }
}
