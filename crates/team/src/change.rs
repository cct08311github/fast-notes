//! The files with what was changed. Each step of taking one in has a type of its own, so
//! that nothing is read before what is before it was checked (§5).

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_note::cbor::{In, Out};
use fastnotes_note::{
    read_vouched, vouched_bytes, Damaged, Object, VersionId, Vouch, MAX_OBJECT, MAX_PARENTS,
    MAX_VOUCHED,
};
use fastnotes_vault::attachment::Shared;
use fastnotes_vault::env::Rng;
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use crate::bytes::{exactly, Head as Bytes};
use crate::roster::{Seen, MAX_SEATS};
use crate::seat::{decrypt, encrypt, signed, split, Signing, SpaceKey, NONCE, SIGNATURE};
use crate::{derived, Hash, Refused, Use, VERSION};

const MAGIC: [u8; 4] = *b"FNTC";
/// The longest file.
pub const MAX_FILE: usize = 16 << 20;
/// The largest number of a file, for which its folder has a name.
pub const MAX_NUMBER: u64 = 9_999_999_999_999;
/// The most versions, and the most new attachments, of one file.
pub const MAX_PARTS: usize = 10_000;
/// The longest attachment. One is in memory as a whole while it is brought.
pub const MAX_ATTACHMENT: u64 = 256 << 20;

/// One version of an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The object.
    pub object: Id,
    /// What it was made from.
    pub parents: Vec<VersionId>,
    /// All that this seat vouches for in the object.
    pub vouched: Vec<Vouch>,
    /// What it holds; `None` if it is deleted.
    pub content: Option<Object>,
    /// Only in the copy of another space.
    pub copied: Option<Copied>,
}

/// Where a version was copied from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    /// What it was in the other space.
    pub from: VersionId,
    /// The logs in it that were vouched for there, by whomever.
    pub vouched: Vec<Vouch>,
}

/// An attachment that others need the key of.
#[derive(Clone, PartialEq, Eq)]
pub struct Attached {
    /// How long it is.
    pub len: u64,
    /// A secret that it alone has. Its file is encrypted with what follows from this and
    /// the key of the space, so that the same attachment is another file in another space.
    pub key: Zeroizing<[u8; 32]>,
    /// The hash of what is in it.
    pub content: Hash,
}

/// Without the key.
impl std::fmt::Debug for Attached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Attached")
    }
}

impl Attached {
    /// Its id. The key is in it, so nobody else can register another under the same one.
    pub fn id(&self) -> Id {
        let len = self.len.to_le_bytes();
        derived(
            b"fastnotes/v1/team-file-id",
            &[&*self.key, &len, &self.content],
        )
    }

    /// A new one that holds these bytes, and its file.
    pub fn new(
        space: &SpaceKey,
        bytes: &[u8],
        rng: &mut impl Rng,
    ) -> Result<(Self, Vec<u8>), Error> {
        let len = bytes.len() as u64;
        if len > MAX_ATTACHMENT {
            return Err(ErrorKind::TooLarge.into());
        }
        let mut key = Zeroizing::new([0; 32]);
        rng.fill(&mut *key)?;
        let content = *blake3::hash(bytes).as_bytes();
        let attached = Attached { len, key, content };
        let file = attached.seal(space, bytes, rng)?;
        Ok((attached, file))
    }

    /// Its file in this space.
    pub fn seal(
        &self,
        space: &SpaceKey,
        bytes: &[u8],
        rng: &mut impl Rng,
    ) -> Result<Vec<u8>, Error> {
        self.with(space, |shared| shared.seal(bytes, rng))
    }

    fn with<T>(
        &self,
        space: &SpaceKey,
        act: impl FnOnce(&Shared) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let key = self.file_key(space)?;
        act(&Shared {
            space: &space.space.0,
            id: &self.id().0,
            key: &key,
        })
    }

    /// What its file in this space is encrypted with.
    pub fn file_key(&self, space: &SpaceKey) -> Result<Zeroizing<[u8; 32]>, Error> {
        let key = space.sub_key(b"fastnotes/v1/file-key/", &[&*self.key]);
        key.map_err(|_| ErrorKind::Damaged.into())
    }

    /// What is in its file, if that is the right one.
    pub fn open(&self, space: &SpaceKey, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let bytes = self.with(space, |shared| shared.open(file, self.len))?;
        let right = *blake3::hash(&bytes).as_bytes() == self.content;
        right.then_some(bytes).ok_or(ErrorKind::Damaged.into())
    }
}

/// What one file says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// New versions, in this order.
    pub versions: Vec<Version>,
    /// New attachments.
    pub files: Vec<Attached>,
}

/// What a file says about where it belongs, for all to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// The hash of the file of this seat before it.
    pub before: Hash,
    /// The number of the last entry in the list of members that the writer knew.
    pub roster: u32,
    /// The hash of that entry.
    pub roster_hash: Hash,
    /// The last files of the others that the writer had seen.
    pub seen: Vec<Seen>,
}

/// A file that is in the place it says it is for. That proves nothing yet.
#[derive(Clone, Copy, Debug)]
pub struct Placed<'a> {
    bytes: &'a [u8],
    signature: &'a [u8; SIGNATURE],
    version: u16,
    /// After the number.
    rest: &'a [u8],
}

/// A file that the seat it says it is from has signed.
#[derive(Clone, Copy, Debug)]
pub struct Signed<'a>(Placed<'a>);

/// How long the start is that no version changes: it ends with the number.
const FIXED: usize = 4 + 2 + 16 + 16 + 8;

impl<'a> Placed<'a> {
    /// The file with this number of this seat.
    pub fn at(space: Id, seat: Id, number: u64, file: &'a [u8]) -> Result<Self, Damaged> {
        if file.len() > MAX_FILE || !(1..=MAX_NUMBER).contains(&number) {
            return Err(Damaged);
        }
        let (bytes, signature) = split(file)?;
        let mut head = Bytes(bytes);
        let magic = head.array()? == MAGIC;
        let version = head.u16()?;
        let place = (head.id()?, head.id()?, head.u64()?) == (space, seat, number);
        let placed = Placed {
            bytes,
            signature,
            version,
            rest: head.0,
        };
        (magic && place && version > 0)
            .then_some(placed)
            .ok_or(Damaged)
    }

    /// Checks the signature with the key of the seat.
    pub fn signed(self, key: &[u8; 32]) -> Result<Signed<'a>, Damaged> {
        let good = signed(key, Use::Change, self.bytes, self.signature);
        good.then_some(Signed(self)).ok_or(Damaged)
    }
}

impl Signed<'_> {
    /// The hash by which others name it.
    pub fn hash(&self) -> Hash {
        *blake3::hash(self.0.bytes).as_bytes()
    }

    /// The rest of the head.
    pub fn head(&self) -> Result<Head, Refused> {
        if self.0.version > VERSION {
            return Err(Refused::Newer);
        }
        self.read().map(|(head, ..)| head).map_err(Refused::from)
    }

    /// The head, and the nonce and all that is encrypted.
    fn read(&self) -> Result<(Head, [u8; NONCE], &[u8]), Damaged> {
        let mut rest = Bytes(self.0.rest);
        let (before, roster, roster_hash) = (rest.array()?, rest.u32()?, rest.array()?);
        let count = usize::from(rest.u16()?);
        if count >= MAX_SEATS {
            return Err(Damaged);
        }
        let mut seen: Vec<Seen> = Vec::with_capacity(count);
        for _ in 0..count {
            let one = Seen {
                seat: rest.id()?,
                number: rest.u64()?,
                hash: rest.array()?,
            };
            let after = seen.last().is_none_or(|last| last.seat.0 < one.seat.0);
            let own = self.0.bytes.get(22..38) == Some(&one.seat.0[..]);
            if !after || own || !(1..=MAX_NUMBER).contains(&one.number) {
                return Err(Damaged);
            }
            seen.push(one);
        }
        let nonce = rest.array()?;
        let len = rest.u32()?;
        if usize::try_from(len) != Ok(rest.0.len()) || roster == 0 {
            return Err(Damaged);
        }
        let head = Head {
            before,
            roster,
            roster_hash,
            seen,
        };
        Ok((head, nonce, rest.0))
    }

    /// What it says. Whether what it refers to is there is not known here.
    pub fn open(&self, key: &SpaceKey) -> Result<Change, Damaged> {
        let (_, nonce, sealed) = self.read()?;
        let head = self.0.bytes.len() - sealed.len();
        let head = self.0.bytes.get(..head).ok_or(Damaged)?;
        let sub = change_key(key, head)?;
        Change::read(&decrypt(&sub, &nonce, head, sealed)?)
    }
}

/// The key of one file, by the seat and the number in its head.
fn change_key(key: &SpaceKey, head: &[u8]) -> Result<Zeroizing<[u8; 32]>, Damaged> {
    let place = head.get(22..FIXED).ok_or(Damaged)?;
    key.sub_key(b"fastnotes/v1/change-key/", &[place])
}

impl Change {
    /// The file that says this, with this number of this seat, and its hash.
    pub fn file(
        &self,
        key: &SpaceKey,
        (seat, signing): (Id, &Signing),
        number: u64,
        head: &Head,
        rng: &mut impl Rng,
    ) -> Result<(Vec<u8>, Hash), Error> {
        let wrong = |_| Error::from(ErrorKind::Damaged);
        let mut plain = self.write()?;
        let mut file = MAGIC.to_vec();
        file.extend(VERSION.to_le_bytes());
        file.extend(key.space.0);
        file.extend(seat.0);
        file.extend(number.to_le_bytes());
        file.extend(head.before);
        file.extend(head.roster.to_le_bytes());
        file.extend(head.roster_hash);
        let seen = u16::try_from(head.seen.len()).map_err(|_| ErrorKind::TooLarge)?;
        file.extend(seen.to_le_bytes());
        for seen in &head.seen {
            file.extend(seen.seat.0);
            file.extend(seen.number.to_le_bytes());
            file.extend(seen.hash);
        }
        let mut nonce = [0; NONCE];
        rng.fill(&mut nonce)?;
        file.extend(nonce);
        let len = u32::try_from(plain.len() + 16).map_err(|_| ErrorKind::TooLarge)?;
        file.extend(len.to_le_bytes());
        encrypt(
            &*change_key(key, &file).map_err(wrong)?,
            &nonce,
            &file,
            &mut plain,
        )
        .map_err(wrong)?;
        file.extend_from_slice(&plain);
        file.extend(signing.sign(Use::Change, &file));
        if file.len() > MAX_FILE {
            return Err(ErrorKind::TooLarge.into());
        }
        // What others would refuse must not go out: it would shut this seat out.
        let placed = Placed::at(key.space, seat, number, &file).map_err(wrong)?;
        let signed = placed.signed(&signing.public()).map_err(wrong)?;
        signed.read().map_err(wrong)?;
        let hash = signed.hash();
        Ok((file, hash))
    }

    fn read(plain: &[u8]) -> Result<Self, Damaged> {
        let mut input = In(plain);
        let pairs = input.map(2)?;
        let list = input.key(1)?;
        let count = list.array(MAX_PARTS)?;
        let versions = (0..count).map(|_| Version::read(list));
        let versions = versions.collect::<Result<Vec<_>, _>>()?;
        let mut files = Vec::new();
        if pairs == 2 {
            let list = input.key(2)?;
            for _ in 0..list.array(MAX_PARTS)? {
                files.push(attached(list)?);
            }
        }
        let change = Change { versions, files };
        // One way to write it, which also finds an id that is not its own and what is not
        // in order.
        let same = change.write().is_ok_and(|bytes| *bytes == plain);
        same.then_some(change).ok_or(Damaged)
    }

    /// The bytes to encrypt, if others will read them.
    fn write(&self) -> Result<Zeroizing<Vec<u8>>, ErrorKind> {
        let parts = 1..=MAX_PARTS;
        let ids: Vec<Id> = self.files.iter().map(Attached::id).collect();
        let good = parts.contains(&self.versions.len())
            && self.files.len() <= MAX_PARTS
            && ids.is_sorted_by(|a, b| a.0 < b.0)
            && self.files.iter().all(|file| file.len <= MAX_ATTACHMENT);
        if !good {
            return Err(ErrorKind::TooLarge);
        }
        let mut contents = Vec::with_capacity(self.versions.len());
        for version in &self.versions {
            contents.push(version.check()?);
        }
        // All at once, so that growing leaves nothing behind.
        let size = |(version, content): (&Version, &Option<Zeroizing<Vec<u8>>>)| {
            let copied = version.copied.as_ref().map_or(0, |c| c.vouched.len());
            content.as_ref().map_or(0, |content| content.len())
                + 32 * (version.vouched.len() + copied)
                + 30 * version.parents.len()
                + 128
        };
        let size: usize = self.versions.iter().zip(&contents).map(size).sum();
        let mut bytes = Zeroizing::new(Vec::with_capacity(size + 128 * ids.len() + 32));
        let mut out = Out(&mut bytes);
        out.map(if self.files.is_empty() { 1 } else { 2 });
        out.uint(1);
        out.array(self.versions.len());
        for (version, content) in self.versions.iter().zip(&contents) {
            version.write(content.as_ref().map(|content| content.as_slice()), &mut out);
        }
        if !self.files.is_empty() {
            out.uint(2);
            out.array(self.files.len());
            for (file, id) in self.files.iter().zip(&ids) {
                out.array(4);
                out.bytes(&id.0);
                out.uint(file.len);
                out.bytes(&*file.key);
                out.bytes(&file.content);
            }
        }
        Ok(bytes)
    }
}

fn attached(input: &mut In) -> Result<Attached, Damaged> {
    if input.array(4)? != 4 {
        return Err(Damaged);
    }
    // It is compared when all is written again.
    input.bytes()?;
    Ok(Attached {
        len: input.uint()?,
        key: Zeroizing::new(exactly(input.bytes()?)?),
        content: exactly(input.bytes()?)?,
    })
}

impl Version {
    fn read(input: &mut In) -> Result<Self, Damaged> {
        let pairs = input.map(6)?;
        let mut version = Version {
            object: Id([0; 16]),
            parents: Vec::new(),
            vouched: Vec::new(),
            content: None,
            copied: None,
        };
        for _ in 0..pairs {
            // Their order is checked when it is written again.
            match input.uint()? {
                1 => version.object = Id(exactly(input.bytes()?)?),
                2 => {
                    let count = input.array(MAX_PARENTS)?;
                    let parents = (0..count).map(|_| VersionId::read(input.bytes()?));
                    version.parents = parents.collect::<Result<_, _>>()?;
                }
                3 => version.vouched = read_vouched(input.bytes()?)?,
                4 => version.content = Some(object(input.bytes()?)?),
                5 => {
                    version.copied = Some(Copied {
                        from: VersionId::read(input.bytes()?)?,
                        vouched: Vec::new(),
                    });
                }
                6 => {
                    let copied = version.copied.as_mut().ok_or(Damaged)?;
                    copied.vouched = read_vouched(input.bytes()?)?;
                }
                _ => return Err(Damaged),
            }
        }
        Ok(version)
    }

    /// Whether others will take it; gives the bytes of what it holds.
    fn check(&self) -> Result<Option<Zeroizing<Vec<u8>>>, ErrorKind> {
        let deleted = self.content.is_none();
        let copied = self.copied.as_ref();
        let good = self.parents.len() <= MAX_PARENTS
            && self.parents.is_sorted_by(|a, b| a < b)
            && self.vouched.len() <= MAX_VOUCHED
            && !(deleted && !self.vouched.is_empty())
            && !(copied.is_some() && !self.parents.is_empty())
            && !self.content.as_ref().is_some_and(Object::is_inner);
        if !good {
            return Err(ErrorKind::TooLarge);
        }
        let bytes = self.content.as_ref().map(Object::to_bytes).transpose();
        bytes.map_err(|_| ErrorKind::TooLarge)
    }

    fn write(&self, content: Option<&[u8]>, out: &mut Out) {
        let copied = self.copied.as_ref();
        let proven = copied.map_or(&[][..], |copied| &copied.vouched);
        let optional = [
            !self.parents.is_empty(),
            !self.vouched.is_empty(),
            content.is_some(),
            copied.is_some(),
            !proven.is_empty(),
        ];
        out.map(1 + optional.into_iter().filter(|there| *there).count());
        out.uint(1);
        out.bytes(&self.object.0);
        if !self.parents.is_empty() {
            out.uint(2);
            out.array(self.parents.len());
            for parent in &self.parents {
                out.bytes(&parent.bytes());
            }
        }
        if !self.vouched.is_empty() {
            out.uint(3);
            out.bytes(&vouched_bytes(&self.vouched));
        }
        if let Some(content) = content {
            out.uint(4);
            out.bytes(content);
        }
        if let Some(copied) = copied {
            out.uint(5);
            out.bytes(&copied.from.bytes());
        }
        if !proven.is_empty() {
            out.uint(6);
            out.bytes(&vouched_bytes(proven));
        }
    }
}

/// An object that a team may have.
fn object(bytes: &[u8]) -> Result<Object, Damaged> {
    if bytes.len() > MAX_OBJECT {
        return Err(Damaged);
    }
    let object = Object::from_bytes(bytes)?;
    let good = match &object {
        Object::Note(note) => Document::parse(note.text.clone()).is_ok(),
        other => !other.is_inner(),
    };
    good.then_some(object).ok_or(Damaged)
}
