//! Salvage for a personal vault that cannot be replayed normally. Records
//! authenticate individually; their completeness and commit order are unknown.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_vault::attachment::{Attachment, RescueCopy, Stored};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::header::{Kind, Unlocked};
use fastnotes_vault::open::Layout;
use fastnotes_vault::segment::{rescue_file, rescue_segment, Record, RecordKind};
use fastnotes_vault::{ErrorKind, Result};

use super::{attachments, new_id, parsed, Library};
use crate::{Note, Object, Personal, Settings, Shelf};

// The source may contain several copies of an entire vault. Cap both payload
// and bookkeeping. A refusal is preferable to silently dropping later versions.
const MAX_BYTES: u64 = 512 << 20;
const MAX_RECORDS: usize = 500_000;
const MAX_FILES: usize = 100_000;
// Flush after 8 MiB. Even adding a final 16 MiB sealed record plus framing
// and Commit stays well below MAX_TRANSACTION (256 MiB).
const BATCH: u64 = 8 << 20;

fn check_capacity(bytes: u64, records: usize, files: usize) -> Result<()> {
    if bytes > MAX_BYTES || records > MAX_RECORDS || files > MAX_FILES {
        return Err(ErrorKind::TooLarge.into());
    }
    Ok(())
}

/// Compare resolved roots before creating the destination and again before
/// writing. Disk callers must resolve filesystem aliases first. Outside
/// Windows, components of these resolved paths are compared case-sensitively.
pub fn separate_roots(a: &Path, b: &Path) -> bool {
    if a.is_absolute() != b.is_absolute()
        || a.components()
            .chain(b.components())
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        let (Some(a), Some(b)) = (windows_parts(a), windows_parts(b)) else {
            return false;
        };
        !a.starts_with(&b) && !b.starts_with(&a)
    }
    #[cfg(not(windows))]
    {
        !a.starts_with(b) && !b.starts_with(a)
    }
}

// Layout::new places the outside header and rollback mark in the
// same directory. Keep both target directories outside both sources.
fn separate_layouts(target: &Layout, source: &Layout) -> bool {
    let (Some(out), Some(original)) = (target.mark.parent(), source.mark.parent()) else {
        return false;
    };
    [target.root.as_path(), out]
        .iter()
        .all(|dir| separate_roots(dir, &source.root) && separate_roots(dir, original))
}

// canonicalize() may return a verbatim drive prefix. Compare components,
// never text prefixes, and reject ambiguous or non-local roots.
#[cfg(windows)]
fn windows_parts(path: &Path) -> Option<Vec<String>> {
    use std::path::Prefix;

    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::Prefix(prefix) if path.is_absolute() => match prefix.kind() {
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                    parts.push(format!("{}:", char::from(drive).to_ascii_uppercase()));
                }
                _ => return None,
            },
            Component::RootDir if path.is_absolute() => {}
            Component::Normal(name) => {
                let name = name.to_str()?;
                if name.ends_with(['.', ' ']) || name.contains([':', '/', '\\']) {
                    return None;
                }
                parts.push(name.to_uppercase());
            }
            _ => return None,
        }
    }
    Some(parts)
}

#[test]
fn rescue_requires_disjoint_normalized_vault_roots() {
    let root = Path::new("notes/vault");
    assert!(separate_roots(root, Path::new("notes/vault-backup")));
    for path in [
        "notes",
        "notes/vault",
        "notes/vault/new",
        "elsewhere/../notes/vault",
    ] {
        assert!(!separate_roots(root, Path::new(path)));
        assert!(!separate_roots(Path::new(path), root));
    }
}

#[cfg(windows)]
#[test]
fn rescue_compares_windows_drive_names_before_accepting_the_destination() {
    let root = Path::new(r"C:\Notes\vault");
    for path in [
        r"c:\NOTES",
        r"\\?\C:\Notes\VAULT",
        r"\\?\c:\Notes\vault\more",
        r"C:\notes\Vault\more",
    ] {
        assert!(!separate_roots(root, Path::new(path)));
        assert!(!separate_roots(Path::new(path), root));
    }
    assert!(!separate_roots(Path::new(r"\vault"), Path::new("vault")));
    assert!(!separate_roots(Path::new(r"C:vault"), Path::new("vault")));
    assert!(separate_roots(root, Path::new(r"\\?\C:\Notes\vault-2")));
    assert!(separate_roots(root, Path::new(r"D:\Notes\vault")));
}

#[test]
fn rescue_capacity_includes_the_last_record_and_its_attachments() {
    assert!(check_capacity(MAX_BYTES, MAX_RECORDS, MAX_FILES).is_ok());
    for result in [
        check_capacity(MAX_BYTES + 1, 1, 0),
        check_capacity(1, MAX_RECORDS + 1, 0),
        check_capacity(1, 1, MAX_FILES + 1),
    ] {
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::TooLarge));
    }
    let mut full = Gathered {
        bytes: MAX_BYTES,
        ..Gathered::default()
    };
    let next = Record {
        kind: RecordKind::Delete,
        object: [1; 16],
        object_generation: 1,
        time_ms: 1,
        version: None,
        attachments: Vec::new(),
        content: Default::default(),
    };
    let added = full.keep(&Personal::new(Id([4; 16])), next);
    assert!(matches!(added, Err(e) if e.kind == ErrorKind::TooLarge));
    assert!(full.records.is_empty());
}

/// Counts describe the material that survived, never the amount lost.
#[derive(Debug, Default)]
pub struct Report {
    /// Distinct readable object versions, including history, excluding deletes.
    pub versions: usize,
    /// Files copied and verified in the new vault.
    pub files: usize,
    /// Referenced files that could not be brought across.
    pub missing_files: usize,
    /// Of the omitted files, how many failed with a source I/O error.
    pub unreadable_files: usize,
    /// Of the omitted files, how many claim a later format.
    pub newer_files: usize,
    /// Attachment ids for which the surviving references disagree on length.
    pub length_conflicts: usize,
    /// Segments with a gap, an unreadable header or a read failure.
    pub damaged_segments: usize,
    /// Segment headers claiming a newer format, possibly due to damage.
    pub newer_segments: usize,
    /// Whether no current segment could be read with a verified header.
    pub no_live: bool,
    /// Directories that could not be listed. Their file counts are unknown.
    pub unreadable_dirs: usize,
    /// Segments that could not be fully scanned because of a read error or budget.
    pub limited: usize,
    /// Times a record could not be parsed, including repeated bad copies.
    pub rejected: usize,
    /// Additional distinct records for the same object and generation.
    pub conflicts: usize,
    /// The only usable vault header was the external copy.
    pub outside: bool,
}

#[test]
fn a_rescue_with_no_known_omissions_still_warns_of_possible_gaps() {
    let report = Report {
        versions: 1,
        ..Report::default()
    };
    let words = report.summary();
    assert!(words.contains("可能有缺損"));
    assert!(words.contains("請保留原庫"));
    assert!(words.contains("未帶回附件 0"));
    assert!(!words.contains("個缺損分段"));
}

#[test]
fn omitted_attachments_say_which_ones_may_be_retried() {
    let mut report = Report::default();
    for kind in [
        ErrorKind::NotFound,
        ErrorKind::Io,
        ErrorKind::Damaged,
        ErrorKind::NewerVersion,
    ] {
        report.skipped_file(kind);
    }
    let words = report.summary();
    assert!(words.contains("未帶回附件 4"));
    assert!(words.contains("1 個附件讀取失敗"));
    assert!(words.contains("1 個附件標示新版"));
}

impl Report {
    fn skipped_file(&mut self, why: ErrorKind) {
        self.missing_files += 1;
        match why {
            ErrorKind::Io => self.unreadable_files += 1,
            ErrorKind::NewerVersion => self.newer_files += 1,
            _ => {}
        }
    }

    /// Also kept encrypted in the new vault, with no path or original content.
    pub fn summary(&self) -> String {
        let mut words = format!(
            "救援結果未驗證，可能有缺損、舊版、已刪除或未存完的內容。請保留原庫。不含未併入的速記與團隊資料。救出 {} 筆物件版本、{} 個附件。略過記錄 {} 次，未帶回附件 {}。",
            self.versions, self.files, self.rejected, self.missing_files
        );
        if self.unreadable_files != 0 {
            words.push_str(&format!(
                "其中 {} 個附件讀取失敗，可在原庫能正常讀取後重試。",
                self.unreadable_files
            ));
        }
        if self.newer_files != 0 {
            words.push_str(&format!(
                "其中 {} 個附件標示新版，請更新程式後重試。",
                self.newer_files
            ));
        }
        if self.no_live {
            words.push_str("找不到現用分段，缺損總數不明。");
        }
        let dirs = self.unreadable_dirs;
        if dirs != 0 {
            words.push_str(&format!("有 {dirs} 個資料夾無法讀取。"));
        }
        let damaged = self.damaged_segments;
        if damaged != 0 {
            words.push_str(&format!("掃描時發現 {damaged} 個缺損分段。"));
        }
        let newer = self.newer_segments;
        if newer != 0 {
            words.push_str(&format!("略過 {newer} 個標示新版的分段。"));
        }
        let lengths = self.length_conflicts;
        if lengths != 0 {
            words.push_str(&format!("{lengths} 個附件的長度記載不一。"));
            words.push_str("部分版本可能無法開啟。");
        }
        if self.limited != 0 {
            words.push_str(&format!("有 {} 個分段未掃完。", self.limited));
        }
        if self.conflicts != 0 {
            words.push_str(&format!(
                "同一世代有 {} 筆衝突，請核對舊版本。",
                self.conflicts
            ));
        }
        if self.outside {
            words.push_str("使用庫外標頭，原庫密碼可能較舊。");
        }
        words
    }
}

// A Delete follows any Put of the same generation. Ties among different
// copies are stable across directory order, without claiming to know a winner.
#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Version {
    id: Id,
    generation: u64,
    deleted: bool,
    time_ms: u64,
    content: [u8; 32],
}

// Once two versions disagree, a later one cannot settle the question.
// In that case rely on the actual file and authenticate every chunk.
#[derive(Default)]
enum FileLength {
    #[default]
    Unknown,
    Known(u64),
    Conflict,
}

impl FileLength {
    fn include(&mut self, len: u64) {
        match self {
            Self::Unknown => *self = Self::Known(len),
            Self::Known(old) if *old != len => *self = Self::Conflict,
            _ => {}
        }
    }
}

#[derive(Default)]
struct Gathered {
    records: BTreeMap<Version, Record>,
    files: BTreeMap<Id, FileLength>,
    bytes: u64,
    report: Report,
}

impl Gathered {
    fn keep(&mut self, owner: &Personal, mut record: Record) -> Result<()> {
        let id = Id(record.object);
        if id == Settings::id() {
            return Ok(());
        }
        let deleted = record.kind == RecordKind::Delete;
        if record.version.is_some()
            || record.object_generation == 0
            || (deleted && (!record.content.is_empty() || !record.attachments.is_empty()))
        {
            self.report.rejected += 1;
            return Ok(());
        }
        let key = Version {
            id,
            generation: record.object_generation,
            deleted,
            time_ms: record.time_ms,
            content: *blake3::hash(&record.content).as_bytes(),
        };
        if self.records.contains_key(&key) {
            return Ok(());
        }
        if !deleted {
            let Ok((_, Some(object))) = owner.read(id, &record.content) else {
                self.report.rejected += 1;
                return Ok(());
            };
            // Never reinstate previous backup locations or team credentials.
            if object.is_inner() {
                return Ok(());
            }
            let Ok(document) = parsed(&object) else {
                self.report.rejected += 1;
                return Ok(());
            };
            let ids = attachments(Some(&object), document.as_ref());
            record.attachments = ids.iter().map(|id| id.0).collect();
            for id in ids {
                self.files.entry(id).or_default();
            }
            if let Object::Note(note) = &object {
                for file in &note.files {
                    self.files.entry(file.id).or_default().include(file.len);
                }
            }
            self.report.versions += 1;
        }
        self.bytes = self.bytes.saturating_add(record.stored_len());
        check_capacity(self.bytes, self.records.len() + 1, self.files.len())?;
        self.records.insert(key, record);
        Ok(())
    }
}

/// An authenticated source and the versions that could be read. No ordinary
/// opening, repair, cleanup or write operation is performed on the source.
pub struct Rescue<'a, S> {
    disk: &'a mut S,
    layout: &'a Layout,
    unlocked: &'a Unlocked,
    found: Gathered,
}

impl<'a, S: Disk> Rescue<'a, S> {
    /// Scan before creating any destination. A delete alone cannot recover data.
    pub fn read(disk: &'a mut S, layout: &'a Layout, unlocked: &'a Unlocked) -> Result<Self> {
        if unlocked.header.kind() != Kind::Personal {
            return Err(ErrorKind::Damaged.into());
        }
        if unlocked.copies.newer_version {
            return Err(ErrorKind::NewerVersion.into());
        }
        let vault = unlocked.header.vault();
        let owner = Personal::new(Id(vault));
        let mut found = Gathered::default();
        let mut read_error = None;
        found.report.outside = unlocked.copies.only_outside;
        found.report.no_live = true;
        for folder in [&layout.live, &layout.hist, &layout.recovered] {
            let paths = match disk.list(folder) {
                Ok(paths) => paths,
                Err(e) if e.kind == ErrorKind::NotFound => continue,
                Err(e) if e.kind == ErrorKind::Io => {
                    found.report.unreadable_dirs += 1;
                    read_error.get_or_insert(e);
                    continue;
                }
                Err(e) => return Err(e),
            };
            for path in paths {
                if !rescue_file(&path, folder == &layout.recovered) {
                    continue;
                }
                let scan = rescue_segment(disk, &path, &unlocked.key, &vault, |r| {
                    found.keep(&owner, r)
                });
                match scan {
                    Ok(scan) => {
                        if folder == &layout.live {
                            found.report.no_live = false;
                        }
                        found.report.damaged_segments += usize::from(scan.damaged);
                        if scan.read_failed {
                            read_error.get_or_insert(ErrorKind::Io.into());
                        }
                        found.report.limited += usize::from(scan.limited || scan.read_failed);
                    }
                    // Segment versions are read before authentication. One
                    // damaged version field must not hide unrelated records.
                    Err(e) if e.kind == ErrorKind::NewerVersion => {
                        found.report.newer_segments += 1;
                    }
                    Err(e)
                        if matches!(
                            e.kind,
                            ErrorKind::Damaged | ErrorKind::Io | ErrorKind::NotFound
                        ) =>
                    {
                        if e.kind == ErrorKind::Io {
                            read_error.get_or_insert(e);
                            found.report.limited += 1;
                        }
                        found.report.damaged_segments += 1;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        if found.report.versions == 0 {
            if let Some(error) = read_error {
                return Err(error);
            }
            if found.report.newer_segments != 0 {
                return Err(ErrorKind::NewerVersion.into());
            }
            if found.report.limited != 0 {
                return Err(ErrorKind::TooLarge.into());
            }
            return Err(ErrorKind::Unusable.into());
        }
        Ok(Self {
            disk,
            layout,
            unlocked,
            found,
        })
    }

    /// The caller can reserve and hold these directories before any copy.
    /// The first byte of each id selects one of at most 256 folders.
    pub fn attachment_folders<D: Disk>(&self, target: &Library<D>) -> BTreeSet<PathBuf> {
        self.found
            .files
            .keys()
            .filter_map(|id| {
                let file = fastnotes_vault::attachment::path(&target.layout, &id.0);
                file.parent().map(Path::to_path_buf)
            })
            .collect()
    }

    /// Consume a freshly created library. The caller must reopen it before
    /// reporting success: its in-memory index is deliberately never published.
    pub fn write<D: Disk>(
        self,
        mut target: Library<D>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<Report> {
        if target.header().kind() != Kind::Personal
            || target.header().vault() == self.unlocked.header.vault()
            || !separate_layouts(&target.layout, self.layout)
            || !target.places.is_empty()
            || target.opened.position.transaction != 1
            || target.writes()
        {
            return Err(ErrorKind::Exists.into());
        }
        // Never publish even one batch to a target an older application can
        // open without understanding the warning.
        if !target.header().rescue_format() {
            return Err(ErrorKind::Unusable.into());
        }
        target.start_writing(false, clock)?;
        let Gathered {
            records,
            files,
            mut report,
            ..
        } = self.found;
        for (id, len) in files {
            if matches!(len, FileLength::Conflict) {
                report.length_conflicts += 1;
            }
            let file = match len {
                FileLength::Known(len) => Attachment::open(
                    self.disk,
                    self.layout,
                    self.unlocked,
                    &Stored { id: id.0, len },
                ),
                FileLength::Unknown | FileLength::Conflict => {
                    Attachment::for_rescue(self.disk, self.layout, self.unlocked, id.0)
                }
            };
            let file = match file {
                Ok(file) => file,
                Err(e)
                    if matches!(
                        e.kind,
                        ErrorKind::Damaged
                            | ErrorKind::NotFound
                            | ErrorKind::Io
                            | ErrorKind::NewerVersion
                    ) =>
                {
                    report.skipped_file(e.kind);
                    continue;
                }
                Err(e) => return Err(e),
            };
            let stored = file.rescue_into(
                self.disk,
                &mut target.disk,
                &target.layout,
                &target.unlocked,
                rng,
            )?;
            match stored {
                RescueCopy::Saved(_) => report.files += 1,
                RescueCopy::Skipped(kind) => report.skipped_file(kind),
            }
        }
        let writer = target.writer.as_mut().ok_or(ErrorKind::ReadOnly)?;
        // No committed content may outlive an interruption without the warning.
        // Never import the source settings, including its backup path.
        let warning = Record {
            kind: RecordKind::Put,
            object: Settings::id().0,
            object_generation: 1,
            time_ms: clock.now_ms(),
            version: None,
            attachments: Vec::new(),
            content: Object::Settings(Settings {
                backups: String::new(),
                rescued: true,
            })
            .to_bytes()
            .map_err(|_| ErrorKind::TooLarge)?,
        };
        let mut size = warning.stored_len();
        let mut batch = vec![warning];
        let mut previous = None;
        let mut generation = 0;
        let report_id = new_id(rng)?;
        if report_id == Settings::id() {
            return Err(ErrorKind::Exists.into());
        }
        for (key, mut record) in records {
            if key.id == report_id {
                return Err(ErrorKind::Exists.into());
            }
            if previous == Some((key.id, key.generation)) {
                report.conflicts += 1;
            }
            if previous.is_none_or(|(id, _)| id != key.id) {
                if key.deleted {
                    continue; // No earlier state to keep in the recycle bin.
                }
                generation = 0;
            }
            // Replay accepts successive deletes, e.g. with intervening data
            // missing. Keeping them preserves the last known deletion time.
            previous = Some((key.id, key.generation));
            generation += 1;
            record.object_generation = generation;
            size += record.stored_len();
            batch.push(record);
            if size >= BATCH {
                writer.commit(&mut target.disk, &target.unlocked.key, &batch, clock, rng)?;
                batch.clear();
                size = 0;
            }
        }
        let mut note = Note::new(clock.now_ms());
        note.title = "救援說明（未驗證）".into();
        note.text = report.summary();
        note.sensitive = true;
        batch.push(Record {
            kind: RecordKind::Put,
            object: report_id.0,
            object_generation: 1,
            time_ms: note.created_ms,
            version: None,
            attachments: Vec::new(),
            content: Object::Note(Box::new(note))
                .to_bytes()
                .map_err(|_| ErrorKind::TooLarge)?,
        });
        writer.commit(&mut target.disk, &target.unlocked.key, &batch, clock, rng)?;
        target.save_mark()?;
        Ok(report)
    }
}
