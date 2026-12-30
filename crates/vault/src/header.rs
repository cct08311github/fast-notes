//! The vault header `vault.hdr`, its copies, and the order they are rewritten
//! in (§2, §3). The byte layout is in §13.

use std::path::{Path, PathBuf};

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::disk::Disk;
use crate::env::Rng;
use crate::error::disk_failed;
use crate::keys::{self, Argon2Params, MasterKey, Password, Purpose, Secret};
use crate::quick::Quick;
use crate::recovery::RecoveryKey;
use crate::seal::public;
use crate::{Error, ErrorKind, Id, Result, FORMAT_VERSION};

const MAGIC: &[u8; 4] = b"FNVH";
/// Only newly rescued personal vaults and their backup lists use v2.
/// A distinct kind keeps a damaged v1 version word from looking like one.
pub(crate) const RESCUE_VERSION: u16 = 2;
const RESCUE_KIND: u8 = 3;
const FIXED: usize = 64;
const SLOT: usize = 109;
const MAC: usize = 32;
/// Every header file has this length, so a rewrite never has to shrink one.
pub const HEADER_LEN: usize = FIXED + 2 * SLOT + MAC;

const SLOT_PASSWORD: u8 = 1;
const SLOT_RECOVERY: u8 = 2;

/// Personal vaults are opened by their slots; a team's local vault has none and
/// its key is an object in the personal vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Opened by password or recovery key.
    Personal,
    /// A local copy of a team space.
    Team,
}

/// The wrapped master key and what is needed to unwrap it. Nothing in it is
/// secret.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Slot {
    kind: u8,
    created: u64,
    /// All zero in the recovery slot.
    params: Argon2Params,
    salt: [u8; 16],
    nonce: [u8; 24],
    wrapped: [u8; 48],
}

const NO_PARAMS: Argon2Params = Argon2Params {
    memory_kib: 0,
    passes: 0,
    lanes: 0,
};

impl Slot {
    /// Vault id, slot kind, KDF parameters, format version, the header
    /// generation the slot was made at.
    fn aad(&self, header: &Header) -> Vec<u8> {
        let mut aad = Vec::with_capacity(55);
        aad.extend_from_slice(&header.vault);
        aad.push(self.kind);
        self.put_params(&mut aad);
        aad.extend_from_slice(&header.version.to_le_bytes());
        aad.extend_from_slice(&self.created.to_le_bytes());
        aad
    }

    fn open(&self, kek: &Secret, header: &Header) -> Result<MasterKey> {
        keys::unwrap(kek, &self.nonce, &self.aad(header), &self.wrapped)
    }

    fn put_params(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.params.memory_kib.to_le_bytes());
        out.extend_from_slice(&self.params.passes.to_le_bytes());
        out.extend_from_slice(&self.params.lanes.to_le_bytes());
        out.extend_from_slice(&self.salt);
    }
}

/// A header as read or about to be written. Holds no secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct Header {
    version: u16,
    kind: Kind,
    vault: Id,
    generation: u64,
    /// For locked quick notes (§8); all zero for a team.
    inbox_key: [u8; 32],
    password: Option<Slot>,
    recovery: Option<Slot>,
    /// The HMAC as read or as computed.
    mac: [u8; 32],
}

impl std::fmt::Debug for Header {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Header")
    }
}

/// Takes the next `N` bytes.
fn take<const N: usize>(from: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = from
        .split_first_chunk::<N>()
        .ok_or(Error::new(ErrorKind::Damaged))?;
    *from = rest;
    Ok(*head)
}

fn mac_of(mk: &MasterKey, vault: &Id) -> Result<Hmac<Sha256>> {
    let key: Secret = keys::sub_key(mk, vault, Purpose::Header, vault)?;
    <Hmac<Sha256> as Mac>::new_from_slice(&*key).map_err(|_| ErrorKind::Damaged.into())
}

impl Header {
    /// A reader that cannot keep the rescue warning must refuse this vault.
    pub fn rescue_format(&self) -> bool {
        self.version == RESCUE_VERSION
    }

    pub(crate) fn version(&self) -> u16 {
        self.version
    }

    /// The vault's id.
    pub fn vault(&self) -> Id {
        self.vault
    }
    /// The header generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Personal or team.
    pub fn kind(&self) -> Kind {
        self.kind
    }
    /// The settings of the password slot.
    pub fn password_params(&self) -> Option<Argon2Params> {
        self.password.map(|s| s.params)
    }

    /// What quick notes are sealed for while the vault is locked.
    pub fn inbox_key(&self) -> Option<[u8; 32]> {
        (self.inbox_key != [0; 32]).then_some(self.inbox_key)
    }

    /// What opens them.
    pub(crate) fn inbox_secret(&self, mk: &MasterKey) -> Result<Secret> {
        keys::sub_key(mk, &self.vault, Purpose::Inbox, &self.vault)
    }

    /// Everything the HMAC covers.
    fn body(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.push(match self.kind {
            Kind::Personal if self.rescue_format() => RESCUE_KIND,
            Kind::Personal => 1,
            Kind::Team => 2,
        });
        let slots: Vec<&Slot> = self.password.iter().chain(self.recovery.iter()).collect();
        out.push(slots.len() as u8);
        out.extend_from_slice(&self.vault);
        out.extend_from_slice(&self.generation.to_le_bytes());
        out.extend_from_slice(&self.inbox_key);
        for slot in slots {
            out.push(slot.kind);
            out.extend_from_slice(&slot.created.to_le_bytes());
            slot.put_params(&mut out);
            out.extend_from_slice(&slot.nonce);
            out.extend_from_slice(&slot.wrapped);
        }
        // The area of an absent slot is zero.
        out.resize(FIXED + 2 * SLOT, 0);
        out
    }

    /// The bytes of the file.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.body();
        out.extend_from_slice(&self.mac);
        out
    }

    fn seal(&mut self, mk: &MasterKey) -> Result<()> {
        let mut mac = mac_of(mk, &self.vault)?;
        mac.update(&self.body());
        self.mac = mac.finalize().into_bytes().into();
        Ok(())
    }

    /// Whether the HMAC holds under this key.
    fn verify(&self, mk: &MasterKey) -> Result<()> {
        let mut mac = mac_of(mk, &self.vault)?;
        mac.update(&self.body());
        mac.verify_slice(&self.mac)
            .map_err(|_| ErrorKind::WrongSecretOrDamaged.into())
    }

    /// Reads the layout. Nothing is authenticated yet.
    pub fn parse(bytes: &[u8]) -> Result<Header> {
        let damaged = || Error::new(ErrorKind::Damaged);
        let mut rest = bytes;
        if take::<4>(&mut rest)? != *MAGIC {
            return Err(damaged());
        }
        let version = u16::from_le_bytes(take(&mut rest)?);
        match version {
            FORMAT_VERSION => {}
            RESCUE_VERSION if rest.first() == Some(&RESCUE_KIND) => {}
            v if v > FORMAT_VERSION => return Err(ErrorKind::NewerVersion.into()),
            _ => return Err(damaged()),
        }
        if bytes.len() != HEADER_LEN {
            return Err(damaged());
        }
        let kind = match (version, take::<1>(&mut rest)?) {
            (FORMAT_VERSION, [1]) | (RESCUE_VERSION, [RESCUE_KIND]) => Kind::Personal,
            (FORMAT_VERSION, [2]) => Kind::Team,
            _ => return Err(damaged()),
        };
        let [count] = take::<1>(&mut rest)?;
        if count > 2 || (kind == Kind::Personal) != (count > 0) {
            return Err(damaged());
        }
        let mut header = Header {
            version,
            kind,
            vault: take(&mut rest)?,
            generation: u64::from_le_bytes(take(&mut rest)?),
            inbox_key: take(&mut rest)?,
            password: None,
            recovery: None,
            mac: [0; 32],
        };
        for _ in 0..count {
            let [slot_kind] = take::<1>(&mut rest)?;
            let slot = Slot {
                kind: slot_kind,
                created: u64::from_le_bytes(take(&mut rest)?),
                params: Argon2Params {
                    memory_kib: u32::from_le_bytes(take(&mut rest)?),
                    passes: u32::from_le_bytes(take(&mut rest)?),
                    lanes: u32::from_le_bytes(take(&mut rest)?),
                },
                salt: take(&mut rest)?,
                nonce: take(&mut rest)?,
                wrapped: take(&mut rest)?,
            };
            if slot.created > header.generation {
                return Err(damaged());
            }
            // Password first, then recovery, each at most once.
            match slot.kind {
                SLOT_PASSWORD if header.password.is_none() && header.recovery.is_none() => {
                    header.password = Some(slot)
                }
                SLOT_RECOVERY
                    if header.recovery.is_none()
                        && slot.params == NO_PARAMS
                        && slot.salt == [0; 16] =>
                {
                    header.recovery = Some(slot)
                }
                _ => return Err(damaged()),
            }
        }
        for _ in count..2 {
            if take::<SLOT>(&mut rest)? != [0; SLOT] {
                return Err(damaged());
            }
        }
        header.mac = take(&mut rest)?;
        Ok(header)
    }
}

/// A newly made header with its master key, not yet on disk. The first segment
/// is to be written before the header (§2).
#[derive(Debug)]
pub struct Unlocked {
    /// The header.
    pub header: Header,
    /// The master key.
    pub key: MasterKey,
    /// What the other copies looked like when this one was chosen.
    pub copies: Copies,
}

impl Unlocked {
    /// The same again, for a thread of its own.
    pub fn again(&self) -> Unlocked {
        Unlocked {
            header: self.header.clone(),
            key: MasterKey(self.key.0.clone()),
            copies: self.copies,
        }
    }
}

/// What the user must hear about the copies of a header (§14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Copies {
    /// A copy was written by a newer version: open for reading only, and
    /// leave every copy as it is.
    pub newer_version: bool,
    /// Neither copy in the vault folder could be used.
    pub only_outside: bool,
    /// The outside copy is of a later generation than the one chosen.
    pub outside_ahead: bool,
    /// A copy in the vault folder is there but cannot be used.
    pub damaged: bool,
    /// A copy is older than the one chosen, so that what the password was before opens
    /// the vault as well.
    pub behind: bool,
    /// The vault was opened with that older password.
    pub old_password: bool,
    /// Only the outside copy opened, and a copy in the vault folder is older than it:
    /// the folder may have been put back to an earlier state.
    pub folder_behind: bool,
    /// A copy is missing or cannot be used, and can be written again.
    pub lacking: bool,
    /// A copy could not be read for now. It might be the newest, so none is written.
    pub unreadable: bool,
}

fn password_slot(
    header: &Header,
    password: &Password,
    params: Argon2Params,
    physical_memory: u64,
    mk: &MasterKey,
    rng: &mut impl Rng,
) -> Result<Slot> {
    let mut slot = Slot {
        kind: SLOT_PASSWORD,
        created: header.generation,
        params,
        salt: [0; 16],
        nonce: [0; 24],
        wrapped: [0; 48],
    };
    rng.fill(&mut slot.salt)?;
    rng.fill(&mut slot.nonce)?;
    let kek = keys::password_kek(password, &slot.salt, params, physical_memory)?;
    slot.wrapped = keys::wrap(&kek, &slot.nonce, &slot.aad(header), mk)?;
    Ok(slot)
}

/// Makes a personal vault's header: new master key, password slot and recovery
/// slot. The recovery key is returned once, to be shown and written down.
pub fn new_personal(
    password: &str,
    params: Argon2Params,
    physical_memory: u64,
    rng: &mut impl Rng,
) -> Result<(Unlocked, RecoveryKey)> {
    personal(FORMAT_VERSION, password, params, physical_memory, rng)
}

/// Make a separate personal vault for unverified content. Old readers
/// must stop before opening the notes or restoring one of their backups.
pub fn new_rescue(
    password: &str,
    params: Argon2Params,
    physical_memory: u64,
    rng: &mut impl Rng,
) -> Result<(Unlocked, RecoveryKey)> {
    personal(RESCUE_VERSION, password, params, physical_memory, rng)
}

fn personal(
    version: u16,
    password: &str,
    params: Argon2Params,
    physical_memory: u64,
    rng: &mut impl Rng,
) -> Result<(Unlocked, RecoveryKey)> {
    let password = Password::new_master(password)?;
    params.check(physical_memory)?;
    let key = MasterKey::random(rng)?;
    let mut vault = Id::default();
    rng.fill(&mut vault)?;
    build_personal(version, key, vault, &password, params, physical_memory, rng)
}

/// As [`new_personal`] with a chosen key and id, for tests and vectors.
#[cfg(feature = "test-hooks")]
pub fn new_personal_for_test(
    key: MasterKey,
    vault: Id,
    password: &str,
    params: Argon2Params,
    physical_memory: u64,
    rng: &mut impl Rng,
) -> Result<(Unlocked, RecoveryKey)> {
    let password = Password::new_master(password)?;
    build_personal(
        FORMAT_VERSION,
        key,
        vault,
        &password,
        params,
        physical_memory,
        rng,
    )
}

fn build_personal(
    version: u16,
    key: MasterKey,
    vault: Id,
    password: &Password,
    params: Argon2Params,
    physical_memory: u64,
    rng: &mut impl Rng,
) -> Result<(Unlocked, RecoveryKey)> {
    let mut header = Header {
        version,
        kind: Kind::Personal,
        vault,
        generation: 1,
        inbox_key: [0; 32],
        password: None,
        recovery: None,
        mac: [0; 32],
    };
    header.password = Some(password_slot(
        &header,
        password,
        params,
        physical_memory,
        &key,
        rng,
    )?);
    let recovery_key = RecoveryKey::random(rng)?;
    let mut slot = Slot {
        kind: SLOT_RECOVERY,
        created: header.generation,
        params: NO_PARAMS,
        salt: [0; 16],
        nonce: [0; 24],
        wrapped: [0; 48],
    };
    rng.fill(&mut slot.nonce)?;
    slot.wrapped = keys::wrap(
        &recovery_key.kek(&vault)?,
        &slot.nonce,
        &slot.aad(&header),
        &key,
    )?;
    header.recovery = Some(slot);
    header.inbox_key = public(&*header.inbox_secret(&key)?);
    header.seal(&key)?;
    let copies = Copies::default();
    let unlocked = Unlocked {
        header,
        key,
        copies,
    };
    Ok((unlocked, recovery_key))
}

/// Makes a team's local vault: a new key and a header without slots.
pub fn new_team(rng: &mut impl Rng) -> Result<Unlocked> {
    let key = MasterKey::random(rng)?;
    let mut vault = Id::default();
    rng.fill(&mut vault)?;
    let mut header = Header {
        version: FORMAT_VERSION,
        kind: Kind::Team,
        vault,
        generation: 1,
        inbox_key: [0; 32],
        password: None,
        recovery: None,
        mac: [0; 32],
    };
    header.seal(&key)?;
    Ok(Unlocked {
        header,
        key,
        copies: Copies::default(),
    })
}

/// Where the copies of a header are.
#[derive(Clone, Debug)]
pub struct HeaderPaths {
    /// `vault.hdr`.
    pub first: PathBuf,
    /// `vault.hdr2`.
    pub second: PathBuf,
    /// The third copy, outside the vault folder.
    pub outside: PathBuf,
}

/// The header in one file; reads at most one byte more than a header has.
fn read_copy<D: Disk>(disk: &mut D, path: &Path) -> Result<Header> {
    let file = disk.open_to_read(path)?;
    let mut bytes = [0u8; HEADER_LEN + 1];
    let n = disk.read_at(&file, 0, &mut bytes)?;
    Header::parse(bytes.get(..n).unwrap_or_default())
}

/// The copies as read: first, second, outside.
fn read_copies<D: Disk>(disk: &mut D, paths: &HeaderPaths) -> [Result<Header>; 3] {
    [&paths.first, &paths.second, &paths.outside].map(|path| read_copy(disk, path))
}

fn is_newer(copy: &Result<Header>) -> bool {
    matches!(copy, Err(e) if e.kind == ErrorKind::NewerVersion)
}

/// The key for quick notes that all copies of a header have, without anything to vouch for
/// it. There is none if they do not agree.
pub(crate) fn claimed_inbox_key<D: Disk>(disk: &mut D, paths: &HeaderPaths) -> Option<[u8; 32]> {
    let copies = read_copies(disk, paths);
    if copies.iter().any(is_newer) {
        return None;
    }
    let mut keys = copies.iter().flatten().map(Header::inbox_key);
    let first = keys.next()??;
    keys.all(|key| key == Some(first)).then_some(first)
}

/// Tries the secret on the copies in the vault folder, newest first, and on the
/// outside one only when neither works; the header is then the newest copy in
/// the folder that holds under the key, unless none of those is newer than the
/// outside one that was opened.
fn choose<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    mut open: impl FnMut(&Header) -> Result<MasterKey>,
) -> Result<Unlocked> {
    let found = read_copies(disk, paths);
    let mut copies = Copies {
        newer_version: found.iter().any(is_newer),
        ..Copies::default()
    };
    // A copy that cannot be read might be the newest one: then none is written anew.
    let errors = || found.iter().filter_map(|c| c.as_ref().err());
    let unread = errors().find(|e| {
        !matches!(
            e.kind,
            ErrorKind::NotFound | ErrorKind::Damaged | ErrorKind::NewerVersion
        )
    });
    let unreadable = unread.is_some();
    let mut failure = Error::new(ErrorKind::NotFound);
    if copies.newer_version {
        failure = ErrorKind::NewerVersion.into();
    } else if let Some(e) = unread.or_else(|| errors().find(|e| e.kind != ErrorKind::NotFound)) {
        // What cannot be read says more than what is damaged: it may be read later.
        failure = *e;
    }
    let missing = found
        .iter()
        .any(|c| matches!(c, Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Damaged)));
    copies.unreadable = unreadable;
    let parsed: Vec<Header> = found.iter().flatten().cloned().collect();
    let lacking =
        |key: &MasterKey| !unreadable && (missing || parsed.iter().any(|h| h.verify(key).is_err()));
    let mut short_of_memory = None;
    let [first, second, outside] = found;
    let mut inside = Vec::new();
    for copy in [first, second] {
        match copy {
            Ok(header) => inside.push(header),
            Err(e) => {
                copies.damaged |= !matches!(e.kind, ErrorKind::NotFound | ErrorKind::NewerVersion);
            }
        }
    }
    inside.sort_by_key(|h| std::cmp::Reverse(h.generation));
    let outside = outside.ok();
    let mut key = None;
    for header in &inside {
        match open(header).and_then(|key| header.verify(&key).map(|()| key)) {
            Ok(found) => {
                key = Some((found, header.generation));
                break;
            }
            Err(e) if refused(&e) => failure = e,
            // Another copy may ask for less.
            Err(e) if e.kind == ErrorKind::OutOfMemory => short_of_memory = Some(e),
            Err(e) => return Err(e),
        }
    }
    if let Some((key, opened)) = key {
        // The secret may be the old password on an older copy; the newest copy
        // under the same key is still the header of this vault.
        let mut chosen = None;
        for header in inside {
            if header.verify(&key).is_err() {
                copies.damaged = true;
            } else if chosen.is_none() {
                copies.old_password = opened < header.generation;
                chosen = Some(header);
            } else if let Some(chosen) = &chosen {
                copies.behind |= header.generation < chosen.generation;
            }
        }
        let header = chosen.ok_or(ErrorKind::Damaged)?;
        if let Some(outside) = outside.filter(|outside| outside.verify(&key).is_ok()) {
            copies.outside_ahead = outside.generation > header.generation;
            copies.behind |= outside.generation < header.generation;
        }
        copies.lacking = lacking(&key);
        return Ok(Unlocked {
            header,
            key,
            copies,
        });
    }
    let header = outside.ok_or(short_of_memory.unwrap_or(failure))?;
    let key = open(&header)
        .and_then(|key| header.verify(&key).map(|()| key))
        .map_err(|e| match short_of_memory {
            // Trying again with more memory may open a copy in the folder.
            Some(short) if refused(&e) => short,
            _ => e,
        })?;
    copies.lacking = lacking(&key);
    // A change of the password that stopped before the outside copy: the old one opens
    // that alone, while the vault folder has the new header.
    let newer = |h: &&Header| h.generation > header.generation && h.verify(&key).is_ok();
    if let Some(newest) = inside.iter().find(newer) {
        copies.damaged |= inside.iter().any(|h| h.verify(&key).is_err());
        copies.old_password = true;
        copies.behind = true;
        return Ok(Unlocked {
            header: newest.clone(),
            key,
            copies,
        });
    }
    copies.only_outside = true;
    let older = |h: &Header| h.generation < header.generation && h.verify(&key).is_ok();
    copies.behind = inside.iter().any(older);
    // The other one being gone or damaged does not make this one any newer.
    copies.folder_behind = copies.behind;
    Ok(Unlocked {
        header,
        key,
        copies,
    })
}

/// Failures of one copy after which another is still worth trying.
fn refused(e: &Error) -> bool {
    matches!(
        e.kind,
        ErrorKind::WrongSecretOrDamaged | ErrorKind::ParamsOutOfRange
    )
}

/// The keys derived from one secret while a vault is unlocked, so that each salt and
/// setting is derived once. Given another secret, or one of the other kind, it forgets them.
/// All is cleared when this is dropped: keep it no longer than that one unlocking.
#[derive(Default)]
pub struct Derived {
    /// What the keys are of, and whether that is a short password.
    secret: Option<(bool, Password)>,
    keys: Vec<([u8; 16], Argon2Params, Secret)>,
    made: usize,
}

/// More than the headers that one unlocking reads.
const MOST_KEYS: usize = 32;

impl Derived {
    /// How many derivations were made.
    pub fn made(&self) -> usize {
        self.made
    }

    /// Goes before [`Derived::of`], with what was typed.
    fn bind(&mut self, short: bool, typed: &str) {
        let password = Password::new(typed);
        let same = self
            .secret
            .as_ref()
            .is_some_and(|(kind, held)| *kind == short && held.same(&password));
        if !same {
            self.keys.clear();
            self.secret = Some((short, password));
        }
    }

    fn of(
        &mut self,
        salt: &[u8; 16],
        params: Argon2Params,
        derive: impl FnOnce() -> Result<Secret>,
    ) -> Result<Secret> {
        let known = self.keys.iter().find(|k| k.0 == *salt && k.1 == params);
        if let Some((.., key)) = known {
            return Ok(key.clone());
        }
        let key = derive()?;
        self.made += 1;
        // All at once, so that growing leaves no copy behind.
        if self.keys.capacity() == 0 {
            self.keys.reserve_exact(MOST_KEYS);
        }
        self.keys.push((*salt, params, key.clone()));
        Ok(key)
    }
}

/// Opens with the master password.
pub fn open_with_password<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    password: &str,
    physical_memory: u64,
) -> Result<Unlocked> {
    let derived = &mut Derived::default();
    open_with_password_again(disk, paths, password, physical_memory, derived)
}

/// As [`open_with_password`], when more places are tried with the same password.
pub fn open_with_password_again<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    password: &str,
    physical_memory: u64,
    derived: &mut Derived,
) -> Result<Unlocked> {
    derived.bind(false, password);
    let password = Password::new(password);
    choose(disk, paths, |header| {
        let slot = header.password.ok_or(ErrorKind::WrongSecretOrDamaged)?;
        let kek = derived.of(&slot.salt, slot.params, || {
            keys::password_kek(&password, &slot.salt, slot.params, physical_memory)
        })?;
        slot.open(&kek, header)
    })
}

/// Opens with the recovery key.
pub fn open_with_recovery<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    recovery: &RecoveryKey,
) -> Result<Unlocked> {
    choose(disk, paths, |header| {
        let slot = header.recovery.ok_or(ErrorKind::WrongSecretOrDamaged)?;
        let kek = recovery.kek(&header.vault)?;
        slot.open(&kek, header)
    })
}

/// Opens with the short password that `quick` was made with.
pub fn open_with_quick<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    quick: &Quick,
    short: &str,
    physical_memory: u64,
) -> Result<Unlocked> {
    let derived = &mut Derived::default();
    open_with_quick_again(disk, paths, quick, short, physical_memory, derived)
}

/// As [`open_with_quick`], when more places are tried with the same short password.
pub fn open_with_quick_again<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    quick: &Quick,
    short: &str,
    physical_memory: u64,
    derived: &mut Derived,
) -> Result<Unlocked> {
    derived.bind(true, short);
    let (salt, params) = quick.setting()?;
    let kek = derived.of(&salt, params, || quick.kek(short, physical_memory))?;
    choose(disk, paths, |header| quick.open(&kek, &header.vault))
}

/// Whether the master password opens this header, for a vault that is already open.
/// The header has to come from there and not from the disk, where anybody could have
/// put one with a password of theirs.
pub fn check_password(header: &Header, password: &str, physical_memory: u64) -> Result<()> {
    let slot = header.password.ok_or(ErrorKind::WrongSecretOrDamaged)?;
    let password = Password::new(password);
    let kek = keys::password_kek(&password, &slot.salt, slot.params, physical_memory)?;
    header.verify(&slot.open(&kek, header)?)
}

/// The same for a short password.
pub fn check_quick(
    header: &Header,
    quick: &Quick,
    short: &str,
    physical_memory: u64,
) -> Result<()> {
    let kek = quick.kek(short, physical_memory)?;
    header.verify(&quick.open(&kek, &header.vault)?)
}

/// The same for the recovery key.
pub fn check_recovery(header: &Header, recovery: &RecoveryKey) -> Result<()> {
    let slot = header.recovery.ok_or(ErrorKind::WrongSecretOrDamaged)?;
    let kek = recovery.kek(&header.vault)?;
    header.verify(&slot.open(&kek, header)?)
}

/// Opens a team's local vault with the key kept in the personal vault.
pub fn open_team<D: Disk>(disk: &mut D, paths: &HeaderPaths, key: MasterKey) -> Result<Unlocked> {
    open_known(disk, paths, Kind::Team, &key)
}

/// Opens a vault of this kind whose key is known.
pub(crate) fn open_known<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    kind: Kind,
    key: &MasterKey,
) -> Result<Unlocked> {
    choose(disk, paths, |header| {
        if header.kind != kind {
            return Err(ErrorKind::WrongSecretOrDamaged.into());
        }
        Ok(MasterKey(key.0.clone()))
    })
}

/// Writes one copy, syncs it and its folder, and reads it back.
fn write_copy<D: Disk>(disk: &mut D, path: &Path, bytes: &[u8]) -> Result<()> {
    let file = match disk.open(path) {
        Ok(file) if disk.len(&file)? <= HEADER_LEN as u64 => file,
        // Longer than any header, so worthless: the other copy stands.
        Ok(_) => {
            disk.remove(path)?;
            disk.create_new(path)?
        }
        Err(e) if e.kind == ErrorKind::NotFound => disk.create_new(path)?,
        Err(e) => return Err(e),
    };
    disk.write_at(&file, 0, bytes)?;
    disk.sync_file(&file)?;
    disk.sync_dir(path.parent().unwrap_or(Path::new(".")))?;
    let mut back = [0u8; HEADER_LEN + 1];
    let n = disk.read_at(&file, 0, &mut back)?;
    if back.get(..n) != Some(bytes) {
        return Err(disk_failed("ReadBack"));
    }
    Ok(())
}

/// Writes all three copies: first the invalid or older one of the two in the
/// vault, then the other, then the outside one. A failure stops at once.
fn rewrite<D: Disk>(disk: &mut D, paths: &HeaderPaths, unlocked: &Unlocked) -> Result<()> {
    let rank = |disk: &mut D, path: &Path| match read_copy(disk, path) {
        Ok(h) if h.vault == unlocked.header.vault && h.verify(&unlocked.key).is_ok() => {
            Ok(Some(h.generation))
        }
        Ok(_) => Ok(None),
        Err(e) if matches!(e.kind, ErrorKind::Damaged | ErrorKind::NotFound) => Ok(None),
        // A copy that cannot be read might be the only good one.
        Err(e) => Err(e),
    };
    let first = rank(disk, &paths.first)?;
    let second = rank(disk, &paths.second)?;
    // None (invalid) sorts before any generation.
    let order = if second < first {
        [&paths.second, &paths.first]
    } else {
        [&paths.first, &paths.second]
    };
    let bytes = unlocked.header.to_bytes();
    for path in order {
        write_copy(disk, path, &bytes)?;
    }
    write_copy(disk, &paths.outside, &bytes)
}

/// Ends a change of the password that was cut short: the older copies become like the one
/// that was chosen, so that the password from before opens nothing here. Missing and
/// damaged copies are written again the same way. Nothing is written while a copy cannot be
/// read. Not when it was the older password that
/// was typed, as the user may not know that there is a new one.
pub fn catch_up<D: Disk>(disk: &mut D, paths: &HeaderPaths, unlocked: &mut Unlocked) -> Result<()> {
    let copies = unlocked.copies;
    let due = copies.behind || copies.lacking;
    let kept = copies.old_password || copies.newer_version || copies.outside_ahead;
    if !due || kept || copies.unreadable {
        return Ok(());
    }
    // The caller goes on without it. What the disk did not do was noted there.
    disk.create_dir(paths.outside.parent().unwrap_or(Path::new(".")))
        .and_then(|()| rewrite(disk, paths, unlocked))
        .inspect_err(|error| {
            if error.kind != ErrorKind::Io {
                fast_log::error("Header", "CatchUp");
            }
        })?;
    unlocked.copies.behind = false;
    unlocked.copies.folder_behind = false;
    unlocked.copies.lacking = false;
    Ok(())
}

/// Writes the header of a new vault. Refuses to replace one.
pub fn write_new<D: Disk>(disk: &mut D, paths: &HeaderPaths, unlocked: &Unlocked) -> Result<()> {
    for path in [&paths.first, &paths.second] {
        match disk.open(path) {
            Ok(_) => return Err(ErrorKind::Exists.into()),
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    rewrite(disk, paths, unlocked)
}

/// Replaces the password slot; the recovery slot and everything else stay
/// (§9). On failure `unlocked` is unchanged and either password may work.
pub fn change_password<D: Disk>(
    disk: &mut D,
    paths: &HeaderPaths,
    unlocked: &mut Unlocked,
    new_password: &str,
    params: Argon2Params,
    physical_memory: u64,
    rng: &mut impl Rng,
) -> Result<()> {
    if unlocked.header.kind != Kind::Personal {
        return Err(ErrorKind::Damaged.into());
    }
    let password = Password::new_master(new_password)?;
    // Past every generation on disk, also of copies that were not chosen.
    let mut newest = unlocked.header.generation;
    let found = read_copies(disk, paths);
    if found.iter().any(is_newer) {
        return Err(ErrorKind::NewerVersion.into());
    }
    for header in found.into_iter().flatten() {
        if header.verify(&unlocked.key).is_ok() {
            newest = newest.max(header.generation);
        }
    }
    let generation = newest.checked_add(1).ok_or(ErrorKind::Overflow)?;
    let mut header = unlocked.header.clone();
    header.generation = generation;
    header.password = Some(password_slot(
        &header,
        &password,
        params,
        physical_memory,
        &unlocked.key,
        rng,
    )?);
    header.seal(&unlocked.key)?;
    let next = Unlocked {
        header,
        key: MasterKey(unlocked.key.0.clone()),
        copies: Copies::default(),
    };
    rewrite(disk, paths, &next)?;
    unlocked.header = next.header;
    unlocked.copies = next.copies;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::disk::MemDisk;
    use crate::env::SystemRng;

    #[test]
    fn a_copy_that_asks_for_too_much_memory_leaves_the_others() {
        let mut disk = MemDisk::default();
        let paths = HeaderPaths {
            first: "1".into(),
            second: "2".into(),
            outside: "3".into(),
        };
        let mut unlocked = new_team(&mut SystemRng).unwrap();
        write_new(&mut disk, &paths, &unlocked).unwrap();
        unlocked.header.generation = 2;
        unlocked.header.seal(&unlocked.key).unwrap();
        disk.put(&paths.first, unlocked.header.to_bytes());
        let key = &unlocked.key;
        // The newest copy is the one that cannot be derived here.
        let open = |short: u64| {
            move |header: &Header| match header.generation {
                g if g >= short => Err(ErrorKind::OutOfMemory.into()),
                _ => Ok(MasterKey(key.0.clone())),
            }
        };
        let chosen = choose(&mut disk, &paths, open(2)).unwrap();
        assert!(chosen.copies.old_password);
        let none = choose(&mut disk, &paths, open(0)).unwrap_err();
        assert_eq!(none.kind, ErrorKind::OutOfMemory);
        let refused = choose(&mut disk, &paths, |header: &Header| {
            Err(match header.generation {
                2 => ErrorKind::OutOfMemory,
                _ => ErrorKind::WrongSecretOrDamaged,
            }
            .into())
        });
        assert_eq!(refused.unwrap_err().kind, ErrorKind::OutOfMemory);
    }
}
