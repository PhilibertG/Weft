//! Décompression des images disque UDIF (`.dmg`) en LZMA.
//!
//! Un .dmg se termine par un en-tête `koly` qui pointe vers un plist ; ce
//! plist décrit chaque partition par une table `mish` de blocs. Les images
//! LZMA ne mélangent que trois sortes de blocs utiles : zéros, copie brute
//! et flux xz. Les autres compressions restent l'affaire de 7z.
//!
//! Le fichier est téléchargé : toutes les tailles sont vérifiées.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const SECTOR: u64 = 512;
const ZERO: u32 = 0;
const RAW: u32 = 1;
const IGNORE: u32 = 2;
const LZMA: u32 = 0x8000_0008;
const COMMENT: u32 = 0x7fff_fffe;
const END: u32 = 0xffff_ffff;

/// Plafond de la partition décompressée : refuse les en-têtes délirants.
const MAX_VOLUME: u64 = 64 << 30;

struct Block {
    kind: u32,
    /// Position dans la partition, en octets.
    start: u64,
    len: u64,
    /// Position des données dans le .dmg.
    offset: u64,
    stored: u64,
}

/// Si `dmg` contient des blocs LZMA, écrit sa partition principale dans
/// `dest` et rend `true`. Rend `false` si 7z peut s'en charger seul.
pub fn unpack_lzma_volume(dmg: &Path, dest: &Path) -> io::Result<bool> {
    let mut file = File::open(dmg)?;
    // Pas de structure UDIF lisible : à 7z de juger.
    let Some(volume) = main_volume(&mut file) else { return Ok(false) };
    if !volume.iter().any(|b| b.kind == LZMA) {
        return Ok(false);
    }
    let size = volume.iter().map(|b| b.start + b.len).max().unwrap_or(0);
    let out = File::create(dest)?;
    out.set_len(size)?;
    let mut out = BufWriter::new(out);
    for block in &volume {
        let input = match block.kind {
            // Déjà à zéro, et le fichier reste creux.
            ZERO | IGNORE => continue,
            RAW | LZMA => {
                file.seek(SeekFrom::Start(block.offset))?;
                (&mut file).take(block.stored)
            }
            _ => return Err(corrupted()),
        };
        out.seek(SeekFrom::Start(block.start))?;
        // Jamais plus que la taille annoncée, même si le flux continue.
        let copied = if block.kind == LZMA {
            io::copy(&mut liblzma::read::XzDecoder::new(input).take(block.len), &mut out)
        } else {
            io::copy(&mut input.take(block.len), &mut out)
        };
        if copied.map_err(|_| corrupted())? != block.len {
            return Err(corrupted());
        }
    }
    out.flush()?;
    Ok(true)
}

fn corrupted() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "cette image disque est corrompue")
}

/// Blocs de la plus grande partition (les autres ne sont que des tables).
fn main_volume(file: &mut File) -> Option<Vec<Block>> {
    let end = file.seek(SeekFrom::End(-512)).ok()?;
    let mut koly = [0; 512];
    file.read_exact(&mut koly).ok()?;
    if !koly.starts_with(b"koly") {
        return None;
    }
    let data_fork = be64(&koly, 0x18)?;
    let (xml_at, xml_len) = (be64(&koly, 0xd8)?, be64(&koly, 0xe0)?);
    if xml_at.checked_add(xml_len)? > end {
        return None;
    }
    let mut xml = Vec::new();
    file.seek(SeekFrom::Start(xml_at)).ok()?;
    file.take(xml_len).read_to_end(&mut xml).ok()?;
    let plist = plist::Value::from_reader_xml(xml.as_slice()).ok()?;
    let partitions = plist
        .as_dictionary()?
        .get("resource-fork")?
        .as_dictionary()?
        .get("blkx")?
        .as_array()?;
    partitions
        .iter()
        .filter_map(|p| parse_mish(p.as_dictionary()?.get("Data")?.as_data()?, data_fork, end))
        .max_by_key(|blocks| blocks.iter().map(|b| b.len).sum::<u64>())
}

fn parse_mish(mish: &[u8], data_fork: u64, end: u64) -> Option<Vec<Block>> {
    if !mish.starts_with(b"mish") {
        return None;
    }
    let base = data_fork.checked_add(be64(mish, 0x18)?)?;
    let mut blocks = Vec::new();
    for entry in mish.get(0xcc..)?.chunks_exact(40) {
        let kind = u32::from_be_bytes(entry[..4].try_into().unwrap());
        match kind {
            END => break,
            COMMENT => continue,
            _ => {}
        }
        let block = Block {
            kind,
            start: be64(entry, 8)?.checked_mul(SECTOR)?,
            len: be64(entry, 16)?.checked_mul(SECTOR)?,
            offset: base.checked_add(be64(entry, 24)?)?,
            stored: be64(entry, 32)?,
        };
        if block.start.checked_add(block.len)? > MAX_VOLUME
            || block.offset.checked_add(block.stored)? > end && !matches!(kind, ZERO | IGNORE)
        {
            return None;
        }
        blocks.push(block);
    }
    Some(blocks)
}

fn be64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Image minimale : un bloc LZMA, un bloc de zéros, un bloc brut.
    fn image(lzma_kind: u32, announced_sectors: u64) -> Vec<u8> {
        let mut xz = Vec::new();
        liblzma::read::XzEncoder::new(&[b'A'; 1024][..], 6).read_to_end(&mut xz).unwrap();
        let raw = [b'B'; 512];
        let mut mish = b"mish".to_vec();
        mish.resize(0xcc, 0);
        let mut entry = |kind: u32, start: u64, count: u64, offset: u64, stored: u64| {
            mish.extend(kind.to_be_bytes());
            mish.extend([0; 4]);
            for v in [start, count, offset, stored] {
                mish.extend(v.to_be_bytes());
            }
        };
        entry(lzma_kind, 0, announced_sectors, 0, xz.len() as u64);
        entry(ZERO, announced_sectors, 1, 0, 0);
        entry(RAW, announced_sectors + 1, 1, xz.len() as u64, 512);
        entry(END, 0, 0, 0, 0);

        let mut part = plist::Dictionary::new();
        part.insert("Data".into(), plist::Value::Data(mish));
        let mut fork = plist::Dictionary::new();
        fork.insert("blkx".into(), plist::Value::Array(vec![part.into()]));
        let mut root = plist::Dictionary::new();
        root.insert("resource-fork".into(), fork.into());
        let mut xml = Vec::new();
        plist::Value::from(root).to_writer_xml(&mut xml).unwrap();

        let mut img = xz;
        img.extend(raw);
        let xml_at = img.len() as u64;
        img.extend(&xml);
        let mut koly = b"koly".to_vec();
        koly.resize(512, 0);
        koly[0xd8..0xe0].copy_from_slice(&xml_at.to_be_bytes());
        koly[0xe0..0xe8].copy_from_slice(&(xml.len() as u64).to_be_bytes());
        img.extend(koly);
        img
    }

    fn unpack(tag: &str, img: &[u8]) -> (io::Result<bool>, Vec<u8>) {
        let dir = std::env::temp_dir().join(format!("weft-udif-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.dmg"), img).unwrap();
        let result = unpack_lzma_volume(&dir.join("a.dmg"), &dir.join("out"));
        let out = std::fs::read(dir.join("out")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        (result, out)
    }

    #[test]
    fn unpacks_lzma_zero_and_raw_blocks() {
        let (result, out) = unpack("ok", &image(LZMA, 2));
        assert!(result.unwrap());
        assert_eq!(out, [vec![b'A'; 1024], vec![0; 512], vec![b'B'; 512]].concat());
    }

    #[test]
    fn leaves_other_compressions_to_7z() {
        assert!(!unpack("zlib", &image(0x8000_0005, 2)).0.unwrap());
        assert!(!unpack("autre", b"pas une image").0.unwrap());
    }

    #[test]
    fn wrong_or_absurd_sizes_are_rejected() {
        // Le flux contient moins que la taille annoncée.
        assert!(unpack("court", &image(LZMA, 3)).0.is_err());
        // Taille délirante : table ignorée, aucun fichier créé.
        let (result, out) = unpack("geant", &image(LZMA, u64::MAX / 1024));
        assert!(!result.unwrap());
        assert!(out.is_empty());
    }
}
