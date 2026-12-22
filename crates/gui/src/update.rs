//! Обновления Windows. Доверяем только закреплённому репозиторию и точно
//! совпадающему имени пакета. Весь сетевой и дисковый ввод-вывод — вне UI.
use crate::{
    config,
    i18n::{tr, Lang},
};
use eframe::egui;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};
use tempfile::TempDir;

const API: &str = "https://api.github.com/repos/JetcocosRun/trackcut/releases/latest";
const RELEASES: &str = "https://github.com/JetcocosRun/trackcut/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone, Debug)]
struct Package {
    version: Version,
    name: String,
    size: u64,
    hash: String,
}

#[derive(Debug)]
enum Failure {
    Network,
    Missing,
    Integrity,
    Local,
}

impl From<io::Error> for Failure {
    fn from(err: io::Error) -> Self {
        tracing::warn!("update: {err}");
        Self::Local
    }
}

type Result<T> = std::result::Result<T, Failure>;

fn select(
    release: Release,
    current: &Version,
    portable: bool,
    lite: bool,
) -> Result<Option<Package>> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = release.tag_name.strip_prefix('v').ok_or(Failure::Missing)?;
    let version = Version::parse(tag).map_err(|_| Failure::Missing)?;
    if !version.pre.is_empty() || !version.build.is_empty() || &version <= current {
        return Ok(None);
    }
    let edition = if lite { "-lite" } else { "" };
    let suffix = if portable {
        "portable.zip"
    } else {
        "setup.exe"
    };
    let name = format!("TrackCut-{version}{edition}-{suffix}");
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .ok_or(Failure::Missing)?;
    let hash = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(Failure::Integrity)?
        .to_ascii_lowercase();
    if !(1..=512 * 1024 * 1024).contains(&asset.size) {
        return Err(Failure::Integrity);
    }
    Ok(Some(Package {
        version,
        name,
        size: asset.size,
        hash,
    }))
}

fn system(program: &str) -> Result<Command> {
    let root = std::env::var_os("SystemRoot").ok_or(Failure::Local)?;
    let directory = PathBuf::from(root).join("System32");
    let mut cmd = Command::new(directory.join(program));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.current_dir(directory);
    Ok(cmd)
}

fn curl() -> Result<Command> {
    let mut cmd = system("curl.exe")?;
    cmd.args([
        "-q",
        "--silent",
        "--show-error",
        "--fail",
        "--proto",
        "=https",
        "--connect-timeout",
        "10",
        "--user-agent",
        concat!("TrackCut/", env!("CARGO_PKG_VERSION")),
    ]);
    Ok(cmd)
}

fn check() -> Result<Option<Package>> {
    let out = curl()?
        .args(["--max-time", "20", "--max-filesize", "2097152", API])
        .output()?;
    if !out.status.success() {
        return Err(Failure::Network);
    }
    let release = serde_json::from_slice(&out.stdout).map_err(|_| Failure::Network)?;
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or(Failure::Local)?;
    let lite = match fs::read_to_string(dir.join("edition.txt"))
        .as_deref()
        .map(str::trim)
    {
        Ok("lite") => true,
        Ok("full") => false,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            dir.join("tools/ffmpeg/bin/avcodec-63.dll").is_file()
        }
        _ => return Err(Failure::Local),
    };
    select(
        release,
        &Version::parse(CURRENT).unwrap(),
        config::portable(),
        lite,
    )
}

fn verify(path: &Path, pkg: &Package) -> Result<()> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    if file.metadata()?.len() != pkg.size
        || io::copy(&mut file, &mut hasher)? != pkg.size
        || format!("{:x}", hasher.finalize()) != pkg.hash
    {
        return Err(Failure::Integrity);
    }
    Ok(())
}

fn download(pkg: Package) -> Result<State> {
    let dir = tempfile::Builder::new().prefix("TrackCut-").tempdir()?;
    let file = dir.path().join(&pkg.name);
    let url = format!("{RELEASES}/download/v{}/{}", pkg.version, pkg.name);
    let status = curl()?
        .args([
            "--location",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--max-time",
            "900",
            "--max-filesize",
            &pkg.size.to_string(),
            "--output",
        ])
        .arg(&file)
        .arg(url)
        .status()?;
    if !status.success() {
        return Err(Failure::Network);
    }
    verify(&file, &pkg)?;
    Ok(State::Ready(pkg, dir))
}

fn launch(pkg: &Package, dir: &TempDir) -> Result<()> {
    let exe = std::env::current_exe()?;
    let app = exe.parent().ok_or(Failure::Local)?;
    system(r"WindowsPowerShell\v1.0\powershell.exe")?
        .env("TC_DIR", app)
        .env("TC_PACKAGE", dir.path().join(&pkg.name))
        .env("TC_SHA256", &pkg.hash)
        .env("TC_PARENT", std::process::id().to_string())
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("install-update.ps1"),
        ])
        .spawn()?;
    Ok(())
}

enum State {
    Idle,
    Checking,
    Current,
    Available(Package),
    Downloading,
    Ready(Package, TempDir),
    Failed(Failure),
}

pub struct Updater {
    silent: bool,
    state: State,
    rx: Option<mpsc::Receiver<Result<State>>>,
}

impl Updater {
    pub fn new(auto: bool) -> Self {
        let mut this = Self {
            state: State::Idle,
            rx: None,
            silent: auto,
        };
        if auto && cfg!(windows) {
            this.check()
        }
        this
    }
    fn run(&mut self, state: State, task: impl FnOnce() -> Result<State> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.state = state;
        std::thread::spawn(move || {
            let _ = tx.send(task());
        });
    }
    fn check(&mut self) {
        self.run(State::Checking, || {
            Ok(check()?.map_or(State::Current, State::Available))
        });
    }
    pub fn settings(&mut self, ui: &mut egui::Ui, lang: Lang, auto: &mut bool) {
        ui.checkbox(auto, tr(lang, "Проверять обновления при запуске"));
        if ui
            .add_enabled(
                self.rx.is_none() && !matches!(self.state, State::Ready(..)),
                egui::Button::new(tr(lang, "Проверить обновления")),
            )
            .clicked()
        {
            self.silent = false;
            self.check()
        }
    }
    pub fn show(&mut self, ctx: &egui::Context, lang: Lang, busy: bool) -> bool {
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(value) => {
                    self.state = value.unwrap_or_else(State::Failed);
                    self.rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.state = State::Failed(Failure::Local);
                    self.rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(300))
                }
            }
        }
        if self.silent {
            if !matches!(self.state, State::Available(_)) {
                return false;
            }
            self.silent = false;
        }
        if matches!(self.state, State::Idle) {
            return false;
        }
        let mut close = false;
        egui::TopBottomPanel::top("updates").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("TrackCut {CURRENT}"));
                match &self.state {
                    State::Idle => {}
                    State::Checking | State::Downloading => {
                        ui.spinner();
                        ui.label(tr(
                            lang,
                            if matches!(self.state, State::Checking) {
                                "Проверка обновлений…"
                            } else {
                                "Загрузка и проверка обновления…"
                            },
                        ));
                    }
                    State::Available(pkg) => {
                        ui.hyperlink_to(
                            format!("v{}", pkg.version),
                            format!("{RELEASES}/tag/v{}", pkg.version),
                        );
                        if ui
                            .button(format!(
                                "{} ({:.1} MiB)",
                                tr(lang, "Скачать обновление"),
                                pkg.size as f64 / 1048576.
                            ))
                            .clicked()
                        {
                            let pkg = pkg.clone();
                            self.run(State::Downloading, move || download(pkg));
                        }
                    }
                    State::Ready(pkg, _) => {
                        ui.label(format!("v{}", pkg.version));
                        ui.label(tr(lang, "Сохраните проект перед перезапуском."));
                        if ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(tr(lang, "Установить и перезапустить")),
                            )
                            .clicked()
                        {
                            if let State::Ready(pkg, dir) =
                                std::mem::replace(&mut self.state, State::Idle)
                            {
                                match launch(&pkg, &dir) {
                                    Ok(()) => {
                                        let _ = dir.keep();
                                        close = true;
                                    }
                                    Err(e) => self.state = State::Failed(e),
                                }
                            }
                        }
                    }
                    State::Current => {
                        ui.label(tr(lang, "Установлена последняя версия"));
                    }
                    State::Failed(e) => {
                        ui.label(tr(
                            lang,
                            match e {
                                Failure::Missing => "Нет пакета для этой редакции",
                                Failure::Network => "GitHub недоступен",
                                Failure::Integrity => "Ошибка проверки SHA-256",
                                Failure::Local => "Ошибка обновления",
                            },
                        ));
                        ui.hyperlink_to("GitHub", RELEASES);
                    }
                }
                if self.rx.is_none() && ui.small_button("×").clicked() {
                    self.state = State::Idle;
                }
            });
        });
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        Release {
            tag_name: "v0.1.10".into(),
            draft: false,
            prerelease: false,
            assets: [
                "portable.zip",
                "setup.exe",
                "lite-portable.zip",
                "lite-setup.exe",
            ]
            .into_iter()
            .map(|suffix| Asset {
                name: format!("TrackCut-0.1.10-{suffix}"),
                size: 3,
                digest: Some(format!("sha256:{:x}", Sha256::digest(b"abc"))),
            })
            .collect(),
        }
    }

    #[test]
    fn matches_only_the_current_edition_and_install_type() {
        for (portable, lite, suffix) in [
            (true, false, "portable.zip"),
            (true, true, "lite-portable.zip"),
            (false, true, "lite-setup.exe"),
            (false, false, "setup.exe"),
        ] {
            let pkg = select(release(), &Version::new(0, 1, 9), portable, lite)
                .unwrap()
                .unwrap();
            assert_eq!(pkg.name, format!("TrackCut-0.1.10-{suffix}"));
        }
        let mut r = release();
        r.assets.truncate(2);
        assert!(matches!(
            select(r, &Version::new(0, 1, 1), true, true),
            Err(Failure::Missing)
        ));
    }

    #[test]
    fn skips_downgrades_drafts_and_prereleases() {
        for patch in [10, 11] {
            assert!(select(release(), &Version::new(0, 1, patch), true, false)
                .unwrap()
                .is_none());
        }
        for n in 0..3 {
            let mut r = release();
            match n {
                0 => r.draft = true,
                1 => r.prerelease = true,
                _ => r.tag_name.push_str("-rc1"),
            }
            assert!(select(r, &Version::new(0, 1, 1), true, false)
                .unwrap()
                .is_none());
        }
        let mut r = release();
        r.tag_name = "v../../bad".into();
        assert!(select(r, &Version::new(0, 1, 1), true, false).is_err());
    }

    #[test]
    fn rejects_missing_hash_wrong_size_and_corruption() {
        let current = Version::new(0, 1, 1);
        let mut r = release();
        r.assets[0].digest = None;
        assert!(matches!(
            select(r, &current, true, false),
            Err(Failure::Integrity)
        ));
        let pkg = select(release(), &current, true, false).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test");
        for bad in ["ab", "abd"] {
            fs::write(&file, bad).unwrap();
            assert!(matches!(verify(&file, &pkg), Err(Failure::Integrity)));
        }
        fs::write(&file, b"abc").unwrap();
        verify(&file, &pkg).unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the public GitHub API and downloads the v0.1.1 checksums"]
    fn github_smoke_test() {
        check().unwrap();
        let pkg = Package {
            version: Version::new(0, 1, 1),
            name: "SHA256SUMS.txt".into(),
            size: 187,
            hash: "07828df6be771df8c136f1470b806c98a42d7d677267ffd6131885ee2d84280d".into(),
        };
        assert!(matches!(download(pkg), Ok(State::Ready(..))));
    }
}
