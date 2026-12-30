//! Moteur macOS de Weft : installer et lancer des apps livrées en `.dmg`
//! via Darling, sur le même modèle que le moteur Windows (runtime épinglé,
//! un environnement isolé par app, aucun jargon côté utilisateur).
//!
//! Expérimental : Darling ne fait pas tourner toutes les apps macOS. Ce qui
//! est détectable d'avance (app réservée aux puces Apple, .dmg sans app) est
//! refusé avant tout téléchargement, avec un message honnête.

pub mod bundle;
pub mod dmg;
pub mod runtime;
pub mod store;
mod udif;

use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::windows::manifest::now_rfc3339;
use bundle::Bundle;
use runtime::{Runtime, PINNED_DARLING};
use store::{AppStore, InstalledApp, Manifest};

/// Racine du monde macOS de Weft (`~/.local/share/weft/macos/`).
#[derive(Debug, Clone)]
pub struct MacosRoot(PathBuf);

impl MacosRoot {
    pub fn open_default() -> Option<Self> {
        std::env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|d| Self(d.join("weft/macos")))
            .ok()
    }

    pub fn at(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn runtimes_dir(&self) -> PathBuf {
        self.0.join("runtimes")
    }

    pub fn apps_dir(&self) -> PathBuf {
        self.0.join("apps")
    }
}

/// Lance l'app, puis arrête son environnement quand la dernière instance
/// est fermée (sinon les services de Darling resteraient en mémoire).
/// Chaque instance tient un verrou partagé ; l'arrêt exige l'exclusif.
/// `-o` : les services lancés par Darling n'héritent pas du verrou.
const LAUNCH_SCRIPT: &str = r#"
flock -s -o "$1" "$2" exec "$3"
flock -n -x -o "$1" "$2" shutdown
"#;

/// Façade du moteur : installer, lancer, supprimer.
pub struct MacosEngine {
    root: MacosRoot,
    runtime: Runtime,
    store: AppStore,
}

impl MacosEngine {
    pub fn new(root: MacosRoot) -> Self {
        Self {
            runtime: Runtime::new(root.clone()),
            store: AppStore::new(root.clone()),
            root,
        }
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn store(&self) -> &AppStore {
        &self.store
    }

    /// Installe l'app contenue dans un `.dmg`. Le runtime est téléchargé au
    /// besoin, mais seulement une fois l'app reconnue comme compatible.
    pub fn install(&self, file: &Path, mut progress: impl FnMut(&str)) -> io::Result<InstalledApp> {
        // Chemin absolu : jamais confondu avec une option de 7z.
        let file = file.canonicalize()?;
        // Un dossier par process : deux installations peuvent se croiser.
        let extract = self.root.path().join(format!("tmp/extract-{}", std::process::id()));
        if extract.exists() {
            store::force_remove_dir(&extract)?;
        }
        std::fs::create_dir_all(&extract)?;
        let result = self.install_from(&file, &extract, &mut progress);
        let _ = store::force_remove_dir(&extract);
        result
    }

    fn install_from(
        &self,
        file: &Path,
        extract: &Path,
        progress: &mut impl FnMut(&str),
    ) -> io::Result<InstalledApp> {
        progress("Ouverture de l'image disque…");
        dmg::extract(file, extract)?;
        let bundle_path = dmg::find_app(extract).ok_or_else(|| {
            io::Error::other("cette image disque ne contient pas d'application à installer")
        })?;
        let bundle = Bundle::open(&bundle_path)?;
        bundle.check_compatible()?;

        if !self.runtime.ready() {
            self.runtime.fetch(&mut *progress)?;
        }

        // Même app déjà installée : on remplace le programme mais on garde
        // son environnement, donc les réglages de l'utilisateur.
        let previous = self
            .store
            .list()
            .into_iter()
            .find(|a| bundle.identifier.is_some() && a.manifest.identifier == bundle.identifier);
        if let Some(old) = previous {
            progress(&format!("« {} » déjà installé : remplacement.", bundle.name));
            return self.place(&bundle_path, old.slug, old.dir, progress);
        }
        let (slug, dir) = self.store.create(&bundle.name)?;
        let result = self.place(&bundle_path, slug, dir.clone(), progress);
        if result.is_err() {
            let _ = store::force_remove_dir(&dir);
        }
        result
    }

    /// Met le bundle extrait en place dans le répertoire de l'app.
    fn place(
        &self,
        bundle_path: &Path,
        slug: String,
        dir: PathBuf,
        progress: &mut impl FnMut(&str),
    ) -> io::Result<InstalledApp> {
        progress("Préparation de l'application…");
        self.check_environment(&dir.join("prefix"))?;

        let app_dir = dir.join("app");
        if app_dir.exists() {
            store::force_remove_dir(&app_dir)?;
        }
        std::fs::create_dir_all(&app_dir)?;
        let target = app_dir.join(bundle_path.file_name().unwrap_or_default());
        std::fs::rename(bundle_path, &target)?;

        let bundle = Bundle::open(&target)?;
        bundle.write_icon(&dir.join("icon.png"));
        let exe = bundle.executable.strip_prefix(&dir).unwrap_or(&bundle.executable);
        let manifest = Manifest {
            name: bundle.name.clone(),
            exe: exe.to_string_lossy().into_owned(),
            identifier: bundle.identifier.clone(),
            created: now_rfc3339(),
            darling: PINNED_DARLING.to_owned(),
        };
        manifest.save(&dir.join("manifest.toml"))?;

        progress(&format!("« {} » installé.", manifest.name));
        Ok(InstalledApp { slug, dir, manifest })
    }

    /// Crée l'environnement de l'app et y exécute un programme trivial : si
    /// la machine refuse (user namespaces bloqués…), on le sait maintenant
    /// et pas au premier lancement, où l'échec serait muet.
    fn check_environment(&self, prefix: &Path) -> io::Result<()> {
        let log = self.root.path().join("environment.log");
        let out = File::create(&log)?;
        let status = Command::new("timeout")
            .arg("120")
            .arg(self.runtime.darling())
            .args(["shell", "/usr/bin/true"])
            .envs(runtime::env(prefix))
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out)
            .status()?;
        self.runtime.shutdown(prefix);
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "l'environnement macOS ne démarre pas sur cette machine (détails : {})",
                log.display()
            )))
        }
    }

    /// Lance une app installée, détachée, logs dans logs/launch.log.
    pub fn launch(&self, slug: &str) -> io::Result<()> {
        let app = self.store.get(slug).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("app inconnue : {slug}"))
        })?;
        // Le runtime peut manquer (ménage, version épinglée changée).
        if !self.runtime.ready() {
            return Err(io::Error::other(
                "environnement macOS absent (weft-macos runtime fetch)",
            ));
        }
        let log = File::create(app.logs_dir().join("launch.log"))?;
        Command::new("sh")
            .args(["-c", LAUNCH_SCRIPT, "weft-macos"])
            .arg(app.dir.join("lock"))
            .arg(self.runtime.darling())
            .arg(app.exe_path())
            .envs(runtime::env(&app.prefix_dir()))
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0)
            .spawn()?;
        Ok(())
    }

    /// Arrête l'app si elle tourne, puis supprime tout ce qui lui appartient.
    pub fn remove(&self, slug: &str) -> io::Result<()> {
        if let Some(app) = self.store.get(slug) {
            self.runtime.shutdown(&app.prefix_dir());
        }
        self.store.remove(slug)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_install_leaves_nothing_behind() {
        let root = MacosRoot::at(
            std::env::temp_dir().join(format!("weft-mac-fail-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(root.path());
        std::fs::create_dir_all(root.path()).unwrap();
        let file = root.path().join("casse.dmg");
        std::fs::write(&file, b"pas une image disque").unwrap();

        // Vrai avec ou sans 7z sur la machine.
        assert!(MacosEngine::new(root.clone()).install(&file, |_| {}).is_err());
        assert!(AppStore::new(root.clone()).list().is_empty());
        assert_eq!(std::fs::read_dir(root.path().join("tmp")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(root.path());
    }
}
