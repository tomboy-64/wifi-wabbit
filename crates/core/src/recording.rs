//! A recording as one file: the newest recording folder of the log directory, packed into a zip.
//!
//! The zip is written in one pass without knowing the sizes in advance (data descriptors), so
//! a recording of hundreds of megabytes is never held in memory – and a recording that is still
//! running can be packed: each file is read to the end it has when the reader gets there, the
//! rows are written whole, so the zip ends on a complete row.
//!
//! The format is the plain one (deflate, UTF-8 names, no zip64): every unzip tool opens it. One
//! file or the whole zip over 4 GiB is refused – the log directory is capped at 2 GiB anyway.
//!
//! What is looked at is what the retention looks at (`sink`): folders and files with the names the
//! program gives them, and never a link – the zip is meant to be passed on, so it must not carry
//! a file that only happens to lie there, or one a link points to from elsewhere.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use flate2::{Compression, Crc, write::DeflateEncoder};

use crate::localtime::LocalTime;
use crate::sink::{is_recording_dir_name, is_recording_file_name};

/// The newest recording folder of the log directory `base` (the running recording while there is
/// one), `None` when nothing was recorded. The names are the start times, so the newest is the
/// last by name. A link is no folder here, whatever it points to.
pub fn latest_recording(base: &Path) -> Option<PathBuf> {
    fs::read_dir(base)
        .ok()?
        .filter_map(|e| e.ok())
        // `DirEntry::file_type` does not follow links
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name().to_str().is_some_and(is_recording_dir_name))
        .max_by_key(|e| e.file_name())
        .map(|e| e.path())
}

/// The files of a recording folder that the program wrote ([`is_recording_file_name`], not links),
/// by name (= by time).
fn recording_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.file_name().to_str().is_some_and(is_recording_file_name))
        .map(|e| e.path())
        .collect();
    v.sort();
    Ok(v)
}

/// Does the recording folder hold any CSV file yet?
pub fn has_files(dir: &Path) -> bool {
    recording_files(dir).is_ok_and(|v| !v.is_empty())
}

/// The name offered in the "Save as" dialog: `wifi-wabbit-20261210_115204.zip`.
pub fn suggested_zip_name(dir: &Path) -> String {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording");
    format!("wifi-wabbit-{name}.zip")
}

/// What [`zip_recording`] wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipSummary {
    /// CSV files in the zip.
    pub files: usize,
    /// Size of the zip.
    pub bytes: u64,
}

/// Packs the CSV files of the recording folder `dir` into the zip `dest`. Inside the zip they
/// lie in one folder named like `dir`, so unpacking gives a folder again. A partly written `dest`
/// is removed when something fails.
pub fn zip_recording(dir: &Path, dest: &Path) -> io::Result<ZipSummary> {
    let files = recording_files(dir)?;
    if files.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the recording has no files yet",
        ));
    }
    let root = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording")
        .to_string();
    let out = File::create(dest)?;
    match write_zip(out, &root, &files) {
        Ok(s) => Ok(s),
        Err(e) => {
            let _ = fs::remove_file(dest);
            Err(e)
        }
    }
}

/// Counts what passes through.
struct Counting<W> {
    inner: W,
    n: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let k = self.inner.write(buf)?;
        self.n += k as u64;
        Ok(k)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct Entry {
    name: String,
    crc: u32,
    compressed: u32,
    size: u32,
    offset: u32,
    time: u16,
    date: u16,
}

/// Bit 3: sizes and CRC follow the data; bit 11: the name is UTF-8.
const FLAGS: u16 = 0x0808;
const DEFLATE: u16 = 8;
const TOO_BIG: &str = "too large for a zip file (4 GiB)";

fn too_big() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, TOO_BIG)
}

fn u32_of(n: u64) -> io::Result<u32> {
    u32::try_from(n).map_err(|_| too_big())
}

/// MS-DOS date and time of a file (local time, two-second steps, not before 1980).
fn dos_time(t: SystemTime) -> (u16, u16) {
    // a time no calendar has: the first day a DOS date can name
    let t = LocalTime::from_system_time(t).unwrap_or(LocalTime {
        year: 1980,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    });
    let year = (t.year.clamp(1980, 2107) - 1980) as u16;
    let date = (year << 9) | (u16::from(t.month) << 5) | u16::from(t.day);
    let time = (u16::from(t.hour) << 11) | (u16::from(t.minute) << 5) | (u16::from(t.second) / 2);
    (time, date)
}

fn write_zip(out: File, root: &str, files: &[PathBuf]) -> io::Result<ZipSummary> {
    let mut out = Counting {
        inner: io::BufWriter::new(out),
        n: 0,
    };
    let mut entries: Vec<Entry> = Vec::new();
    for path in files {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file name is not text"))?;
        let mut src = File::open(path)?;
        let (time, date) = dos_time(
            src.metadata()
                .and_then(|m| m.modified())
                .unwrap_or_else(|_| SystemTime::now()),
        );
        let name = format!("{root}/{file_name}");
        let offset = u32_of(out.n)?;
        // local file header
        out.write_all(&0x0403_4b50u32.to_le_bytes())?;
        out.write_all(&20u16.to_le_bytes())?; // version needed
        out.write_all(&FLAGS.to_le_bytes())?;
        out.write_all(&DEFLATE.to_le_bytes())?;
        out.write_all(&time.to_le_bytes())?;
        out.write_all(&date.to_le_bytes())?;
        out.write_all(&[0; 12])?; // CRC and sizes: in the data descriptor
        out.write_all(
            &u16::try_from(name.len())
                .map_err(|_| too_big())?
                .to_le_bytes(),
        )?;
        out.write_all(&0u16.to_le_bytes())?; // no extra field
        out.write_all(name.as_bytes())?;
        // data
        let before = out.n;
        let mut enc = DeflateEncoder::new(&mut out, Compression::default());
        let mut crc = Crc::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            crc.update(&buf[..n]);
            enc.write_all(&buf[..n])?;
            size += n as u64;
        }
        enc.finish()?;
        let compressed = u32_of(out.n - before)?;
        let size = u32_of(size)?;
        // data descriptor
        out.write_all(&0x0807_4b50u32.to_le_bytes())?;
        out.write_all(&crc.sum().to_le_bytes())?;
        out.write_all(&compressed.to_le_bytes())?;
        out.write_all(&size.to_le_bytes())?;
        entries.push(Entry {
            name,
            crc: crc.sum(),
            compressed,
            size,
            offset,
            time,
            date,
        });
    }
    // central directory
    let cd_start = u32_of(out.n)?;
    for e in &entries {
        out.write_all(&0x0201_4b50u32.to_le_bytes())?;
        out.write_all(&20u16.to_le_bytes())?; // made by
        out.write_all(&20u16.to_le_bytes())?; // needed
        out.write_all(&FLAGS.to_le_bytes())?;
        out.write_all(&DEFLATE.to_le_bytes())?;
        out.write_all(&e.time.to_le_bytes())?;
        out.write_all(&e.date.to_le_bytes())?;
        out.write_all(&e.crc.to_le_bytes())?;
        out.write_all(&e.compressed.to_le_bytes())?;
        out.write_all(&e.size.to_le_bytes())?;
        out.write_all(&(e.name.len() as u16).to_le_bytes())?;
        out.write_all(&[0; 8])?; // extra, comment, disk, internal attributes: none
        out.write_all(&0u32.to_le_bytes())?; // external attributes
        out.write_all(&e.offset.to_le_bytes())?;
        out.write_all(e.name.as_bytes())?;
    }
    let cd_size = u32_of(out.n)? - cd_start;
    let count = u16::try_from(entries.len()).map_err(|_| too_big())?;
    out.write_all(&0x0605_4b50u32.to_le_bytes())?;
    out.write_all(&[0; 4])?; // this disk, disk of the directory
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&cd_size.to_le_bytes())?;
    out.write_all(&cd_start.to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // no comment
    out.flush()?;
    out.inner
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    Ok(ZipSummary {
        files: entries.len(),
        bytes: out.n,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::DeflateDecoder;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("wabbit_rec_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn le16(b: &[u8], at: usize) -> usize {
        u16::from_le_bytes([b[at], b[at + 1]]) as usize
    }
    fn le32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// A small independent reader: the entries of a zip as (name, content), CRCs checked.
    fn read_zip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let eocd = bytes.len() - 22;
        assert_eq!(le32(bytes, eocd), 0x0605_4b50, "end of central directory");
        let count = le16(bytes, eocd + 10);
        let mut at = le32(bytes, eocd + 16) as usize;
        let mut out = Vec::new();
        for _ in 0..count {
            assert_eq!(le32(bytes, at), 0x0201_4b50);
            let (crc, csize, size) = (
                le32(bytes, at + 16),
                le32(bytes, at + 20),
                le32(bytes, at + 24),
            );
            let (n, m, k) = (
                le16(bytes, at + 28),
                le16(bytes, at + 30),
                le16(bytes, at + 32),
            );
            let local = le32(bytes, at + 42) as usize;
            let name = String::from_utf8(bytes[at + 46..at + 46 + n].to_vec()).unwrap();
            at += 46 + n + m + k;
            assert_eq!(le32(bytes, local), 0x0403_4b50);
            let data = local + 30 + le16(bytes, local + 26) + le16(bytes, local + 28);
            let packed = &bytes[data..data + csize as usize];
            let mut content = Vec::new();
            DeflateDecoder::new(packed)
                .read_to_end(&mut content)
                .unwrap();
            assert_eq!(content.len(), size as usize, "{name}");
            let mut c = Crc::new();
            c.update(&content);
            assert_eq!(c.sum(), crc, "{name}");
            // the data descriptor behind the data says the same
            let d = data + csize as usize;
            assert_eq!(le32(bytes, d), 0x0807_4b50);
            assert_eq!(
                (le32(bytes, d + 4), le32(bytes, d + 8), le32(bytes, d + 12)),
                (crc, csize, size)
            );
            out.push((name, content));
        }
        out
    }

    #[test]
    fn the_newest_recording_folder_is_the_one_with_the_latest_start() {
        let base = tmp("latest");
        assert_eq!(latest_recording(&base), None);
        for n in [
            "20261210_115204",
            "20261212_003012",
            "20261212_003012_2",
            "20261211_235959",
            "not-a-recording",
            "20261299_000000.csv",
        ] {
            fs::create_dir_all(base.join(n)).unwrap();
        }
        fs::write(base.join("20270101_000000"), b"a file, not a folder").unwrap();
        assert_eq!(
            latest_recording(&base),
            Some(base.join("20261212_003012_2"))
        );
        assert_eq!(latest_recording(&base.join("missing")), None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_zip_holds_the_csv_files_in_a_folder_and_nothing_else() {
        let base = tmp("zip");
        let dir = base.join("20261212_003012");
        fs::create_dir_all(&dir).unwrap();
        let big: String = (0..5000).map(|i| format!("{i},-60,\"ä,ö\"\n")).collect();
        fs::write(dir.join("20261212_003012_001_link.csv"), &big).unwrap();
        fs::write(dir.join("20261212_003012_002_events.csv"), "").unwrap();
        fs::write(dir.join("notes.txt"), "not part of it").unwrap();
        let dest = base.join("out.zip");
        let s = zip_recording(&dir, &dest).unwrap();
        assert_eq!(s.files, 2);
        let bytes = fs::read(&dest).unwrap();
        assert_eq!(s.bytes, bytes.len() as u64);
        assert!(bytes.len() < big.len() / 2, "compressed");
        let entries = read_zip(&bytes);
        assert_eq!(
            entries.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
            vec![
                "20261212_003012/20261212_003012_001_link.csv",
                "20261212_003012/20261212_003012_002_events.csv"
            ]
        );
        assert_eq!(entries[0].1, big.as_bytes());
        assert!(entries[1].1.is_empty());
        // a zip saved into the recording folder does not pack itself
        let inside = dir.join("again.zip");
        assert_eq!(zip_recording(&dir, &inside).unwrap().files, 2);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_files_with_the_programs_names_are_packed() {
        let base = tmp("names");
        let dir = base.join("20261212_003012");
        fs::create_dir_all(&dir).unwrap();
        // csv files that somebody else put there: no recording file
        for n in [
            "notes.csv",
            "a.csv",
            "x_001_link.csv",
            "20261212_003012_link.csv",
        ] {
            fs::write(dir.join(n), "other").unwrap();
        }
        assert!(!has_files(&dir));
        assert!(zip_recording(&dir, &base.join("none.zip")).is_err());
        // with one of the program's: only that one is in the zip
        fs::write(dir.join("20261212_003012_001_link.csv"), "mine").unwrap();
        assert!(has_files(&dir));
        let dest = base.join("out.zip");
        assert_eq!(zip_recording(&dir, &dest).unwrap().files, 1);
        let entries = read_zip(&fs::read(&dest).unwrap());
        assert_eq!(
            entries.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
            vec!["20261212_003012/20261212_003012_001_link.csv"]
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// A link is neither a recording folder nor a recording file, whatever its name and target.
    #[cfg(unix)]
    #[test]
    fn links_are_neither_packed_nor_taken_for_the_newest_recording() {
        use std::os::unix::fs::symlink;
        let base = tmp("links");
        let outside = tmp("links_outside");
        fs::write(outside.join("secret.txt"), "not a recording").unwrap();
        fs::create_dir_all(outside.join("20990101_000000")).unwrap();
        let dir = base.join("20261212_003012");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("20261212_003012_001_link.csv"), "mine").unwrap();
        // a link named like a recording file, pointing at some other file
        symlink(
            outside.join("secret.txt"),
            dir.join("20261212_003012_002_events.csv"),
        )
        .unwrap();
        // a link named like a newer recording folder, pointing at a folder somewhere else
        symlink(
            outside.join("20990101_000000"),
            base.join("20270101_000000"),
        )
        .unwrap();
        assert_eq!(latest_recording(&base), Some(dir.clone()));
        let dest = base.join("out.zip");
        assert_eq!(zip_recording(&dir, &dest).unwrap().files, 1);
        let entries = read_zip(&fs::read(&dest).unwrap());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, b"mine");
        // only a link: nothing to pack
        let only = base.join("20261213_000000");
        fs::create_dir_all(&only).unwrap();
        symlink(
            outside.join("secret.txt"),
            only.join("20261213_000000_001_link.csv"),
        )
        .unwrap();
        assert!(!has_files(&only));
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn a_recording_that_is_still_written_can_be_packed() {
        let base = tmp("running");
        let mut sink = crate::sink::CsvSink::new(&base, 1 << 20).unwrap();
        sink.append("link", crate::sink::H_LINK, &["1".into(), "a".into()])
            .unwrap();
        let dir = sink.dir().to_path_buf();
        assert_eq!(latest_recording(&base), Some(dir.clone()));
        assert!(has_files(&dir));
        let dest = base.join("part.zip");
        zip_recording(&dir, &dest).unwrap();
        let first = read_zip(&fs::read(&dest).unwrap());
        assert_eq!(first[0].1.iter().filter(|b| **b == b'\n').count(), 2); // header + row
        // the recording goes on, the next zip has more
        sink.append("link", crate::sink::H_LINK, &["2".into(), "b".into()])
            .unwrap();
        zip_recording(&dir, &dest).unwrap();
        let second = read_zip(&fs::read(&dest).unwrap());
        assert_eq!(second[0].1.iter().filter(|b| **b == b'\n').count(), 3);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn an_empty_recording_is_no_zip_and_leaves_nothing_behind() {
        let base = tmp("empty");
        let dir = base.join("20261212_003012");
        fs::create_dir_all(&dir).unwrap();
        assert!(!has_files(&dir));
        let dest = base.join("none.zip");
        let e = zip_recording(&dir, &dest).unwrap_err();
        assert!(e.to_string().contains("no files yet"), "{e}");
        assert!(!dest.exists());
        // an unwritable destination is an error as well
        fs::write(dir.join("20261212_003012_001_a.csv"), "x").unwrap();
        assert!(zip_recording(&dir, &base.join("no-such-folder").join("x.zip")).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_dialog_suggests_a_name_with_the_start_time() {
        assert_eq!(
            suggested_zip_name(Path::new("/logs/20261212_003012")),
            "wifi-wabbit-20261212_003012.zip"
        );
    }

    #[test]
    fn dos_time_packs_local_time_in_two_second_steps() {
        let ms = crate::localtime::millis_of(2026, 12, 12, 0, 30, 13);
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64);
        let (time, date) = dos_time(t);
        assert_eq!(date, ((2026 - 1980) << 9) | (12 << 5) | 12);
        assert_eq!(time, (30 << 5) | 6);
        assert_eq!(dos_time(SystemTime::UNIX_EPOCH).1 >> 9, 0); // clamped to 1980
    }
}
