//! A page in the place of the open note, about sharing or backups: what to know, a line to
//! type in, and rows of which each can be agreed to or taken back.

use fastnotes_core::id::Id;

/// What is typed in the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// An invitation someone gave the user.
    Invitation,
    /// The folder the space is to be shared through, or an invitation.
    Folder,
    /// The same as the first, for who is in a space already.
    Another,
    /// The name of someone to invite.
    Person,
}

impl Line {
    /// What to type, while there is nothing.
    pub fn hint(self) -> &'static str {
        match self {
            Line::Invitation => "貼上主管給您的整段邀請",
            Line::Another => "主管重新邀請您時，把整段邀請貼在這裡",
            Line::Folder => r"共用資料夾，例如 \\伺服器\部門\筆記",
            Line::Person => "邀請誰？輸入姓名；只能看的人在後面加「唯讀」",
        }
    }
}

/// What a row is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    /// The vault of a space before, which is kept.
    Aside,
    /// Someone who is in.
    Seat(Id),
    /// An invitation.
    Invite(Id),
    /// Attachments that wait for the user to agree.
    Files,
    /// The shared folder.
    Folder,
    /// Files there that are not what they should be.
    Wrong,
    /// This computer, which needs another seat.
    Again,
    /// Making the space anew.
    Rebuild,
    /// What the user has chosen for that.
    Plan,
    /// Making another space, to which everyone has to be invited.
    Apart,
    /// The space that takes the place of this one.
    Next,
    /// Making a backup now.
    Backup,
    /// The backup of this time, in UTC milliseconds.
    Day(u64),
}

/// A row of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// What it is about.
    pub of: Of,
    /// Its first line.
    pub title: String,
    /// Its second line.
    pub detail: String,
    /// What can be agreed to.
    pub agree: Option<&'static str>,
    /// What can be taken back.
    pub take_back: Option<&'static str>,
}

/// The page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// Its title.
    pub title: &'static str,
    /// What to know, and whether it is bad.
    pub said: Vec<(String, bool)>,
    /// The letters that both sides compare, for who asks to be let in.
    pub letters: Option<String>,
    /// What the line is for, if there is one.
    pub line: Option<Line>,
    /// Who is in, and the invitations.
    pub rows: Vec<Row>,
    /// What picking a folder does, if it can be picked.
    pub folder: Option<&'static str>,
    /// Whether the user can stop asking to be let in.
    pub asks: bool,
}
