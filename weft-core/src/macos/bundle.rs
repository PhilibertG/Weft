//! Lecture d'un bundle `.app` : nom, programme, architectures, icône.
//! Le contenu vient d'un fichier téléchargé : rien n'y est tenu pour sûr.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

const CPU_I386: u32 = 7;
const CPU_X86_64: u32 = 0x0100_0007;
const CPU_ARM64: u32 = 0x0100_000c;

#[derive(Debug, Clone)]
pub struct Bundle {
    path: PathBuf,
    pub name: String,
    pub identifier: Option<String>,
    pub executable: PathBuf,
    icon_file: Option<String>,
}

impl Bundle {
    pub fn open(path: &Path) -> io::Result<Self> {
        let info = plist::Value::from_file(path.join("Contents/Info.plist"))
            .ok()
            .and_then(plist::Value::into_dictionary)
            .ok_or_else(|| io::Error::other("cette application macOS est illisible ou incomplète"))?;
        let text = |key: &str| {
            info.get(key)
                .and_then(plist::Value::as_string)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        // Comme le Finder : le nom affiché est celui du fichier .app.
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let exe_name = text("CFBundleExecutable").unwrap_or_else(|| name.clone());
        let executable = path.join("Contents/MacOS").join(&exe_name);
        if !is_plain_name(&exe_name) || !executable.is_file() {
            return Err(io::Error::other("cette application macOS n'a pas de programme à lancer"));
        }
        Ok(Self {
            path: path.to_owned(),
            name,
            identifier: text("CFBundleIdentifier"),
            executable,
            icon_file: text("CFBundleIconFile"),
        })
    }

    /// Refuse d'avance ce qui ne peut pas tourner sur un PC x86-64.
    pub fn check_compatible(&self) -> io::Result<()> {
        // Les en-têtes tiennent largement dans 4 Kio.
        let mut head = Vec::new();
        std::fs::File::open(&self.executable)?
            .take(4096)
            .read_to_end(&mut head)?;
        let archs = architectures(&head);
        let reason = if archs.contains(&CPU_X86_64) || head.starts_with(b"#!") {
            return Ok(());
        } else if archs.contains(&CPU_ARM64) {
            "est réservé aux Mac à puce Apple (M1 et suivantes). \
             Cherchez une version « Intel » ou « Universal »"
        } else if archs.contains(&CPU_I386) {
            "est trop ancien (application 32 bits)"
        } else {
            "n'est pas un programme macOS reconnu"
        };
        Err(io::Error::other(format!("« {} » {reason}.", self.name)))
    }

    /// Écrit l'icône en PNG. Best-effort : l'UI a son fallback.
    pub fn write_icon(&self, dest: &Path) -> bool {
        self.icns_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|data| best_png(&data).map(<[u8]>::to_vec))
            .is_some_and(|png| std::fs::write(dest, png).is_ok())
    }

    fn icns_path(&self) -> Option<PathBuf> {
        let resources = self.path.join("Contents/Resources");
        let declared = self
            .icon_file
            .as_deref()
            .filter(|n| is_plain_name(n))
            .map(|n| resources.join(if n.ends_with(".icns") { n.to_owned() } else { format!("{n}.icns") }));
        declared.filter(|p| p.is_file()).or_else(|| {
            // Icône non déclarée : on ne devine que s'il n'y en a qu'une.
            let mut all = std::fs::read_dir(&resources)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "icns"));
            let first = all.next()?;
            all.next().is_none().then_some(first)
        })
    }
}

/// Un simple nom de fichier, sans chemin.
fn is_plain_name(name: &str) -> bool {
    name != "." && name != ".." && !name.contains('/')
}

/// Types de processeur d'un en-tête Mach-O (simple ou « universel »).
fn architectures(head: &[u8]) -> Vec<u32> {
    let be = |at: usize| head.get(at..at + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()));
    let le = |at: usize| head.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let entry_size = match be(0) {
        Some(0xcafe_babe) => 20,
        Some(0xcafe_babf) => 32,
        // Mach-O simple, petit-boutiste (32 ou 64 bits).
        Some(0xcefa_edfe | 0xcffa_edfe) => return le(4).into_iter().collect(),
        _ => return Vec::new(),
    };
    let count = be(4).unwrap_or(0).min(16) as usize;
    (0..count).filter_map(|i| be(8 + i * entry_size)).collect()
}

/// La plus grande image PNG d'un .icns, sans dépasser 512 px si possible.
fn best_png(icns: &[u8]) -> Option<&[u8]> {
    if !icns.starts_with(b"icns") {
        return None;
    }
    let mut best: Option<(u32, &[u8])> = None;
    let mut at = 8;
    while let Some(len) = icns.get(at + 4..at + 8) {
        let len = u32::from_be_bytes(len.try_into().unwrap()) as usize;
        let Some(data) = icns.get(at + 8..at.saturating_add(len)) else { break };
        // Signature PNG, puis largeur dans IHDR.
        if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.len() >= 24 {
            let width = u32::from_be_bytes(data[16..20].try_into().unwrap());
            let rank = |w: u32| if w <= 512 { (1, w as i64) } else { (0, -(w as i64)) };
            if best.is_none_or(|(w, _)| rank(width) > rank(w)) {
                best = Some((width, data));
            }
        }
        at += len;
    }
    best.map(|(_, data)| data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fat(cpus: &[u32]) -> Vec<u8> {
        let mut v = 0xcafe_babe_u32.to_be_bytes().to_vec();
        v.extend((cpus.len() as u32).to_be_bytes());
        for c in cpus {
            v.extend(c.to_be_bytes());
            v.extend([0; 16]);
        }
        v
    }

    fn app(tag: &str, exe_name: &str, exe: &[u8]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("weft-bundle-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("Mon App.app");
        std::fs::create_dir_all(path.join("Contents/MacOS")).unwrap();
        std::fs::write(path.join("Contents/MacOS/prog"), exe).unwrap();
        std::fs::write(
            path.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
                <key>CFBundleExecutable</key><string>{exe_name}</string>
                <key>CFBundleIdentifier</key><string>dev.weft.test</string></dict></plist>"#
            ),
        )
        .unwrap();
        path
    }

    #[test]
    fn reads_architectures() {
        assert_eq!(architectures(&fat(&[CPU_X86_64, CPU_ARM64])), [CPU_X86_64, CPU_ARM64]);
        let thin = [0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0, 0, 1];
        assert_eq!(architectures(&thin), [CPU_ARM64]);
        assert!(architectures(b"MZ").is_empty());
        assert!(architectures(&fat(&[])).is_empty());
    }

    #[test]
    fn universal_app_is_accepted() {
        let b = Bundle::open(&app("uni", "prog", &fat(&[CPU_ARM64, CPU_X86_64]))).unwrap();
        assert_eq!(b.name, "Mon App");
        assert_eq!(b.identifier.as_deref(), Some("dev.weft.test"));
        assert!(b.check_compatible().is_ok());
    }

    #[test]
    fn apple_silicon_only_is_refused_with_a_reason() {
        let b = Bundle::open(&app("arm", "prog", &fat(&[CPU_ARM64]))).unwrap();
        let msg = b.check_compatible().unwrap_err().to_string();
        assert!(msg.contains("puce Apple"), "{msg}");
    }

    #[test]
    fn executable_cannot_escape_the_bundle() {
        assert!(Bundle::open(&app("esc", "../../../../../../bin/sh", b"")).is_err());
    }

    #[test]
    fn picks_the_largest_reasonable_icon() {
        let png = |w: u32| {
            let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            p.extend(w.to_be_bytes());
            p.extend([0; 8]);
            p
        };
        let mut icns = b"icns\0\0\0\0".to_vec();
        for w in [128, 1024, 512, 256] {
            let p = png(w);
            icns.extend(b"ic07");
            icns.extend((p.len() as u32 + 8).to_be_bytes());
            icns.extend(p);
        }
        assert_eq!(best_png(&icns).unwrap(), png(512));
        assert!(best_png(&icns[..20]).is_none()); // tronqué
        assert!(best_png(b"icns\0\0\0\0ic07\0\0\0\0").is_none()); // longueur nulle
    }
}
