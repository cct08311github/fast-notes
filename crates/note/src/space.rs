//! What this computer needs for a team space, kept in the personal vault
//! (`docs/format.md` 15.10).

use fastnotes_core::id::Id;
use zeroize::Zeroizing;

use crate::cbor::{In, Out};
use crate::{derived, id, Damaged, MAX_NAME};

/// The most invitations that wait for an answer.
pub const MAX_INVITES: usize = 64;
/// The longest path of a shared folder, in bytes.
pub const MAX_FOLDER: usize = 4096;

/// What opens the vault of a team space on this computer.
#[derive(Clone, PartialEq, Eq)]
pub struct Space {
    /// The id of that vault.
    pub vault: [u8; 16],
    /// Its master key.
    pub key: Zeroizing<[u8; 32]>,
    /// Who the owner of the personal vault is in the team. Zeros as long as nobody has let
    /// them in.
    pub me: Id,
    /// What the exchange with the others needs, once there is any.
    pub shared: Option<Shared>,
}

/// The part of a space that others have to do with.
#[derive(Clone, PartialEq, Eq)]
pub struct Shared {
    /// The id of the space, which is another than that of the vault.
    pub space: Id,
    /// The secrets of the seat of this computer: for signing, and for what is sealed.
    pub seat: [Zeroizing<[u8; 32]>; 2],
    /// The secret that signs the list of members, on one computer of the owner.
    pub owner: Option<Zeroizing<[u8; 32]>>,
    /// The shared folder.
    pub folder: String,
    /// The invitations of the owner that nobody has used yet.
    pub invites: Vec<Invited>,
    /// How this computer has asked to be let in, until it is.
    pub asking: Option<Asking>,
    /// The vault whose place this one takes. What was not sent from there comes here.
    pub instead: Option<[u8; 16]>,
    /// The user has put away the notice that the vault is kept though it is not used.
    pub noted: bool,
}

/// Someone who waits to be let in.
#[derive(Clone, PartialEq, Eq)]
pub struct Asking {
    /// The code they were given.
    pub code: Asked,
    /// What they call themselves.
    pub name: String,
}

/// Someone who was given a code.
#[derive(Clone, PartialEq, Eq)]
pub struct Invited {
    /// The code.
    pub code: Asked,
    /// When it ends, in UTC milliseconds.
    pub until_ms: u64,
    /// Who it is for: their id in the team.
    pub person: Id,
    /// Whether they may only read.
    pub reads: bool,
}

/// An invitation without the space it is for.
#[derive(Clone, PartialEq, Eq)]
pub struct Asked {
    /// Its id.
    pub invite: Id,
    /// Its password.
    pub password: Zeroizing<[u8; 16]>,
}

impl Space {
    /// The only object id it is kept under, so that a vault has no two keys.
    pub fn id(&self) -> Id {
        derived(b"fastnotes/v1/space", &[&self.vault])
    }

    /// Whether this can take the place of `old`: neither the key of the vault nor who the
    /// user is ever changes.
    pub(crate) fn follows(&self, old: &Space) -> bool {
        let me = old.me == self.me || old.me == Id([0; 16]);
        self.vault == old.vault && self.key == old.key && me
    }

    /// Whether nobody has let the user in yet.
    pub fn waits(&self) -> bool {
        self.me == Id([0; 16])
    }

    pub(crate) fn fits(&self) -> bool {
        self.shared.as_ref().is_none_or(|shared| {
            let name = shared.asking.as_ref().map_or(0, |asking| asking.name.len());
            shared.folder.len() <= MAX_FOLDER
                && shared.invites.len() <= MAX_INVITES
                && name <= MAX_NAME
        })
    }

    pub(crate) fn size(&self) -> usize {
        let shared = self.shared.as_ref();
        let name = |s: &Shared| s.asking.as_ref().map_or(0, |asking| asking.name.len());
        256 + shared.map_or(0, |s| s.folder.len() + 96 * s.invites.len() + name(s))
    }

    pub(crate) fn write(&self, kind: u64, out: &mut Out) {
        let shared = self.shared.as_ref();
        let more = shared.map_or(0, |shared| {
            let optional = [
                shared.owner.is_some(),
                !shared.invites.is_empty(),
                shared.asking.is_some(),
                shared.instead.is_some(),
                shared.noted,
            ];
            3 + optional.into_iter().filter(|there| *there).count()
        });
        out.map(4 + more);
        out.uint(0);
        out.uint(kind);
        out.uint(1);
        out.bytes(&self.vault);
        out.uint(2);
        out.bytes(&*self.key);
        out.uint(3);
        out.bytes(&self.me.0);
        let Some(shared) = shared else {
            return;
        };
        out.uint(4);
        out.bytes(&shared.space.0);
        out.uint(5);
        out.array(2);
        shared.seat.iter().for_each(|secret| out.bytes(&**secret));
        if let Some(owner) = &shared.owner {
            out.uint(6);
            out.bytes(&**owner);
        }
        out.uint(7);
        out.text(&shared.folder);
        if !shared.invites.is_empty() {
            out.uint(8);
            out.array(shared.invites.len());
            for invited in &shared.invites {
                out.array(5);
                out.bytes(&invited.code.invite.0);
                out.bytes(&*invited.code.password);
                out.uint(invited.until_ms);
                out.bytes(&invited.person.0);
                out.bool(invited.reads);
            }
        }
        if let Some(asking) = &shared.asking {
            out.uint(9);
            out.array(3);
            out.bytes(&asking.code.invite.0);
            out.bytes(&*asking.code.password);
            out.text(&asking.name);
        }
        if let Some(vault) = &shared.instead {
            out.uint(10);
            out.bytes(vault);
        }
        if shared.noted {
            out.uint(11);
            out.bool(true);
        }
    }

    /// Reads what is after the kind. That there is nothing else, and in no other order, is
    /// seen when it is written again.
    pub(crate) fn read(input: &mut In, pairs: usize) -> Result<Self, Damaged> {
        let mut space = Space {
            vault: id(input.key(1)?)?.0,
            key: secret(input.key(2)?)?,
            me: id(input.key(3)?)?,
            shared: None,
        };
        if pairs == 4 {
            return Ok(space);
        }
        let mut shared = Shared {
            space: id(input.key(4)?)?,
            seat: {
                input.key(5)?;
                if input.array(2)? != 2 {
                    return Err(Damaged);
                }
                [secret(input)?, secret(input)?]
            },
            owner: None,
            folder: String::new(),
            invites: Vec::new(),
            asking: None,
            instead: None,
            noted: false,
        };
        for _ in 6..pairs {
            match input.uint()? {
                6 => shared.owner = Some(secret(input)?),
                7 => shared.folder = input.text(MAX_FOLDER)?.into(),
                8 => {
                    for _ in 0..input.array(MAX_INVITES)? {
                        if input.array(5)? != 5 {
                            return Err(Damaged);
                        }
                        shared.invites.push(Invited {
                            code: asked(input)?,
                            until_ms: input.uint()?,
                            person: id(input)?,
                            reads: input.bool()?,
                        });
                    }
                }
                9 => {
                    if input.array(3)? != 3 {
                        return Err(Damaged);
                    }
                    shared.asking = Some(Asking {
                        code: asked(input)?,
                        name: input.text(MAX_NAME)?.into(),
                    });
                }
                10 => shared.instead = Some(id(input)?.0),
                11 => shared.noted = input.bool()?,
                _ => return Err(Damaged),
            }
        }
        space.shared = Some(shared);
        Ok(space)
    }
}

fn asked(input: &mut In) -> Result<Asked, Damaged> {
    Ok(Asked {
        invite: id(input)?,
        password: secret(input)?,
    })
}

/// Without leaving a copy behind.
fn secret<const N: usize>(input: &mut In) -> Result<Zeroizing<[u8; N]>, Damaged> {
    let bytes = input.bytes()?;
    if bytes.len() != N {
        return Err(Damaged);
    }
    let mut own = Zeroizing::new([0; N]);
    own.copy_from_slice(bytes);
    Ok(own)
}

/// Without any key.
macro_rules! says_its_name {
    ($($name:ident)*) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    )*};
}

says_its_name!(Space Shared Invited Asking Asked);
