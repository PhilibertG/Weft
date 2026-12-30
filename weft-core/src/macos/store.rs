//! Apps macOS installées : un répertoire par app sous `apps/<slug>/`
//! (manifest, programme, environnement isolé, logs).

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::MacosRoot;
use crate::windows::manifest::slugify;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    /// Programme à lancer, relatif au répertoire de l'app.
    pub exe: String,
    /// Identifiant du bundle ("org.keepassxc.keepassxc") : reconnaît une
    /// réinstallation ou une mise à jour de la même app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub created: String,
    /// Version de Darling utilisée à l'installation.
    pub darling: String,
}

impl Manifest {
    pub fn load(path: &Path) -> io::Result<Self> {
        toml::from_str(&std::fs::read_to_string(path)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }
}

#[derive(Debug, Clone)]
pub struct InstalledApp {
    pub slug: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
}

impl InstalledApp {
    pub fn prefix_dir(&self) -> PathBuf {
        self.dir.join("prefix")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.dir.join("logs")
    }

    pub fn exe_path(&self) -> PathBuf {
        self.dir.join(&self.manifest.exe)
    }

    pub fn icon_path(&self) -> Option<PathBuf> {
        let p = self.dir.join("icon.png");
        p.is_file().then_some(p)
    }
}

pub struct AppStore {
    root: MacosRoot,
}

impl AppStore {
    pub fn new(root: MacosRoot) -> Self {
        Self { root }
    }

    /// Toutes les apps valides ; un répertoire sans manifest lisible
    /// (installation en cours, fichier cassé) est ignoré.
    pub fn list(&self) -> Vec<InstalledApp> {
        let Ok(read) = std::fs::read_dir(self.root.apps_dir()) else {
            return Vec::new();
        };
        let mut apps: Vec<InstalledApp> = read
            .flatten()
            .filter_map(|e| {
                let dir = e.path();
                let path = dir.join("manifest.toml");
                if !path.is_file() {
                    return None;
                }
                match Manifest::load(&path) {
                    Ok(manifest) => Some(InstalledApp {
                        slug: e.file_name().to_string_lossy().into_owned(),
                        dir,
                        manifest,
                    }),
                    Err(e) => {
                        eprintln!("weft: app ignorée, {} : {e}", path.display());
                        None
                    }
                }
            })
            .collect();
        apps.sort_by(|a, b| a.slug.cmp(&b.slug));
        apps
    }

    pub fn get(&self, slug: &str) -> Option<InstalledApp> {
        self.list().into_iter().find(|a| a.slug == slug)
    }

    /// Réserve un répertoire d'app, suffixé -2, -3… en cas de collision.
    pub fn create(&self, name: &str) -> io::Result<(String, PathBuf)> {
        let base = slugify(name);
        let mut slug = base.clone();
        let mut n = 1;
        while self.root.apps_dir().join(&slug).exists() {
            n += 1;
            slug = format!("{base}-{n}");
        }
        let dir = self.root.apps_dir().join(&slug);
        std::fs::create_dir_all(dir.join("logs"))?;
        Ok((slug, dir))
    }

    /// Suppression complète, environnement compris.
    pub fn remove(&self, slug: &str) -> io::Result<()> {
        let app = self.get(slug).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("app inconnue : {slug}"))
        })?;
        force_remove_dir(&app.dir)
    }
}

/// `remove_dir_all` qui rend d'abord les répertoires accessibles : overlayfs
/// laisse des dossiers de travail en mode 000, et certaines apps contiennent
/// des dossiers en lecture seule.
pub fn force_remove_dir(dir: &Path) -> io::Result<()> {
    fn unlock(dir: &Path) {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            // file_type() ne suit pas les liens symboliques : on ne sort
            // jamais du répertoire de l'app.
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                unlock(&e.path());
            }
        }
    }
    unlock(dir);
    std::fs::remove_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_with_locked_directories() {
        let root = MacosRoot::at(
            std::env::temp_dir().join(format!("weft-mac-store-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(root.path());
        let store = AppStore::new(root.clone());
        let (slug, dir) = store.create("KeePassXC-2.7.9").unwrap();
        assert!(store.list().is_empty()); // pas de manifest : en cours
        Manifest {
            name: "KeePassXC".into(),
            exe: "app/KeePassXC.app/Contents/MacOS/KeePassXC".into(),
            identifier: Some("org.keepassxc.keepassxc".into()),
            created: String::new(),
            darling: "d".into(),
        }
        .save(&dir.join("manifest.toml"))
        .unwrap();
        assert_eq!(store.get(&slug).unwrap().manifest.name, "KeePassXC");
        assert_eq!(store.create("KeePassXC-2.7.9").unwrap().0, format!("{slug}-2"));

        // Cible d'un lien symbolique : ne doit être ni ouverte ni effacée.
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o500)).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();

        let locked = dir.join("prefix.workdir/work");
        std::fs::create_dir_all(locked.join("work")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        store.remove(&slug).unwrap();
        assert!(!dir.exists());
        let mode = std::fs::metadata(&outside).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o500);
        assert!(store.remove(&slug).is_err());
        let _ = force_remove_dir(root.path());
    }
}
