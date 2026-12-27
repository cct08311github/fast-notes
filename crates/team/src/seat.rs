//! The keys of a computer in a team, those of the space, and what is done with them.

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use crypto_box::aead::rand_core::{CryptoRng, Error as RandError, RngCore};
use crypto_box::{PublicKey, SecretKey};
use curve25519_dalek::MontgomeryPoint;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use fastnotes_core::id::Id;
use fastnotes_note::Damaged;
use fastnotes_vault::env::Rng;
use fastnotes_vault::{Error, ErrorKind};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{derived, Hash, Use};

/// How long a signature is.
pub(crate) const SIGNATURE: usize = 64;
/// The nonce of a cipher.
pub(crate) const NONCE: usize = 24;
/// What sealing adds: a public key and a tag.
pub(crate) const SEAL: usize = 48;

/// Signs files. A seat has one, and the owner another for the list of members.
#[derive(Clone)]
pub struct Signing(Zeroizing<[u8; 32]>);

/// Without the key.
impl std::fmt::Debug for Signing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Signing")
    }
}

impl Signing {
    /// A new key.
    pub fn random(rng: &mut impl Rng) -> Result<Self, Error> {
        let mut seed = Zeroizing::new([0; 32]);
        rng.fill(&mut *seed)?;
        Ok(Signing(seed))
    }

    /// The key that was kept as [`Signing::stored`].
    pub fn from_stored(seed: Zeroizing<[u8; 32]>) -> Self {
        Signing(seed)
    }

    /// The bytes, to be kept in the personal vault and nowhere else.
    pub fn stored(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    /// What others check its signatures with.
    pub fn public(&self) -> [u8; 32] {
        SigningKey::from_bytes(&self.0).verifying_key().to_bytes()
    }

    pub(crate) fn sign(&self, purpose: Use, bytes: &[u8]) -> [u8; SIGNATURE] {
        let message = [purpose.label(), bytes].concat();
        SigningKey::from_bytes(&self.0).sign(&message).to_bytes()
    }
}

/// Whether the owner of this key signed these bytes for this purpose.
pub(crate) fn signed(
    key: &[u8; 32],
    purpose: Use,
    bytes: &[u8],
    signature: &[u8; SIGNATURE],
) -> bool {
    let message = [purpose.label(), bytes].concat();
    let signature = Signature::from_bytes(signature);
    // Strict, so that a weak key or another form of a signature is good for nothing.
    VerifyingKey::from_bytes(key).is_ok_and(|key| key.verify_strict(&message, &signature).is_ok())
}

/// Splits a file into what is signed and its signature.
pub(crate) fn split(file: &[u8]) -> Result<(&[u8], &[u8; SIGNATURE]), Damaged> {
    file.split_last_chunk().ok_or(Damaged)
}

/// The hash by which files name each other.
pub(crate) fn hash(file: &[u8]) -> Result<Hash, Damaged> {
    Ok(*blake3::hash(split(file)?.0).as_bytes())
}

/// The keys of one seat. Only its computer has them, in the personal vault.
#[derive(Clone, Debug)]
pub struct SeatKeys {
    /// For its files.
    pub signing: Signing,
    /// Opens what is sealed for it.
    pub opening: Opening,
}

/// Opens what others sealed for its public key.
#[derive(Clone)]
pub struct Opening(Zeroizing<[u8; 32]>);

/// Without the key.
impl std::fmt::Debug for Opening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Opening")
    }
}

impl Opening {
    /// The key that was kept as [`Opening::stored`].
    pub fn from_stored(key: Zeroizing<[u8; 32]>) -> Self {
        Opening(key)
    }

    /// The bytes, to be kept in the personal vault and nowhere else.
    pub fn stored(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    fn open(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, Damaged> {
        let opened = SecretKey::from_bytes(*self.0).unseal(sealed);
        opened.map(Zeroizing::new).map_err(|_| Damaged)
    }
}

impl SeatKeys {
    /// Keys for a new seat.
    pub fn random(rng: &mut impl Rng) -> Result<Self, Error> {
        let signing = Signing::random(rng)?;
        let mut key = Zeroizing::new([0; 32]);
        rng.fill(&mut *key)?;
        Ok(SeatKeys {
            signing,
            opening: Opening(key),
        })
    }

    /// What others know of it.
    pub fn public(&self) -> SeatPublic {
        SeatPublic {
            signing: self.signing.public(),
            sealing: SecretKey::from_bytes(*self.opening.0)
                .public_key()
                .to_bytes(),
        }
    }
}

/// The public keys of a seat, which also are its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatPublic {
    /// Its signatures are checked with this.
    pub signing: [u8; 32],
    /// Something is sealed for it with this.
    pub sealing: [u8; 32],
}

impl SeatPublic {
    /// The id of the seat, which no other pair of keys has.
    pub fn id(&self) -> Id {
        derived(b"fastnotes/v1/seat", &[&self.signing, &self.sealing])
    }

    /// Whether nobody can sign for one of these keys, or open what is sealed for the
    /// other, without its secret.
    pub(crate) fn sound(&self) -> bool {
        let signing = VerifyingKey::from_bytes(&self.signing).is_ok_and(|key| !key.is_weak());
        // For a weak one, all secrets lead to the same.
        let shared = MontgomeryPoint(self.sealing).mul_clamped([1; 32]);
        signing && shared != MontgomeryPoint([0; 32])
    }
}

/// The key of a space. It is one for the whole life of the space.
#[derive(Clone)]
pub struct SpaceKey {
    /// The id of the space.
    pub space: Id,
    key: Zeroizing<[u8; 32]>,
}

/// Without the key.
impl std::fmt::Debug for SpaceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SpaceKey")
    }
}

impl SpaceKey {
    /// The key of a space. The id goes into every key that follows from it.
    pub fn new(space: Id, key: Zeroizing<[u8; 32]>) -> Self {
        SpaceKey { space, key }
    }

    /// The bytes, to be kept in the personal vault and nowhere else.
    pub fn stored(&self) -> Zeroizing<[u8; 32]> {
        self.key.clone()
    }

    /// The key for one thing: a label and what it is for.
    pub(crate) fn sub_key(
        &self,
        label: &[u8],
        of: &[&[u8]],
    ) -> Result<Zeroizing<[u8; 32]>, Damaged> {
        expand(&*self.key, Some(&self.space), label, of)
    }

    /// By this a seat knows that it was given the right key.
    pub(crate) fn check(key: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>, Damaged> {
        expand(key, None, b"fastnotes/v1/space-key-check", &[])
    }

    /// The key for one seat, which nobody else can open.
    pub(crate) fn seal(&self, to: &SeatPublic, rng: &mut impl Rng) -> Result<Vec<u8>, Error> {
        let mut plain = Zeroizing::new(Vec::with_capacity(48));
        plain.extend_from_slice(&self.space.0);
        plain.extend_from_slice(&*self.key);
        // The library cannot be told that there are no random bytes, so they come first.
        let mut random = Given(Zeroizing::new([0; 32]));
        rng.fill(&mut *random.0)?;
        let sealed = PublicKey::from_bytes(to.sealing).seal(&mut random, &plain);
        sealed.map_err(|_| ErrorKind::TooLarge.into())
    }

    /// What was sealed for this seat.
    pub(crate) fn unseal(sealed: &[u8], opening: &Opening) -> Result<Self, Damaged> {
        let plain = opening.open(sealed)?;
        let (space, key) = plain.split_first_chunk().ok_or(Damaged)?;
        Ok(SpaceKey {
            space: Id(*space),
            key: Zeroizing::new(key.try_into().map_err(|_| Damaged)?),
        })
    }
}

/// Gives the 32 bytes that sealing needs, once.
struct Given(Zeroizing<[u8; 32]>);

impl CryptoRng for Given {}

impl RngCore for Given {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0; 4];
        self.fill_bytes(&mut bytes);
        u32::from_le_bytes(bytes)
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn fill_bytes(&mut self, out: &mut [u8]) {
        debug_assert_eq!(out.len(), 32, "the library asks for one key");
        // More than there are would repeat, so they are drawn out by hashing.
        let mut hash = blake3::Hasher::new();
        hash.update(&*self.0);
        let mut stream = hash.finalize_xof();
        stream.fill(out);
        stream.fill(&mut *self.0);
    }

    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), RandError> {
        self.fill_bytes(out);
        Ok(())
    }
}

/// HKDF-SHA256 with a label and what the key is for as its `info`.
pub(crate) fn expand(
    key: &[u8],
    salt: Option<&Id>,
    label: &[u8],
    of: &[&[u8]],
) -> Result<Zeroizing<[u8; 32]>, Damaged> {
    let mut out = Zeroizing::new([0; 32]);
    let info = [label, &of.concat()].concat();
    let hkdf = Hkdf::<Sha256>::new(salt.map(|salt| &salt.0[..]), key);
    hkdf.expand(&info, &mut *out).map_err(|_| Damaged)?;
    Ok(out)
}

/// Encrypts in place and puts the tag after it.
pub(crate) fn encrypt(
    key: &[u8; 32],
    nonce: &[u8; NONCE],
    aad: &[u8],
    plain: &mut Vec<u8>,
) -> Result<(), Damaged> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let nonce = XNonce::from_slice(nonce);
    let done = cipher.encrypt_in_place(nonce, aad, plain);
    done.map_err(|_| Damaged)
}

/// What was encrypted by [`encrypt`].
pub(crate) fn decrypt(
    key: &[u8; 32],
    nonce: &[u8; NONCE],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Damaged> {
    let mut plain = Zeroizing::new(sealed.to_vec());
    let cipher = XChaCha20Poly1305::new(key.into());
    let nonce = XNonce::from_slice(nonce);
    let done = cipher.decrypt_in_place(nonce, aad, &mut *plain);
    done.map_err(|_| Damaged)?;
    Ok(plain)
}
