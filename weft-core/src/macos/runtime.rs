//! Runtime Darling, version épinglée et vérifiée sha256.
//!
//! Darling tourne en mode « rootless » (user namespaces) depuis le dossier
//! de l'utilisateur : ni root, ni binaire setuid. Ce mode n'existe pas dans
//! la version stable v0.1.20260608, d'où une nightly épinglée.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::MacosRoot;

/// Monter de version = changer cette constante ET les deux sommes.
pub const PINNED_DARLING: &str = "20261229-cca9d807b4";

/// (suffixe de l'archive, sha256). Les deux viennent du même build.
const ARCHIVES: [(&str, &str); 2] = [
    (
        "macho",
        "4ef13a7d0c610100b8236fbc8121c32bbc692256d097f4dc7d6b335d5dce37b5",
    ),
    (
        "host-x86_64",
        "51a9d7b02e93b99e531a00f3d54b5190f16e45c66cb2c3e94c7849bd9f77485e",
    ),
];

/// Darling ne conserve ses nightlies que quelques jours : une copie du build
/// épinglé doit être attachée à une release Weft portant ce tag. Elle est
/// essayée en premier, le serveur de Darling ensuite.
const MIRROR_URL: &str = "https://github.com/PhilibertG/Weft/releases/download";
const NIGHTLY_URL: &str =
    "https://objectstorage.eu-frankfurt-1.oraclecloud.com/n/frkl6trjljgg/b/darlinghq/o";

pub struct Runtime {
    root: MacosRoot,
}

impl Runtime {
    pub fn new(root: MacosRoot) -> Self {
        Self { root }
    }

    fn dir(&self) -> PathBuf {
        self.root.runtimes_dir().join("darling").join(PINNED_DARLING)
    }

    /// Lanceur `darling` épinglé.
    pub fn darling(&self) -> PathBuf {
        self.dir().join("bin/darling")
    }

    pub fn ready(&self) -> bool {
        self.darling().is_file()
    }

    /// Télécharge, vérifie et installe la version épinglée.
    pub fn fetch(&self, mut progress: impl FnMut(&str)) -> io::Result<()> {
        if self.ready() {
            return Ok(());
        }
        if std::env::consts::ARCH != "x86_64" {
            return Err(io::Error::other(
                "les applications macOS ne sont prises en charge que sur PC x86-64",
            ));
        }
        // Sous la même racine que la destination : le rename final est
        // atomique, un runtime à moitié extrait n'est jamais « prêt ».
        let tmp = self.root.path().join("tmp/fetch");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("darling"))?;
        let result = self.fetch_in(&tmp, &mut progress);
        let _ = std::fs::remove_dir_all(&tmp);
        result
    }

    fn fetch_in(&self, tmp: &Path, progress: &mut impl FnMut(&str)) -> io::Result<()> {
        progress("Téléchargement de l'environnement macOS (~350 Mo, une seule fois)…");
        for (suffix, sha256) in ARCHIVES {
            let archive = tmp.join(format!("{suffix}.tar.xz"));
            if !urls(suffix).iter().any(|url| download(url, &archive)) {
                return Err(io::Error::other(
                    "téléchargement de l'environnement macOS impossible",
                ));
            }
            if sha256_of(&archive)? != sha256 {
                return Err(io::Error::other(
                    "l'environnement macOS téléchargé est corrompu",
                ));
            }
            progress("Extraction de l'environnement macOS (~2 Go)…");
            let out = Command::new("tar")
                .arg("-xJf")
                .arg(&archive)
                .arg("-C")
                .arg(tmp.join("darling"))
                // Les archives contiennent ./opt/darling/…
                .arg("--strip-components=3")
                .output()?;
            if !out.status.success() {
                return Err(io::Error::other(format!(
                    "extraction impossible : {}",
                    String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("?")
                )));
            }
            std::fs::remove_file(&archive)?;
        }
        if !tmp.join("darling/bin/darling").is_file() {
            return Err(io::Error::other("archive Darling inattendue"));
        }
        std::fs::create_dir_all(self.dir().parent().unwrap())?;
        std::fs::rename(tmp.join("darling"), self.dir())?;
        progress("Environnement macOS prêt.");
        Ok(())
    }

    /// Arrête l'environnement d'une app. Best-effort : souvent déjà arrêté.
    pub fn shutdown(&self, prefix: &Path) {
        if !self.ready() || !prefix.is_dir() {
            return;
        }
        let _ = Command::new("timeout")
            .arg("20")
            .arg(self.darling())
            .arg("shutdown")
            .envs(env(prefix))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Environnement commun à tous les appels de Darling.
pub fn env(prefix: &Path) -> [(&'static str, PathBuf); 2] {
    [
        ("DPREFIX", prefix.to_owned()),
        ("DARLING_ROOTLESS", PathBuf::from("1")),
    ]
}

fn urls(suffix: &str) -> [String; 2] {
    let file = format!("darling-{PINNED_DARLING}-{suffix}.tar.xz");
    let date = PINNED_DARLING.split('-').next().unwrap_or_default();
    [
        format!("{MIRROR_URL}/darling-{PINNED_DARLING}/{file}"),
        format!("{NIGHTLY_URL}/nightly%2F{date}%2F{file}"),
    ]
}

fn download(url: &str, dest: &Path) -> bool {
    Command::new("curl")
        .args(["-L", "--fail", "--silent", "--show-error", "-o"])
        .arg(dest)
        .arg(url)
        .status()
        .is_ok_and(|s| s.success())
}

fn sha256_of(file: &Path) -> io::Result<String> {
    let out = Command::new("sha256sum").arg(file).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.split_whitespace().next().unwrap_or_default().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_point_to_the_pinned_build() {
        let [mirror, nightly] = urls("macho");
        assert!(mirror.ends_with(&format!(
            "/darling-{PINNED_DARLING}/darling-{PINNED_DARLING}-macho.tar.xz"
        )));
        assert!(nightly.contains("nightly%2F20261229%2Fdarling-20261229-"));
    }

    #[test]
    fn ready_only_with_the_pinned_launcher() {
        let root = MacosRoot::at(
            std::env::temp_dir().join(format!("weft-mac-rt-{}", std::process::id())),
        );
        let rt = Runtime::new(root.clone());
        assert!(!rt.ready());
        std::fs::create_dir_all(rt.darling().parent().unwrap()).unwrap();
        std::fs::write(rt.darling(), "stub").unwrap();
        assert!(rt.ready());
        let _ = std::fs::remove_dir_all(root.path());
    }
}
