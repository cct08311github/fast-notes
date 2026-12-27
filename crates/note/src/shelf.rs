//! What a vault is kept for: how objects are put into records and what is known of who
//! wrote the logs in them (`docs/format.md` 15.9, 15.10).

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_work::{NoteWork, PersonalSnapshot};
use zeroize::Zeroizing;

use crate::library::attachments;
use crate::vouch::{Cause, Vouch};
use crate::{Damaged, Object, TooLong};

/// A record to write.
#[derive(Debug)]
pub struct Write<T> {
    /// Its id.
    pub record: Id,
    /// Its bytes, or `None` to delete it.
    pub content: Option<Zeroizing<Vec<u8>>>,
    /// The files in the vault that are needed as long as it is there.
    pub files: Vec<Id>,
    /// The same as it is read.
    pub stored: T,
}

/// What a record that was taken in means for what is shown.
#[derive(Debug)]
pub enum Taken {
    /// This is the object now; `None` if it is deleted.
    Object(Id, Option<Object>),
    /// The state of this object has to be asked for once all records are there.
    Part(Id),
    /// Nothing.
    Aside,
}

/// Something the user does with an object.
#[derive(Clone, Copy, Debug)]
pub struct Made<'a> {
    /// The object.
    pub id: Id,
    /// What it becomes; `None` to delete it.
    pub object: Option<&'a Object>,
    /// Its text, if it is a note.
    pub document: Option<&'a Document>,
    /// How that came to be.
    pub cause: Cause<'a>,
    /// What it was until now, as it is shown and was edited.
    pub before: Option<&'a Object>,
}

/// Where a state that is shown comes from, as far as it matters for the logs in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// From the vault, and it may hold what others made.
    Others,
    /// Put together anew, with the title and the text that were shown before.
    Again,
    /// The user has just made it.
    Made,
    /// The user has just chosen it from what others made.
    Chosen,
}

/// What a vault holds and is read for. Only the two kinds of vault have it.
pub trait Shelf: sealed::Sealed {
    /// What is in a record.
    type Stored;

    /// Whether an object may be in more than one record.
    const PARTS: bool;

    /// Reads a record.
    fn read(&self, record: Id, bytes: &[u8]) -> Result<Self::Stored, Damaged>;

    /// The object as it was in a record, and what the user vouched for in it.
    fn past(stored: Self::Stored) -> Option<(Id, Object, Vec<Vouch>)>;

    /// Takes in what is in a record from now on.
    fn take(&mut self, stored: Self::Stored, time_ms: u64) -> Taken;

    /// What is to be shown of an object that is in parts, and since when, if there are any.
    fn state(&mut self, id: Id) -> Option<(Option<Object>, u64)>;

    /// The records that an act of the user changes.
    fn write(&self, made: &Made) -> Result<Vec<Write<Self::Stored>>, TooLong>;

    /// Puts in a note in place of what was read from it before.
    fn show(&mut self, note: NoteWork, document: &Document, shown: Shown);

    /// Takes out a note.
    fn remove(&mut self, id: Id);

    /// All notes, by id.
    fn notes(&self) -> impl Iterator<Item = &NoteWork>;
}

pub(crate) mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Personal {}
}

/// The personal vault: an object is a record, and everything is its owner's.
#[derive(Debug)]
pub struct Personal(pub(crate) PersonalSnapshot);

impl Personal {
    /// The vault of this person.
    pub fn new(me: Id) -> Self {
        Personal(PersonalSnapshot::new(me))
    }
}

impl Shelf for Personal {
    type Stored = (Id, Option<Object>);
    const PARTS: bool = false;

    fn read(&self, record: Id, bytes: &[u8]) -> Result<Self::Stored, Damaged> {
        let object = Object::from_bytes(bytes)?;
        match object.fixed_id() {
            Some(id) if id != record => Err(Damaged),
            _ => Ok((record, Some(object))),
        }
    }

    fn past((id, object): Self::Stored) -> Option<(Id, Object, Vec<Vouch>)> {
        Some((id, object?, Vec::new()))
    }

    fn take(&mut self, (id, object): Self::Stored, _: u64) -> Taken {
        Taken::Object(id, object)
    }

    fn state(&mut self, _: Id) -> Option<(Option<Object>, u64)> {
        None
    }

    fn write(&self, made: &Made) -> Result<Vec<Write<Self::Stored>>, TooLong> {
        debug_assert!(made
            .object
            .and_then(Object::fixed_id)
            .is_none_or(|id| id == made.id));
        Ok(vec![Write {
            record: made.id,
            content: made.object.map(Object::to_bytes).transpose()?,
            files: attachments(made.object, made.document),
            stored: (made.id, made.object.cloned()),
        }])
    }

    fn show(&mut self, note: NoteWork, _: &Document, _: Shown) {
        self.0.replace(note);
    }

    fn remove(&mut self, id: Id) {
        self.0.remove(id);
    }

    fn notes(&self) -> impl Iterator<Item = &NoteWork> {
        self.0.notes()
    }
}
