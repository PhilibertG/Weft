//! Ouverture d'une image disque `.dmg` via 7-Zip (HFS+ et APFS), sans
//! montage ni root.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::udif;

/// Ce fichier est-il une image disque macOS ? Signature `koly` dans les 512
/// derniers octets, ou extension pour les images brutes qui n'en ont pas.
pub fn is_dmg(file: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let has_trailer = || -> io::Result<bool> {
        let mut f = std::fs::File::open(file)?;
        f.seek(SeekFrom::End(-512))?;
        let mut magic = [0; 4];
        f.read_exact(&mut magic)?;
        Ok(&magic == b"koly")
    };
    file.extension().is_some_and(|x| x.eq_ignore_ascii_case("dmg")) || has_trailer().unwrap_or(false)
}

/// Extrait l'image dans `dest`.
pub fn extract(dmg: &Path, dest: &Path) -> io::Result<()> {
    // Le 7z d'Ubuntu 24.04 ne décompresse pas les images LZMA (Firefox…) :
    // on lui prépare dans ce cas la partition décompressée.
    let volume = dest.join("volume.img");
    let source = if udif::unpack_lzma_volume(dmg, &volume)? { &volume } else { dmg };
    let result = extract_7z(source, dest);
    let _ = std::fs::remove_file(&volume);
    result
}

fn extract_7z(source: &Path, dest: &Path) -> io::Result<()> {
    let out = Command::new("7z")
        .args(["x", "-y"])
        .arg(format!("-o{}", dest.display()))
        // Raccourci « glisser vers Applications » et métadonnées du Finder.
        .args(["-x!Applications", "-x!*/Applications", "-xr!*:com.apple.*"])
        .arg(source)
        // Image protégée par mot de passe : échec, jamais d'attente.
        .stdin(Stdio::null())
        .output()
        .map_err(|_| io::Error::other("outil 7z introuvable (paquet 7zip)"))?;
    if out.status.success() || only_link_errors(&String::from_utf8_lossy(&out.stderr)) {
        Ok(())
    } else {
        Err(io::Error::other(
            "cette image disque est illisible, incomplète ou protégée par mot de passe",
        ))
    }
}

/// 7z refuse les liens symboliques qui sortent du dossier d'extraction (un
/// raccourci vers /Applications sous un autre nom, par exemple) et rend un
/// code d'erreur alors que tout le reste est extrait.
fn only_link_errors(stderr: &str) -> bool {
    let mut errors = stderr.lines().filter(|l| l.starts_with("ERROR")).peekable();
    errors.peek().is_some() && errors.all(|l| l.starts_with("ERROR: Dangerous link"))
}

/// L'app principale : la moins profonde, puis la plus volumineuse. On ne
/// descend jamais dans un .app (il contient souvent des apps auxiliaires).
pub fn find_app(dir: &Path) -> Option<PathBuf> {
    let mut level = vec![dir.to_owned()];
    for _ in 0..4 {
        let mut apps = Vec::new();
        let mut next = Vec::new();
        for e in level.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let path = e.path();
            if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("app")) {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if !name.contains("uninstall") {
                    apps.push(path);
                }
            } else {
                next.push(path);
            }
        }
        if let Some(app) = apps.into_iter().max_by_key(|p| dir_size(p)) {
            return Some(app);
        }
        level = next;
    }
    None
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_main_app_not_helpers() {
        let root = std::env::temp_dir().join(format!("weft-dmg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (p, size) in [
            ("Volume/Uninstall Foo.app/bin", 900),
            ("Volume/Petit.app/bin", 10),
            ("Volume/Foo.app/Contents/Frameworks/Updater.app/bin", 500),
        ] {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, vec![0; size]).unwrap();
        }
        assert_eq!(find_app(&root).unwrap(), root.join("Volume/Foo.app"));
        assert!(find_app(&root.join("Volume/Petit.app")).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tolerates_only_refused_links() {
        assert!(only_link_errors("\nERROR: Dangerous link path was ignored : V/Apps : /Applications\n"));
        assert!(!only_link_errors(
            "ERROR: Dangerous link path was ignored : a : /b\nERROR: Data Error : V/x\n"
        ));
        assert!(!only_link_errors(""));
    }

    #[test]
    fn recognizes_dmg_by_trailer_or_extension() {
        let dir = std::env::temp_dir().join(format!("weft-isdmg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = vec![0; 600];
        data.extend(b"koly");
        data.resize(600 + 512, 0);
        std::fs::write(dir.join("image"), &data).unwrap();
        std::fs::write(dir.join("setup.exe"), b"MZ").unwrap();
        assert!(is_dmg(&dir.join("image")));
        assert!(!is_dmg(&dir.join("setup.exe")));
        assert!(is_dmg(Path::new("App.DMG")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
