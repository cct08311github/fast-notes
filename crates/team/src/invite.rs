//! How a computer gets into a space: the owner hands over a code, the other puts its keys
//! into the folder under it, and both compare a few letters (§4).

use fastnotes_core::id::Id;
use fastnotes_note::cbor::{In, Out};
use fastnotes_note::{Damaged, MAX_NAME};
use fastnotes_vault::env::Rng;
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use crate::bytes::{exactly, Head};
use crate::seat::{decrypt, encrypt, expand, signed, SeatKeys, SeatPublic, NONCE};
use crate::{hashed, Use, VERSION};

const MAGIC: [u8; 4] = *b"FNTJ";
/// The longest request.
pub const MAX_FILE: usize = 4 * 1024;
/// RFC 4648 Base32.
const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Lets one computer ask to come in. Whoever has it can do so.
#[derive(Clone)]
pub struct Invite {
    /// The space.
    pub space: Id,
    /// The invitation.
    pub id: Id,
    password: Zeroizing<[u8; 16]>,
}

/// Without the password.
impl std::fmt::Debug for Invite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Invite")
    }
}

/// Who asks, as the owner reads it.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// The keys of their computer.
    pub keys: SeatPublic,
    /// What they call themselves. Only the letters both sides see tell who it is.
    pub name: String,
}

/// Without what is in it.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Request")
    }
}

impl Invite {
    /// A new invitation to a space.
    pub fn new(space: Id, rng: &mut impl Rng) -> Result<Self, Error> {
        let mut id = Id([0; 16]);
        rng.fill(&mut id.0)?;
        let mut password = Zeroizing::new([0; 16]);
        rng.fill(&mut *password)?;
        Ok(Invite {
            space,
            id,
            password,
        })
    }

    /// The code that was kept as [`Invite::stored`].
    pub fn from_stored(space: Id, id: Id, password: Zeroizing<[u8; 16]>) -> Self {
        Invite {
            space,
            id,
            password,
        }
    }

    /// The password, for the owner to keep in the personal vault.
    pub fn stored(&self) -> Zeroizing<[u8; 16]> {
        self.password.clone()
    }

    /// The code to hand over: 16 groups of five letters.
    pub fn text(&self) -> Zeroizing<String> {
        let mut bytes = Zeroizing::new([0; 50]);
        let parts = [&self.space.0[..], &self.id.0, &*self.password].into_iter();
        for (to, from) in bytes.iter_mut().zip(parts.flatten()) {
            *to = *from;
        }
        let (code, check) = bytes.split_at_mut(48);
        hashed(CHECK, &[code]).fill(check);
        letters(&*bytes, 5)
    }

    /// Reads a code, however it is grouped and in letters of either size.
    pub fn parse(text: &str) -> Option<Self> {
        let mut bytes = Zeroizing::new([0; 50]);
        let mut out = bytes.iter_mut();
        let (mut buffer, mut bits) = (0_u32, 0);
        for c in text
            .bytes()
            .filter(|c| !c.is_ascii_whitespace() && *c != b'-')
        {
            let c = c.to_ascii_uppercase();
            let value = LETTERS.iter().position(|letter| *letter == c)?;
            buffer = (buffer << 5 | value as u32) & 0xFFFF;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                *out.next()? = (buffer >> bits) as u8;
            }
        }
        if bits != 0 || out.next().is_some() {
            return None;
        }
        let (code, check) = bytes.split_at(48);
        let mut right = [0; 2];
        hashed(CHECK, &[code]).fill(&mut right);
        let mut head = Head(code);
        let invite = Invite {
            space: head.id().ok()?,
            id: head.id().ok()?,
            password: Zeroizing::new(head.array().ok()?),
        };
        (check == right).then_some(invite)
    }

    /// What both sides see and compare, which is about the keys on both sides.
    pub fn words(&self, owner: &[u8; 32], keys: &SeatPublic) -> String {
        let mut short = [0; 10];
        let parts = [
            &self.space.0[..],
            &self.id.0,
            owner,
            &keys.signing,
            &keys.sealing,
        ];
        hashed(b"fastnotes/v1/verify", &parts).fill(&mut short);
        letters(&short, 4).to_string()
    }

    fn key(&self) -> Result<Zeroizing<[u8; 32]>, Damaged> {
        let label = b"fastnotes/v1/join/";
        expand(&*self.password, Some(&self.space), label, &[&self.id.0])
    }

    /// The file to ask with. `owner` is the key in the first entry of the list, which was
    /// checked against the space in the code.
    pub fn request(
        &self,
        owner: &[u8; 32],
        keys: &SeatKeys,
        name: &str,
        rng: &mut impl Rng,
    ) -> Result<Vec<u8>, Error> {
        if !(1..=MAX_NAME).contains(&name.len()) {
            return Err(ErrorKind::TooLarge.into());
        }
        let wrong = |_| Error::from(ErrorKind::Damaged);
        let public = keys.public();
        let signature = keys
            .signing
            .sign(Use::Join, &self.said(&public, name, owner));
        let mut plain = body(&public, name, owner, Some(&signature));
        let mut file = MAGIC.to_vec();
        file.extend(VERSION.to_le_bytes());
        file.extend(self.space.0);
        file.extend(self.id.0);
        let mut nonce = [0; NONCE];
        rng.fill(&mut nonce)?;
        file.extend(nonce);
        file.extend((plain.len() as u32 + 16).to_le_bytes());
        encrypt(&*self.key().map_err(wrong)?, &nonce, &file, &mut plain).map_err(wrong)?;
        file.extend(plain);
        Ok(file)
    }

    /// What is signed: where it belongs and what it says.
    fn said(&self, keys: &SeatPublic, name: &str, owner: &[u8; 32]) -> Vec<u8> {
        let body = body(keys, name, owner, None);
        [&self.space.0[..], &self.id.0, &body].concat()
    }

    /// Reads who asks, if it is for the owner with this key.
    pub fn read(&self, owner: &[u8; 32], file: &[u8]) -> Result<Request, Damaged> {
        if file.len() > MAX_FILE {
            return Err(Damaged);
        }
        let mut head = Head(file);
        let right = head.array()? == MAGIC
            && head.u16()? == VERSION
            && head.id()? == self.space
            && head.id()? == self.id;
        let nonce = head.array()?;
        let len = head.u32()?;
        let whole = usize::try_from(len).is_ok_and(|len| len == head.0.len());
        if !right || !whole {
            return Err(Damaged);
        }
        let place = file.get(..file.len() - head.0.len()).ok_or(Damaged)?;
        let plain = decrypt(&*self.key()?, &nonce, place, head.0)?;

        let mut input = In(&plain);
        if input.map(5)? != 5 {
            return Err(Damaged);
        }
        let keys = SeatPublic {
            signing: exactly(input.key(1)?.bytes()?)?,
            sealing: exactly(input.key(2)?.bytes()?)?,
        };
        let name = input.key(3)?.text(MAX_NAME)?;
        let theirs: [u8; 32] = exactly(input.key(4)?.bytes()?)?;
        let signature = exactly(input.key(5)?.bytes()?)?;
        let said = self.said(&keys, name, &theirs);
        let good = *body(&keys, name, &theirs, Some(&signature)) == **plain
            && theirs == *owner
            && !name.is_empty()
            && keys.sound()
            && signed(&keys.signing, Use::Join, &said, &signature);
        let name = name.into();
        good.then_some(Request { keys, name }).ok_or(Damaged)
    }
}

const CHECK: &[u8] = b"fastnotes/v1/invite-check";

fn body(keys: &SeatPublic, name: &str, owner: &[u8; 32], signature: Option<&[u8; 64]>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(256 + name.len());
    let mut out = Out(&mut bytes);
    out.map(4 + usize::from(signature.is_some()));
    out.uint(1);
    out.bytes(&keys.signing);
    out.uint(2);
    out.bytes(&keys.sealing);
    out.uint(3);
    out.text(name);
    out.uint(4);
    out.bytes(owner);
    if let Some(signature) = signature {
        out.uint(5);
        out.bytes(signature);
    }
    bytes
}

/// Base32 in groups. The bits have to be a multiple of five.
fn letters(bytes: &[u8], group: usize) -> Zeroizing<String> {
    let count = bytes.len() * 8 / 5;
    let mut text = Zeroizing::new(String::with_capacity(count + count / group));
    let (mut buffer, mut bits, mut written) = (0_u32, 0, 0);
    for byte in bytes {
        buffer = (buffer << 8 | u32::from(*byte)) & 0xFFFF;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            if written > 0 && written % group == 0 {
                text.push('-');
            }
            let letter = LETTERS.get((buffer >> bits & 31) as usize);
            text.extend(letter.map(|letter| char::from(*letter)));
            written += 1;
        }
    }
    text
}
