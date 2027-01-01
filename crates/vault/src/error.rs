/// What went wrong. Carries no bytes, keys, passwords or content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The disk reported a failure.
    Io,
    /// A file that must be new is already there.
    Exists,
    /// A file is missing.
    NotFound,
    /// The system gave no random bytes.
    Random,
    /// A new master password is shorter than the minimum.
    PasswordTooShort,
    /// Key derivation parameters outside the accepted range.
    ParamsOutOfRange,
    /// Not enough memory to derive the key.
    OutOfMemory,
    /// The secret is wrong or the slot is damaged; the two look the same.
    WrongSecretOrDamaged,
    /// The text is not a recovery key, or it was mistyped.
    BadRecoveryKey,
    /// Written by a newer version; nothing was changed.
    NewerVersion,
    /// The managed data directory is a link or another reparse point.
    LinkedData,
    /// Bytes that do not form what they should.
    Damaged,
    /// Larger than the format allows.
    TooLarge,
    /// A bounded scan ran out of time.
    TimedOut,
    /// No generation of the vault can be opened; only salvage is left (§15.3).
    Unusable,
    /// The vault may only be read; the findings say why.
    ReadOnly,
    /// The vault looks older than, or different from, what this computer last
    /// saw, and the user has not accepted that yet.
    Unconfirmed,
    /// Another program has the vault open.
    Locked,
    /// The caller asked to stop; nothing was changed.
    Cancelled,
    /// A counter cannot grow any further.
    Overflow,
}

/// An error: a kind and at most a position in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    /// What went wrong.
    pub kind: ErrorKind,
    /// Byte offset in the file concerned, where that says something.
    pub position: Option<u64>,
}

impl Error {
    /// An error without a position.
    pub const fn new(kind: ErrorKind) -> Self {
        Error {
            kind,
            position: None,
        }
    }

    /// An error at a byte offset.
    pub const fn at(kind: ErrorKind, position: u64) -> Self {
        Error {
            kind,
            position: Some(position),
        }
    }
}

/// The disk did not do its part. Noted here, where the reason is still known: it goes no
/// further, and whoever is told of [`ErrorKind::Io`] need not note it again.
#[track_caller]
pub(crate) fn disk_failed(cause: impl Into<fast_log::Cause>) -> Error {
    fast_log::error("Disk", cause);
    ErrorKind::Io.into()
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Error::new(kind)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.position {
            Some(at) => write!(f, "{:?} at byte {at}", self.kind),
            None => write!(f, "{:?}", self.kind),
        }
    }
}

impl std::error::Error for Error {}

/// The result of everything in this crate.
pub type Result<T> = std::result::Result<T, Error>;
