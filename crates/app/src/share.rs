//! Sharing the team space with the others: founding it in a shared folder, letting people
//! in, and going to the folder by turns. [`Desk::trip`] says what to do there, which
//! [`Trip::run`] does off the window's thread, and [`Desk::arrive`] takes in what it
//! brought. What the page about it shows is in [`page`].

pub mod page;
mod rebuild;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fastnotes_core::id::Id;
use fastnotes_note::library::SaveError;
use fastnotes_note::{
    Asked, Asking, Invited, Note, Object, Shared, Space, MAX_FOLDER, MAX_INVITES, MAX_NAME,
};
use fastnotes_team::exchange::{Built, Exchange, Over, Trouble};
use fastnotes_team::folder::{enter, Answer, Errand, Found, RealShare, Share};
use fastnotes_team::invite::{Invite, Request};
use fastnotes_team::receive::{Stop, Wait};
use fastnotes_team::roster::{Admission, Role, Roster};
use fastnotes_team::seat::{Opening, SeatKeys, Signing};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng, SystemRng};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::input::Member;
use zeroize::Zeroizing;

use crate::desk::{explain, note, Desk};
use crate::files::size;
use crate::paragraph::{clean, hostile};
use crate::place::Place;
use crate::vaults::{is_archived, Home, Vaults};

/// How long an invitation is good for, in milliseconds.
const GOOD_FOR: u64 = 7 * 24 * 60 * 60 * 1000;
/// Between two trips: while the user does something here, and while not.
const ACTIVE: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_secs(60);
/// The same if something was written that the others do not have.
const UNSENT: Duration = Duration::from_secs(5);
/// The same after a trip that failed.
const FAILED: Duration = Duration::from_secs(30);
/// Between the parts of an invitation. No folder has it in its name.
const BAR: char = '|';

/// What is known of the exchange since the vaults were opened.
#[derive(Debug, Default)]
pub struct Sharing {
    /// The exchange itself, once this computer is let in.
    pub(crate) exchange: Option<Exchange>,
    /// When the last trip that went well came back, in UTC milliseconds.
    reached_ms: Option<u64>,
    /// How many entries of the list of members are in the folder for certain. Only who has
    /// the key of the list asks.
    listed: u32,
    /// What stopped the last trip.
    failed: Option<io::ErrorKind>,
    /// What stopped the last attempt to ask to be let in.
    asking_failed: Option<io::ErrorKind>,
    /// How many entries the list of members here lacked at its end when the user was last
    /// told what it means to take over, or 0.
    warned_short: u32,
    /// What to say about what stayed in the vault before this one.
    left: Option<String>,
    /// What became of asking to be let in.
    answer: Option<Answer>,
    /// What was not sent from the vault before this one cannot be read, or not be sent here.
    stuck: bool,
    /// The last invitation led to a space that has nothing to do with this one.
    strange: bool,
    /// Who is to stay when the space is made anew, while the user says so.
    plan: Option<rebuild::Plan>,
    /// The answers to invitations, those that cannot be read, too.
    requests: BTreeMap<Id, Answered>,
}

impl Sharing {
    /// Clears the warning about a list that lacks its end, once it does not.
    fn list_is(&mut self, behind: u32) {
        if behind == 0 {
            self.warned_short = 0;
        }
    }

    /// Whether the user has to be told first, as the list lacks more at its end than the
    /// user was told of.
    fn warns(&mut self, behind: u32) -> bool {
        self.list_is(behind);
        let more = behind > self.warned_short;
        self.warned_short = self.warned_short.max(behind);
        more
    }

    /// Forgets what was seen in the folder, as another one takes its place.
    fn forget_folder(&mut self) {
        (self.reached_ms, self.failed, self.asking_failed) = (None, None, None);
        (self.listed, self.answer, self.plan) = (0, None, None);
        self.warned_short = 0;
        self.requests.clear();
        if let Some(exchange) = &mut self.exchange {
            exchange.forget_folder();
        }
    }
}

/// What has come in answer to an invitation since the program was started.
#[derive(Debug)]
enum Answered {
    /// Nothing that can be read.
    Unreadable,
    /// The request of one computer.
    Someone(Request),
    /// After such a request came another, or what cannot be read. It stays so.
    Changed,
}

impl Answered {
    /// What is known after `next` has come, or nothing that can be read.
    fn then(before: Option<&Answered>, next: Option<Request>) -> Answered {
        match (before, next) {
            (Some(Answered::Changed), _) => Answered::Changed,
            (Some(Answered::Someone(first)), Some(next)) if first.keys == next.keys => {
                // The name that was shown first stays.
                Answered::Someone(first.clone())
            }
            (Some(Answered::Someone(_)), _) => Answered::Changed,
            (_, Some(next)) => Answered::Someone(Request {
                name: applicant(&next.name),
                ..next
            }),
            (_, None) => Answered::Unreadable,
        }
    }
}

/// The most characters of the name that someone who asks to be let in gives.
const APPLICANT: usize = 40;

/// What someone calls themselves, as it may stand in a line of text. Whoever asks writes
/// it, so it must not look like a part of what stands around it.
fn applicant(name: &str) -> String {
    let name = clean(&name.replace(['\n', '\r', '\t'], " ")).replace(['「', '」'], "");
    let name: String = name.trim().chars().take(APPLICANT).collect();
    match name.trim_end() {
        "" => "沒有名字".into(),
        name => name.into(),
    }
}

/// Why something about sharing was not done.
#[derive(Debug, PartialEq, Eq)]
pub enum ShareError {
    /// It could not be stored.
    Save(SaveError),
    /// This is no invitation.
    NoInvite,
    /// This is no whole path.
    NoFolder,
    /// There are notes in the space of the user, who then cannot go to another.
    HasNotes,
    /// Only for who made the space, on the computer where it was made.
    NotOwner,
    /// Too many invitations are open.
    Many,
    /// The shared folder has to be reached first.
    NotYet,
    /// The invitation has ended, or was not answered.
    NoRequest,
    /// This computer still has its seat.
    Seated,
    /// It is not done with going from one space to another.
    Busy,
    /// Part of the list of members is missing.
    ShortList,
    /// Not all of what others wrote is here. Asked once more, it is done all the same.
    Uncollected,
    /// The list of members here lacks its end. Asked once more, it is done all the same.
    Behind,
    /// Another computer looks after the list now, so what was planned was dropped.
    PlanLost,
    /// Several people go by this name.
    SameName,
    /// Another space has taken the place of this one, where nobody is let in any more.
    Replaced,
    /// A space that was made anew is there to go to first.
    GoOn,
}

impl From<SaveError> for ShareError {
    fn from(error: SaveError) -> Self {
        ShareError::Save(error)
    }
}

impl From<Error> for ShareError {
    fn from(error: Error) -> Self {
        ShareError::Save(error.into())
    }
}

/// What went wrong, for the user.
pub fn explain_share(error: &ShareError) -> &'static str {
    match error {
        ShareError::Save(SaveError::Store(error)) if error.kind == ErrorKind::ReadOnly => {
            "團隊空間目前只能閱讀，沒有更動。"
        }
        ShareError::Save(error) => explain(error),
        ShareError::NoInvite => "這不是完整的邀請，請主管再複製一次整段文字。",
        ShareError::NoFolder => r"請輸入完整的資料夾路徑，例如 \\伺服器\部門\筆記。",
        ShareError::HasNotes => "這台電腦已有自己的團隊空間而且有內容，不能再加入別的。",
        ShareError::NotOwner => "只有主管建立團隊空間的那台電腦可以這樣做。",
        ShareError::Many => "還沒有人使用的邀請太多，請先取消幾份。",
        ShareError::NotYet => "要先連上共用資料夾，才能這樣做。",
        ShareError::NoRequest => "這份邀請已經過期，或對方還沒有送出申請。",
        ShareError::Seated => "這台電腦已經在這個團隊空間裡，不用重新加入。",
        ShareError::ShortList => "有同事看過比較新的成員名單，這裡還缺一部分，先不能核准。請對方選「檢查共用資料夾」補回；補不回來時請重建團隊空間。",
        ShareError::Busy => "上一次的內容還在搬，請等一下再試。",
        ShareError::Uncollected => "有些內容還沒收齊。重建後這些還沒收到的內容不會帶過去，仍留在他們的電腦。確定要重建，請再按一次。",
        ShareError::Behind => "有一筆比較新的成員名單還沒收到。請先請對方選「檢查共用資料夾」補回。現在接手，那筆之後加入的人要重新邀請，已經收過原本名單的電腦也可能停止同步，要由新的主管重新邀請。仍要接手請再按一次。",
        ShareError::PlanLost => "成員名單已在別台電腦改過，這台不能重建了，剛才的選擇已取消。要改由這台管理，請按「由這台接手」。",
        ShareError::Replaced => "這個團隊空間已經重建過，舊的空間不能再核准成員。請確認共用資料夾；救不回來時，請重建團隊空間後再邀請。",
        ShareError::GoOn => "團隊空間已經重建過，請先按「換過去」。沒有這個按鈕時，代表重建好的空間裡沒有這台電腦：請主管重新邀請，主管自己則改用「另建團隊空間」。",
        ShareError::SameName => "有兩位以上同名，請照清單上括號裡的代號輸入，例如「李美玲（1a2b）」。",
    }
}

/// What to do in the shared folder.
#[derive(Debug)]
pub struct Trip(Vec<Leg>);

/// What to do for one space. There are two while the user asks to be let in again.
#[derive(Debug)]
struct Leg {
    folder: PathBuf,
    /// Which space of the personal vault it is for.
    of: Id,
    /// How many entries the list of members has here.
    entries: u32,
    what: What,
}

#[derive(Debug)]
enum What {
    Round(Box<Errand>),
    Enter(Invite, SeatKeys, String),
}

/// What a trip brought back.
#[derive(Debug)]
pub struct Brought(Vec<Part>);

#[derive(Debug)]
struct Part {
    /// That of [`Leg`].
    of: Id,
    folder: PathBuf,
    entries: u32,
    back: Back,
}

#[derive(Debug)]
enum Back {
    Round(Box<Found>),
    Enter(io::Result<Answer>),
}

impl Trip {
    /// Goes to the folder. A slow server may take its time, so call it off the window's
    /// thread. `move_new` is that of [`RealShare::new`].
    pub fn run(self, move_new: fn(&Path, &Path) -> io::Result<()>) -> Brought {
        let legs = self.0.into_iter();
        let go = |leg: Leg| {
            let mut share = RealShare::new(leg.folder.clone(), move_new);
            leg.go(&mut share)
        };
        Brought(legs.map(go).collect())
    }
}

impl Leg {
    fn go(self, share: &mut impl Share) -> Part {
        let back = match self.what {
            What::Round(errand) => Back::Round(Box::new(errand.run(share, &mut SystemRng))),
            What::Enter(invite, keys, name) => {
                Back::Enter(enter(share, &invite, &keys, &name, &mut SystemRng))
            }
        };
        // The folder of a team is often out of reach; the log counts what repeats.
        match &back {
            Back::Round(found) => {
                if let Some(kind) = found.failed() {
                    fast_log::error("Share", kind);
                }
                if found.damaged() > 0 {
                    note("Share", ErrorKind::Damaged);
                }
            }
            Back::Enter(Err(error)) => fast_log::error("Join", error),
            Back::Enter(Ok(_)) => {}
        }
        Part {
            of: self.of,
            folder: self.folder,
            entries: self.entries,
            back,
        }
    }
}

/// What came of a trip.
#[derive(Debug, Default)]
pub struct Arrival {
    /// The objects that changed.
    pub changed: BTreeSet<Id>,
    /// Whether there is more to do in the folder at once.
    pub again: bool,
    /// The user was let in just now.
    pub joined: bool,
}

/// How this computer stands towards the others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// There is no team space.
    None,
    /// There is one, but only here.
    Alone,
    /// The user has asked to be let in, and this became of it so far.
    Waits(Option<Answer>),
    /// It is exchanged through a folder.
    Shared,
    /// It is not, although it should be.
    Broken,
}

/// Someone with a seat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seated {
    /// The seat.
    pub seat: Id,
    /// Whose it is.
    pub person: Id,
    /// The same, by name.
    pub name: String,
    /// What they may do.
    pub role: Role,
    /// Whether it is that of this computer.
    pub here: bool,
    /// When something last came from there, in UTC milliseconds.
    pub heard_ms: Option<u64>,
}

/// An invitation that has not led to a seat yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    /// The invitation.
    pub invite: Id,
    /// Who it is for.
    pub name: String,
    /// Whether they may only read.
    pub reads: bool,
    /// When it ends, in UTC milliseconds.
    pub until_ms: u64,
    /// Whether it has.
    pub ended: bool,
    /// What came for it.
    pub request: Asks,
}

/// What came for an invitation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asks {
    /// Nothing so far.
    Nothing,
    /// Something that is not from who has the code.
    Unreadable,
    /// Someone who calls themselves this, with the letters both sides compare.
    Someone(String, String),
    /// Another request has taken the place of the one that came first.
    Changed,
}

/// An invitation as it is handed over.
struct Handed {
    name: String,
    folder: String,
    invite: Invite,
}

impl Handed {
    fn text(&self) -> Zeroizing<String> {
        let name = self.name.replace(BAR, " ");
        let code = self.invite.text();
        Zeroizing::new(format!("{name}{BAR}{}{BAR}{}", self.folder, *code))
    }

    fn parse(text: &str) -> Option<Handed> {
        let (rest, code) = text.trim().rsplit_once(BAR)?;
        let (name, folder) = rest.rsplit_once(BAR)?;
        let name = name.trim();
        Some(Handed {
            name: (1..=MAX_NAME).contains(&name.len()).then(|| name.into())?,
            folder: whole_path(folder)?,
            invite: Invite::parse(code)?,
        })
    }
}

/// The folder that an invitation leads to, so that the user sees it before going there.
pub fn invited_to(line: &str) -> Option<String> {
    Handed::parse(line).map(|handed| handed.folder)
}

/// What Enter does with an invitation, in words.
pub(crate) fn will_ask(folder: &str) -> String {
    format!("Enter 申請加入，會連到：{folder}（邀請內容是對方寫的，請先向主管確認）")
}

/// A path that means the same wherever the program was started, and is that of a folder
/// and not of a device.
fn whole_path(path: &str) -> Option<String> {
    let path = path.trim().trim_matches('"');
    // Windows takes either slash for the other.
    let unified = path.replace('/', r"\");
    let device = [r"\\.\", r"\\?\"];
    let good = Path::new(path).is_absolute()
        && path.len() <= MAX_FOLDER
        && !path.contains(BAR)
        && !path.contains(|c: char| c.is_control() || hostile(c))
        && !device.iter().any(|start| unified.starts_with(start));
    good.then(|| path.into())
}

fn keys(shared: &Shared) -> SeatKeys {
    let [signing, opening] = shared.seat.clone();
    SeatKeys {
        signing: Signing::from_stored(signing),
        opening: Opening::from_stored(opening),
    }
}

fn code(space: Id, asked: &Asked) -> Invite {
    Invite::from_stored(space, asked.invite, asked.password.clone())
}

/// What is new in a space that this computer is about to share or to join.
fn share_with(space: Id, keys: &SeatKeys, folder: String) -> Shared {
    Shared {
        space,
        seat: [keys.signing.stored(), keys.opening.stored()],
        owner: None,
        folder,
        invites: Vec::new(),
        asking: None,
        instead: None,
        noted: false,
    }
}

impl<D: Disk> Vaults<D> {
    /// Takes up the exchange of the space that is open, if it is shared. Until then
    /// nothing in it can be changed.
    pub(crate) fn open_exchange(&mut self) -> Result<(), Error> {
        self.sharing = Sharing::default();
        let shared = self.space().and_then(|space| space.shared.clone());
        if let Some((team, shared)) = self.team.as_mut().zip(shared) {
            let exchange = Exchange::open(team, keys(&shared), shared.space)?;
            self.sharing.exchange = Some(exchange);
        }
        Ok(())
    }

    /// What is kept about the exchange.
    fn shared(&self) -> Option<&Shared> {
        self.space()?.shared.as_ref()
    }

    fn shared_id(&self) -> Option<Id> {
        Some(self.shared()?.space)
    }

    /// The key of the list of members, on the one computer that has it.
    fn owner(&self) -> Option<Signing> {
        let owner = self.shared()?.owner.clone()?;
        Some(Signing::from_stored(owner))
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// How this computer stands towards the others.
    pub fn standing(&self) -> Standing {
        let vaults = self.vaults();
        let Some(space) = vaults.space() else {
            // Tests have one without a key.
            return match vaults.team {
                Some(_) => Standing::Alone,
                None => Standing::None,
            };
        };
        if space.waits() {
            return Standing::Waits(vaults.sharing.answer.clone());
        }
        match (&space.shared, &vaults.team, &vaults.sharing.exchange) {
            (None, Some(_), _) => Standing::Alone,
            (Some(_), Some(_), Some(_)) => Standing::Shared,
            _ => Standing::Broken,
        }
    }

    /// Whether this computer can send no more until it is let in again, as its vault was
    /// put back from a copy, or was copied.
    pub fn is_out(&self) -> bool {
        let exchange = self.vaults().sharing.exchange.as_ref();
        exchange.is_some_and(|exchange| exchange.may_write() && exchange.is_retired())
    }

    /// Whether the user has the key of the list of members here, and this computer is the
    /// one that uses it.
    pub fn lets_in(&self) -> bool {
        let exchange = self.vaults().sharing.exchange.as_ref();
        exchange.is_some_and(|exchange| !exchange.is_passed()) && self.vaults().owner().is_some()
    }

    /// Whether this computer has to have another seat, or could get the list of members back
    /// from another one, and the user can see to that alone.
    pub fn may_come_back(&self) -> bool {
        let exchange = self.vaults().sharing.exchange.as_ref();
        let passed = exchange.is_some_and(Exchange::is_passed);
        (passed || self.is_out()) && self.vaults().owner().is_some()
    }

    /// The shared folder.
    pub fn folder(&self) -> Option<&str> {
        Some(&self.vaults().shared()?.folder)
    }

    /// When the folder was last reached, in UTC milliseconds.
    pub fn reached_ms(&self) -> Option<u64> {
        self.vaults().sharing.reached_ms
    }

    /// Stores something else about the space.
    fn change_space(&mut self, change: impl FnOnce(&mut Shared)) -> Result<(), ShareError> {
        let mut space = self.vaults().space().cloned();
        let shared = space.as_mut().and_then(|space| space.shared.as_mut());
        change(shared.ok_or(ShareError::NotOwner)?);
        if let Some(space) = space {
            self.keep_space(space)?;
        }
        Ok(())
    }

    /// The vaults that are kept out of use and that the user has not been done with.
    fn unnoted(&self) -> impl Iterator<Item = &Space> {
        let vaults = self.vaults();
        let spaces = vaults.mine.spaces().filter(|space| is_archived(space));
        spaces.filter(|space| {
            let noted = space.shared.as_ref().is_some_and(|shared| shared.noted);
            !noted && vaults.aside.contains(&space.vault)
        })
    }

    /// Whether there is such a vault to tell of that is, or one that is not, on this
    /// computer.
    pub(crate) fn keeps_one(&self, here: bool) -> bool {
        let gone = &self.vaults().gone;
        self.unnoted()
            .any(|space| gone.contains(&space.vault) != here)
    }

    /// Whether there is such a vault to tell of.
    pub fn keeps_aside(&self) -> bool {
        self.unnoted().next().is_some()
    }

    /// Puts away the notice about the vaults that are kept. They stay where they are.
    pub fn put_away(&mut self) -> Result<(), ShareError> {
        let spaces: Vec<Space> = self.unnoted().cloned().collect();
        for mut space in spaces {
            if let Some(shared) = &mut space.shared {
                shared.noted = true;
            }
            self.keep_space(space)?;
        }
        self.vaults_mut().sharing.left = None;
        Ok(())
    }

    /// Shares the space of this user, who becomes its owner, through a folder.
    pub fn share(&mut self, folder: &str) -> Result<(), ShareError> {
        let folder = whole_path(folder).ok_or(ShareError::NoFolder)?;
        let me = self.vaults().me(Home::Team);
        let named = self.vaults().note(me).map(|note| note.title.clone());
        let (Standing::Alone, Some(name)) = (self.standing(), named) else {
            return Err(ShareError::NotOwner);
        };
        let mut space = self.vaults().space().cloned().ok_or(ShareError::NotOwner)?;
        if !self.vaults().mine.writes() {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        let (rng, mut key) = (&mut SystemRng, Zeroizing::new([0; 32]));
        rng.fill(&mut *key)?;
        let (keys, owner) = (SeatKeys::random(rng)?, Signing::random(rng)?);
        let first = Admission {
            keys: keys.public(),
            role: Role::Owner,
            person: me,
            name: &name,
            invite: None,
        };
        let (roster, _, list) = Roster::found(&owner, &first, key, None, rng)?;
        let mut shared = share_with(roster.space, &keys, folder);
        shared.owner = Some(owner.stored());
        space.shared = Some(shared);
        // If it stops after this, the entries are written over the next time.
        let (vaults, clock, rng) = self.parts();
        let team = vaults.team.as_mut();
        let team = team.ok_or(Error::new(ErrorKind::ReadOnly))?;
        let exchange = Exchange::begin(team, keys, roster.space, &list, (clock, rng))?;
        self.keep_space(space)?;
        self.vaults_mut().sharing = Sharing {
            exchange: Some(exchange),
            ..Sharing::default()
        };
        Ok(())
    }

    /// Goes to the shared folder by another path from now on.
    pub fn move_folder(&mut self, folder: &str) -> Result<(), ShareError> {
        let folder = whole_path(folder).ok_or(ShareError::NoFolder)?;
        let other = self.folder() != Some(&*folder);
        self.change_space(|shared| shared.folder = folder)?;
        if other {
            self.vaults_mut().sharing.forget_folder();
        }
        Ok(())
    }

    /// Makes an invitation for a person of the team, or a new one: that of before is good
    /// for nothing then. With the name of the user it is for another computer of theirs.
    /// Gives the text to hand over.
    pub fn invite(&mut self, name: &str, reads: bool) -> Result<Zeroizing<String>, ShareError> {
        let name = name.trim();
        if !self.lets_in() {
            return Err(ShareError::NotOwner);
        }
        let find = |desk: &Self| {
            let mut members = desk.vaults().members();
            members.retain(|m| m.name == name || desk.labelled(m.id, &m.name) == name);
            members
        };
        let mut found = find(self);
        if found.is_empty() {
            self.add_person(name)?;
            found = find(self);
        }
        match &found[..] {
            [person] => self.invite_member(person, reads),
            [] => Err(Error::new(ErrorKind::NotFound).into()),
            _ => Err(ShareError::SameName),
        }
    }

    /// Makes an invitation for who has this seat, so that they come back as who they are
    /// after they lost what was on their computer.
    pub fn invite_again(&mut self, seat: Id) -> Result<Zeroizing<String>, ShareError> {
        if !self.lets_in() {
            return Err(ShareError::NotOwner);
        }
        let exchange = self.vaults().sharing.exchange.as_ref();
        let seat = exchange.and_then(|exchange| exchange.received().roster().seat(seat));
        let person = seat.map(|seat| seat.person);
        let mut members = self.vaults().members().into_iter();
        let member = members.find(|member| Some(member.id) == person);
        self.invite_member(&member.ok_or(ShareError::NotYet)?, false)
    }

    fn invite_member(
        &mut self,
        person: &Member,
        reads: bool,
    ) -> Result<Zeroizing<String>, ShareError> {
        let now = self.now_ms();
        let shared = self.vaults().shared().ok_or(ShareError::NotOwner)?;
        let mut invites = shared.invites.clone();
        invites.retain(|open| open.person != person.id && open.until_ms > now);
        if invites.len() >= MAX_INVITES {
            return Err(ShareError::Many);
        }
        let invite = Invite::new(shared.space, &mut SystemRng)?;
        invites.push(Invited {
            code: Asked {
                invite: invite.id,
                password: invite.stored(),
            },
            until_ms: now.saturating_add(GOOD_FOR),
            person: person.id,
            // Who is in already keeps what they may do.
            reads: match self.role_of(person.id) {
                Some(role) => role == Role::Reader,
                None => reads && !person.manager,
            },
        });
        let folder = shared.folder.clone();
        self.change_space(|shared| shared.invites = invites)?;
        let name = person.name.clone();
        let handed = Handed {
            name,
            folder,
            invite,
        };
        Ok(handed.text())
    }

    fn role_of(&self, person: Id) -> Option<Role> {
        let exchange = self.vaults().sharing.exchange.as_ref()?;
        let mut seats = exchange.received().roster().seats.iter();
        Some(seats.find(|seat| seat.person == person)?.role)
    }

    /// Everyone who is in, in the order they came.
    pub fn seated(&self) -> Vec<Seated> {
        let Some(exchange) = &self.vaults().sharing.exchange else {
            return Vec::new();
        };
        let seats = exchange.received().roster().seats.iter();
        let seated = seats.map(|seat| Seated {
            seat: seat.id,
            person: seat.person,
            name: self.seat_name(seat.id),
            role: seat.role,
            here: seat.id == exchange.seat(),
            heard_ms: exchange.heard(seat.id),
        });
        seated.collect()
    }

    /// Whose seat it is: by their note, or as they were called when they came.
    pub(crate) fn seat_name(&self, id: Id) -> String {
        let exchange = self.vaults().sharing.exchange.as_ref();
        let seat = exchange.and_then(|e| e.received().roster().seat(id));
        let noted = seat.and_then(|seat| self.names().get(&seat.person).cloned());
        let listed = || Some(exchange?.name(id)?.to_string());
        let name = noted.or_else(listed).unwrap_or_else(|| "成員".into());
        match seat {
            Some(seat) => self.labelled(seat.person, &name),
            None => name,
        }
    }

    /// The name of a person, with their id if another person goes by it too.
    pub(crate) fn labelled(&self, person: Id, name: &str) -> String {
        let members = self.vaults().members();
        match members.iter().any(|m| m.id != person && m.name == name) {
            true => format!("{name}（{:.4}）", person.to_string()),
            false => name.into(),
        }
    }

    /// The invitations that wait, for the owner.
    pub fn invites(&self) -> Vec<Open> {
        let Some((shared, owner)) = self.vaults().shared().zip(self.vaults().owner()) else {
            return Vec::new();
        };
        let owner = owner.public();
        let open = shared.invites.iter().map(|invited| {
            let id = invited.code.invite;
            let request = match self.vaults().sharing.requests.get(&id) {
                None => Asks::Nothing,
                Some(Answered::Unreadable) => Asks::Unreadable,
                Some(Answered::Changed) => Asks::Changed,
                Some(Answered::Someone(request)) => {
                    let words = code(shared.space, &invited.code).words(&owner, &request.keys);
                    Asks::Someone(request.name.clone(), words)
                }
            };
            Open {
                invite: id,
                name: self
                    .names()
                    .get(&invited.person)
                    .map_or_else(String::new, |name| self.labelled(invited.person, name)),
                reads: invited.reads,
                until_ms: invited.until_ms,
                ended: invited.until_ms <= self.now_ms(),
                request,
            }
        });
        open.collect()
    }

    /// Lets in who answered an invitation, after both sides compared the letters.
    pub fn admit(&mut self, invite: Id) -> Result<(), ShareError> {
        let owner = self.vaults().owner().filter(|_| self.lets_in());
        let owner = owner.ok_or(ShareError::NotOwner)?;
        self.may_admit()?;
        let sharing = &self.vaults().sharing;
        let request = match sharing.requests.get(&invite) {
            Some(Answered::Someone(request)) => Some(request.clone()),
            _ => None,
        };
        let shared = self.vaults().shared();
        let mut invites = shared.iter().flat_map(|shared| &shared.invites);
        let invited = invites.find(|open| open.code.invite == invite).cloned();
        let now = self.now_ms();
        let (Some(request), Some(invited)) =
            (request, invited.filter(|invited| invited.until_ms > now))
        else {
            return Err(ShareError::NoRequest);
        };
        let manager = self.vaults().me(Home::Team);
        let name = self.names().get(&invited.person).cloned();
        let name = name.unwrap_or_else(|| request.name.clone());
        let role = match self.role_of(invited.person) {
            Some(role) => role,
            None if invited.person == manager => Role::Owner,
            None if invited.reads => Role::Reader,
            None => Role::Editor,
        };
        let who = Admission {
            keys: request.keys,
            role,
            person: invited.person,
            name: &name,
            invite: Some(invite),
        };
        let (vaults, clock, rng) = self.parts();
        let both = vaults.team.as_mut().zip(vaults.sharing.exchange.as_mut());
        let (team, exchange) = both.ok_or(ShareError::NotOwner)?;
        exchange.admit(team, &owner, &who, clock, rng)?;
        // If this fails, it is done after the next trip.
        let _ = self.tidy();
        Ok(())
    }

    /// Whether all that is in the shared folder came the last time.
    fn has_reached(&self) -> Result<(), ShareError> {
        let sharing = &self.vaults().sharing;
        let reached = sharing.reached_ms.is_some() && sharing.failed.is_none();
        reached.then_some(()).ok_or(ShareError::NotYet)
    }

    /// Whether the list of members ends here for certain, so that it can go on.
    fn may_admit(&self) -> Result<(), ShareError> {
        self.has_reached()?;
        let sharing = &self.vaults().sharing;
        if sharing.exchange.as_ref().is_some_and(Exchange::is_replaced) {
            return Err(ShareError::Replaced);
        }
        let short = sharing.exchange.as_ref().is_some_and(Exchange::is_short);
        (!short).then_some(()).ok_or(ShareError::ShortList)
    }

    /// Takes back an invitation.
    pub fn withdraw(&mut self, invite: Id) -> Result<(), ShareError> {
        self.vaults_mut().sharing.requests.remove(&invite);
        self.change_space(|shared| shared.invites.retain(|open| open.code.invite != invite))
    }

    /// Forgets the invitations that someone came by.
    fn tidy(&mut self) -> Result<(), ShareError> {
        let exchange = self.vaults().sharing.exchange.as_ref();
        let seats = exchange.map(|exchange| &exchange.received().roster().seats);
        let used: BTreeSet<Id> = seats
            .into_iter()
            .flatten()
            .filter_map(|seat| seat.invite)
            .collect();
        let used = |open: &Invited| used.contains(&open.code.invite);
        let shared = self.vaults().shared();
        if shared.is_some_and(|shared| shared.invites.iter().any(used)) {
            self.change_space(|shared| shared.invites.retain(|open| !used(open)))?;
        }
        Ok(())
    }

    /// Takes in what a seat has sent, however much it is.
    pub fn allow(&mut self, seat: Id) {
        if let Some(exchange) = &mut self.vaults_mut().sharing.exchange {
            exchange.allow(seat);
        }
    }

    /// Brings all attachments, however much they are.
    pub fn allow_files(&mut self) {
        if let Some(exchange) = &mut self.vaults_mut().sharing.exchange {
            exchange.allow_files();
        }
    }

    /// Looks through the shared folder on the next trips, and puts back what is missing.
    pub fn repair(&mut self) {
        if let Some(exchange) = &mut self.vaults_mut().sharing.exchange {
            exchange.repair();
        }
    }

    /// Puts the right files in the place of the wrong ones that were found.
    pub fn replace_wrong(&mut self) -> Result<(), ShareError> {
        if !self.lets_in() {
            return Err(ShareError::NotOwner);
        }
        if let Some(exchange) = &mut self.vaults_mut().sharing.exchange {
            exchange.replace_wrong();
        }
        Ok(())
    }

    /// Whether something was written that the others do not have yet.
    pub fn unsent(&self) -> bool {
        self.kept_as_reader().next().is_some() || self.waiting_to_send()
    }

    /// Local edits left behind when the seat became read-only.
    fn kept_as_reader(&self) -> impl Iterator<Item = Id> + '_ {
        let vaults = self.vaults();
        let exchange = vaults.sharing.exchange.as_ref();
        let reader = exchange.is_some_and(|exchange| !exchange.may_write());
        let team = vaults.team.as_ref().filter(|_| reader);
        team.into_iter()
            .flat_map(|team| team.pending().map(|(id, _)| id))
    }

    /// Work for a future trip, excluding changes that can only stay here.
    fn waiting_to_send(&self) -> bool {
        let vaults = self.vaults();
        let both = vaults.team.as_ref().zip(vaults.sharing.exchange.as_ref());
        both.is_some_and(|(team, exchange)| {
            let writes = team.pending().next().is_some() || !exchange.is_uploaded();
            let lists = vaults.sharing.listed != exchange.listed() || exchange.is_building();
            // Also while it cannot go: it is still only here.
            let may = exchange.may_write() && !exchange.is_retired();
            may && writes || self.lets_in() && lists
        })
    }

    /// How long to stay after a trip before the next one; `None` if there is nowhere to go.
    /// `active` says whether the user does something here.
    pub fn pause(&self, active: bool) -> Option<Duration> {
        let vaults = self.vaults();
        let asks = vaults.waiting().is_some();
        if !asks && (vaults.sharing.exchange.is_none() || !vaults.team.as_ref()?.writes()) {
            return None;
        }
        let sharing = &vaults.sharing;
        // What cannot go for now is not worth hurrying for.
        let held = sharing.exchange.as_ref().is_some_and(|exchange| {
            exchange.is_broken() || exchange.may_write() && !exchange.writes()
        });
        Some(match active {
            _ if sharing.failed.is_some() || sharing.asking_failed.is_some() => FAILED,
            _ if !held && self.waiting_to_send() => UNSENT,
            true => ACTIVE,
            false => QUIET,
        })
    }

    /// What to do in the shared folder now, if anything is exchanged.
    pub fn trip(&mut self) -> Result<Option<Trip>, Error> {
        let mut legs: Vec<Leg> = self.round()?.into_iter().collect();
        let waiting = self.vaults().waiting();
        let waiting = waiting.and_then(|space| Some((space.id(), space.shared.as_ref()?)));
        if let Some((of, shared)) = waiting {
            legs.extend(
                shared
                    .asking
                    .as_ref()
                    .map(|Asking { code: asked, name }| Leg {
                        folder: PathBuf::from(&shared.folder),
                        of,
                        entries: 0,
                        what: What::Enter(code(shared.space, asked), keys(shared), name.clone()),
                    }),
            );
        }
        Ok((!legs.is_empty()).then_some(Trip(legs)))
    }

    /// What to do there for the space that is open.
    fn round(&mut self) -> Result<Option<Leg>, Error> {
        let now = self.now_ms();
        let space = self.vaults().space();
        let shared = space.and_then(|space| Some((space.id(), space.shared.clone()?)));
        let Some((of, shared)) = shared else {
            return Ok(None);
        };
        let (vaults, ..) = self.parts();
        let both = vaults.team.as_mut().zip(vaults.sharing.exchange.as_ref());
        let Some((team, exchange)) = both.filter(|(team, _)| team.writes()) else {
            return Ok(None);
        };
        let invites = shared.invites.iter().filter(|open| open.until_ms > now);
        let invites = invites.map(|open| open.code.invite).collect();
        let entries = exchange.listed();
        let errand = exchange.errand(team, shared.owner.is_some(), invites)?;
        Ok(errand.map(|errand| Leg {
            folder: PathBuf::from(&shared.folder),
            of,
            entries,
            what: What::Round(Box::new(errand)),
        }))
    }

    fn come_round(&mut self, found: Found, entries: u32) -> Result<Arrival, SaveError> {
        self.take_requests(&found);
        let failed = found.failed();
        let (vaults, clock, rng) = self.parts();
        let both = vaults.team.as_mut().zip(vaults.sharing.exchange.as_mut());
        let Some((team, exchange)) = both else {
            return Ok(Arrival::default());
        };
        let taken = exchange.take(team, found, clock, rng);
        let stored = taken.and_then(|(changed, more)| {
            let sent = exchange.send(team, clock, rng)?;
            Ok((changed, more, sent))
        });
        // What was brought may not all be here then.
        let (changed, more, sent) = stored.inspect_err(|_| {
            vaults.sharing.failed = Some(io::ErrorKind::Other);
        })?;
        let now = clock.now_ms();
        let behind = exchange.behind();
        let left_out = exchange.next().is_some_and(|next| !exchange.is_in(next));
        vaults.sharing.list_is(behind);
        // Who stays was chosen for a space that another has taken the place of by now.
        if left_out {
            vaults.sharing.plan.take_if(|plan| !plan.is_apart());
        }
        vaults.sharing.failed = failed;
        if failed.is_none() {
            vaults.sharing.reached_ms = Some(now);
            vaults.sharing.listed = entries;
        }
        self.renamed(changed.iter().copied());
        // If this fails, it is done after the next trip.
        let _ = self.tidy();
        Ok(Arrival {
            changed,
            again: more || sent,
            joined: false,
        })
    }

    fn take_requests(&mut self, found: &Found) {
        let Some((shared, owner)) = self.vaults().shared().zip(self.vaults().owner()) else {
            return;
        };
        let owner = owner.public();
        let read = found.requests().iter().filter_map(|(id, file)| {
            let mut open = shared.invites.iter();
            let invited = open.find(|open| open.code.invite == *id)?;
            let request = code(shared.space, &invited.code).read(&owner, file);
            Some((*id, request.ok()))
        });
        let read: Vec<_> = read.collect();
        let requests = &mut self.vaults_mut().sharing.requests;
        for (id, next) in read {
            let now = Answered::then(requests.get(&id), next);
            requests.insert(id, now);
        }
    }

    /// All that the user should know about the exchange, in words.
    pub fn troubles(&self) -> Vec<String> {
        let sharing = &self.vaults().sharing;
        let mut said = Vec::new();
        for kind in [sharing.failed, sharing.asking_failed]
            .into_iter()
            .flatten()
        {
            let words = unreached(kind).to_string();
            if !said.contains(&words) {
                said.push(words);
            }
        }
        let troubles = sharing.exchange.iter().flat_map(Exchange::troubles);
        said.extend(troubles.map(|trouble| self.tell_trouble(&trouble)));
        if sharing.stuck {
            let words = "換過來以前沒送出的修改有些帶不過來，舊的檔案都保留著，請不要刪除。";
            said.push(words.into());
        }
        match &sharing.left {
            Some(words) => said.push(words.clone()),
            None if self.keeps_one(true) => said.push(ASIDE.into()),
            None => {}
        }
        if self.keeps_one(false) {
            said.push(GONE.into());
        }
        let kept = self.kept_as_reader().count();
        if kept > 0 {
            said.push(format!("有 {kept} 則修改在改成只能看以前沒送出，只留在這台電腦。要送給同事，請主管改回可以修改。"));
        }
        if sharing.strange {
            said.push("那份邀請是另一個團隊的，沒有加入。這台電腦仍在原來的團隊空間。".into());
        }
        said
    }

    fn tell_trouble(&self, trouble: &Trouble) -> String {
        let of = |seat: &Id| self.seat_name(*seat);
        match trouble {
            Trouble::TwoLists => {
                "成員名單出現兩個不同版本，已停止同步。請主管重新建立團隊空間。".into()
            }
            Trouble::Copied => {
                "這個筆記庫是還原或複製來的，要重新加入才能送出修改。請按「共用」。".into()
            }
            Trouble::List => "共用資料夾裡的成員名單有損壞，先用到正確的部分。".into(),
            Trouble::NewerList => "團隊有人使用較新的版本，請更新程式。".into(),
            Trouble::Stopped(seat, Stop::Forked) => format!(
                "{}的檔案出現兩個不同版本，已停止接收。請主管重新邀請。",
                of(seat)
            ),
            Trouble::Stopped(seat, _) => {
                format!("{}送來的檔案不符規則，已停止接收。", of(seat))
            }
            Trouble::Waits(seat, Wait::Program) => {
                format!("{}使用較新的版本，請更新程式才能收到。", of(seat))
            }
            Trouble::Waits(seat, _) => {
                format!("{}的檔案還沒到齊或有損壞，會再試。", of(seat))
            }
            Trouble::Much(seat) => format!("{}一次送來很多資料，要接收嗎？", of(seat)),
            Trouble::Unsent(id) => {
                let name = self.names().get(id).cloned().unwrap_or_default();
                format!("「{name}」無法送給同事，修改只留在這台電腦。")
            }
            Trouble::MuchFiles(len) => {
                format!("還有 {} 的附件，要下載嗎？請按「共用」。", size(*len))
            }
            Trouble::Gone => {
                "共用資料夾少了收過的檔案，可能被刪除或換回舊的。請選「檢查共用資料夾」補回。"
                    .into()
            }
            Trouble::Out => {
                "主管重建了團隊空間，裡面沒有這台電腦。要繼續使用，請主管重新邀請。".into()
            }
            Trouble::TwoNext => {
                "出現兩個重建的團隊空間，沒有自動選。請主管再重建一次，修改先留在這台電腦。".into()
            }
            Trouble::OtherNext => {
                "重建的團隊空間和這裡的內容對不上，沒有換過去。請主管確認是不是本人重建的。".into()
            }
            Trouble::ChangedNext => {
                "現在看到的重建團隊空間和之前看到的不是同一個，沒有換過去，修改先留在這台電腦。請向主管確認；主管重建的沒錯時，請主管重新邀請。".into()
            }
            Trouble::Unbuilt => "重建時有檔案讀不出來，還不能讓其他人換過來。請再重建一次。".into(),
            Trouble::Absent(n) => {
                format!("有 {n} 個附件不在共用資料夾裡。等有的人同步後會自動補上，也可以請對方選「檢查共用資料夾」。")
            }
            Trouble::Passed => {
                "成員名單在別台電腦改過，或這台是還原來的，先不能邀請或重建。要改由這台管理，請按「共用」裡的「由這台接手」。".into()
            }
            Trouble::ShortList(seat) => format!(
                "{}看過比較新的成員名單，這裡還缺一部分，先不能核准。請對方選「檢查共用資料夾」補回；補不回來時請重建團隊空間。",
                of(seat)
            ),
            Trouble::Broken => {
                "這台電腦有還沒送出的檔案讀不出來，之後的修改暫時送不出去，下次同步會再試。一直出現時，請從每日備份還原，再重新加入。"
                    .into()
            }
            Trouble::Replaced => {
                "重建過的團隊空間現在找不到，修改先留在這台電腦。請主管確認共用資料夾，救不回來時，請主管重新邀請。"
                    .into()
            }
            Trouble::Spoiled(n) => {
                format!("共用資料夾裡有 {n} 個附件損壞。請有那些附件的人選「檢查共用資料夾」，再由主管換成正確的。")
            }
        }
    }

    /// How long the attachments are that wait for the user to agree, if there are any.
    pub fn much_files(&self) -> Option<u64> {
        let exchange = self.vaults().sharing.exchange.iter();
        let mut troubles = exchange.flat_map(Exchange::troubles);
        troubles.find_map(|trouble| match trouble {
            Trouble::MuchFiles(len) => Some(len),
            _ => None,
        })
    }

    /// The seats that sent so much that the user is asked.
    pub fn much(&self) -> Vec<Id> {
        let exchange = self.vaults().sharing.exchange.iter();
        let much = exchange
            .flat_map(Exchange::troubles)
            .filter_map(|trouble| match trouble {
                Trouble::Much(seat) => Some(seat),
                _ => None,
            });
        much.collect()
    }
}

/// What is said as long as the vault of a space before is kept and the user has not put
/// the notice away.
const ASIDE: &str = "舊的團隊空間有內容沒有搬過來，檔案仍留在這台電腦，不在備份裡，請不要刪除。";

const GONE: &str = "換過來以前的內容不在這台電腦的筆記資料夾裡，沒送出的修改沒有搬過來。如果做過還原，舊的檔案在 before-restore- 開頭的資料夾，請不要刪除。";

/// Whether a vault that does not open for this reason never will by itself.
fn hopeless(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Damaged
            | ErrorKind::Unusable
            | ErrorKind::NotFound
            | ErrorKind::WrongSecretOrDamaged
    )
}

/// Whether what failed for this reason may well work the next time.
fn passing(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::NewerVersion
            | ErrorKind::Locked
            | ErrorKind::Io
            | ErrorKind::Cancelled
            | ErrorKind::OutOfMemory
    )
}

/// Whether a seat that goes on to another space starts out retired there. `before` says
/// whether it was retired, if the old vault can tell.
fn born_retired(same_seat: bool, before: Option<bool>) -> bool {
    same_seat && before.unwrap_or(true)
}

/// Whether a note has nothing but its name.
fn says_nothing(note: &Note) -> bool {
    note.text.trim().is_empty()
        && note.files.is_empty()
        && note.tags.is_empty()
        && note.aliases.is_empty()
}

/// Why the folder was not reached.
fn unreached(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::PermissionDenied => "沒有共用資料夾的寫入權限，修改先留在這台電腦。",
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
            "共用資料夾已滿，修改先留在這台電腦。"
        }
        io::ErrorKind::Other => "上一次同步沒有完成，下一次會再試。",
        io::ErrorKind::InvalidInput => "共用資料夾裡有捷徑或連結，為了安全沒有使用。",
        io::ErrorKind::ArgumentListTooLong => {
            "共用資料夾裡有資料夾的檔案超過 10 萬個，已停止同步。請主管清掉不相關的檔案。"
        }
        _ => "目前連不上共用資料夾，修改先留在這台電腦，連上後會自動送出。",
    }
}

impl<C: Clock, R: Rng> Desk<RealDisk, C, R> {
    /// Asks to be let into the space of an invitation. A space of the user with nothing in
    /// it but their name makes room for it.
    pub fn ask_in(&mut self, place: &Place, invitation: &str) -> Result<(), ShareError> {
        let handed = Handed::parse(invitation).ok_or(ShareError::NoInvite)?;
        if !self.vaults().mine.writes() {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        let mut instead = None;
        match self.standing() {
            Standing::None | Standing::Waits(_) => {}
            Standing::Alone if self.is_bare()? => self.drop_space(place)?,
            Standing::Shared if self.vaults().shared_id() == Some(handed.invite.space) => {
                if !self.is_out() {
                    return Err(ShareError::Seated);
                }
                instead = self.vaults().space().map(|space| space.vault);
            }
            // Whether it comes from this one is known once the list is there.
            Standing::Shared if self.vaults().leaving().is_some() => {
                return Err(ShareError::Busy);
            }
            Standing::Shared if !self.lets_in() => {
                instead = self.vaults().space().map(|space| space.vault);
            }
            _ => return Err(ShareError::HasNotes),
        }
        let keys = SeatKeys::random(&mut SystemRng)?;
        let mut shared = share_with(handed.invite.space, &keys, handed.folder);
        shared.instead = instead;
        self.vaults_mut().sharing.strange = false;
        self.ask(place, shared, &handed.invite, handed.name)
    }

    /// Asks to be let into a space. Another code takes the place of the one before.
    fn ask(
        &mut self,
        place: &Place,
        mut shared: Shared,
        invite: &Invite,
        name: String,
    ) -> Result<(), ShareError> {
        if self.vaults().waiting().is_some() {
            self.stop_asking(place)?;
        }
        shared.asking = Some(Asking {
            code: Asked {
                invite: invite.id,
                password: invite.stored(),
            },
            name,
        });
        place.make_space(self.personal(), Id([0; 16]), Some(shared))?;
        self.show_aside(place);
        Ok(())
    }

    /// No longer asks to be let in.
    pub fn stop_asking(&mut self, place: &Place) -> Result<(), ShareError> {
        let space = self.vaults().waiting().cloned();
        let space = space.ok_or(ShareError::NoRequest)?;
        let sharing = &mut self.vaults_mut().sharing;
        (sharing.answer, sharing.asking_failed) = (None, None);
        Ok(place.drop_space(self.personal(), &space)?)
    }

    /// Gives this computer another seat, as the user has the key of the list. For one
    /// whose vault was put back from a copy.
    pub fn come_back(&mut self, place: &Place) -> Result<(), ShareError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        let owner = self.vaults().owner().ok_or(ShareError::NotOwner)?;
        self.has_reached()?;
        if !self.may_come_back() {
            return Err(ShareError::Seated);
        }
        // What is still to be brought over would be left behind.
        if self.vaults().leaving().is_some() {
            return Err(ShareError::Busy);
        }
        // A new seat here would have no place in the space that was made from this one.
        if self.has_next() {
            return Err(ShareError::GoOn);
        }
        let exchange = self.vaults().sharing.exchange.as_ref();
        let behind = exchange.map_or(0, Exchange::behind);
        if self.vaults_mut().sharing.warns(behind) {
            return Err(ShareError::Behind);
        }
        let old = self.vaults().space().cloned();
        let (space, old) = old
            .and_then(|space| Some((space.vault, space.shared?)))
            .ok_or(ShareError::NotOwner)?;
        let person = self.vaults().me(Home::Team);
        let name = self.names().get(&person).cloned();
        let name = name.unwrap_or_else(|| "主管".into());
        let keys = SeatKeys::random(&mut SystemRng)?;
        let mut shared = share_with(old.space, &keys, old.folder);
        (shared.owner, shared.invites) = (old.owner, old.invites);
        shared.instead = Some(space);
        // If it stops after this, it goes on as for everyone who has asked.
        let invite = Invite::new(old.space, &mut SystemRng)?;
        self.ask(place, shared, &invite, name.clone())?;
        let who = Admission {
            keys: keys.public(),
            role: Role::Owner,
            person,
            name: &name,
            invite: None,
        };
        let list = match self.admit_own(&owner, &who) {
            Ok(list) => list,
            Err(error) => {
                // It may be stored although that failed, and then the keys are needed:
                // without them nobody could use the seat.
                if self.surely_unlisted(place, who.keys.id()) {
                    let _ = self.stop_asking(place);
                }
                return Err(error);
            }
        };
        // If this fails, the seat is let in already, and the next trip finishes it as for
        // anyone who has asked, so the request stays.
        Ok(self.come_in(place, &list, None)?)
    }

    /// Lets another seat of this computer in. Gives the list with it.
    fn admit_own(&mut self, owner: &Signing, who: &Admission) -> Result<Vec<Vec<u8>>, ShareError> {
        let (vaults, clock, rng) = self.parts();
        let both = vaults.team.as_mut().zip(vaults.sharing.exchange.as_mut());
        let (team, exchange) = both.ok_or(ShareError::NotOwner)?;
        exchange.admit(team, owner, who, clock, rng)?;
        Ok(exchange.list(team)?)
    }

    /// Reads the space anew from the disk, as what is in memory after an error may not be
    /// what is stored, and says whether its list certainly has no such seat.
    fn surely_unlisted(&mut self, place: &Place, seat: Id) -> bool {
        let Some(space) = self.vaults().space().cloned() else {
            return false;
        };
        self.leave_team();
        let Ok(mut team) = place.open_space(&space) else {
            return false;
        };
        // Without it the space is only read, as after unlocking.
        let _ = team.start_writing(false, self.parts().1);
        self.join(team);
        if self.vaults_mut().open_exchange().is_err() {
            return false;
        }
        let exchange = self.vaults().sharing.exchange.as_ref();
        exchange.is_some_and(|exchange| exchange.received().roster().seat(seat).is_none())
    }

    /// Keeps the vault of a space where it is, out of use. As it says that it took its
    /// own place, it is neither opened nor copied any more.
    fn set_aside(&mut self, mut space: Space, here: bool) -> Result<(), SaveError> {
        let vault = space.vault;
        if let Some(shared) = &mut space.shared {
            shared.instead = Some(vault);
            shared.noted = false;
        }
        self.keep_space(space)?;
        // It was just open, or did not open.
        self.vaults_mut().keep_aside(vault, here);
        Ok(())
    }

    /// Brings over what was not sent from the vault whose place this one has taken, once
    /// everything has come. Then nothing is left there that anyone could miss, or else
    /// it is kept. Gives what changed, and whether there is more to do at once.
    fn take_over(&mut self, place: &Place) -> Result<(BTreeSet<Id>, bool), SaveError> {
        let nothing = || (BTreeSet::new(), false);
        let exchange = self.vaults().sharing.exchange.as_ref();
        let ready = exchange.is_some_and(Exchange::is_settled) && !self.vaults().sharing.stuck;
        let old = self.vaults().leaving().filter(|_| ready).cloned();
        let kept = old.and_then(|old| Some((old.shared.clone()?, old)));
        let Some((shared, old)) = kept else {
            return Ok(nothing());
        };
        let (vaults, clock, rng) = self.parts();
        let both = vaults.team.as_mut().zip(vaults.sharing.exchange.as_mut());
        let Some((team, exchange)) = both else {
            return Ok(nothing());
        };
        let open = || {
            let mut from = place.open_space(&old)?;
            let there = Exchange::open(&mut from, keys(&shared), shared.space)?;
            Ok::<_, Error>((from, there))
        };
        // It may not be here, as after a restore that did not bring it.
        let here = place.space_there(&old);
        let (mut from, there) = match open() {
            Ok(opened) => opened,
            Err(error) => {
                note("Share", error.kind);
                // While it cannot be told whether it is here, it is tried again.
                let Some(here) = here else {
                    return Ok(nothing());
                };
                if !here || hopeless(error.kind) {
                    self.set_aside(old, here)?;
                    // One that is not here is told of by [`GONE`].
                    if here {
                        let words = "換過來以前的內容打不開，沒送出的修改沒有帶過來。舊的檔案仍留在這台電腦，不在備份裡，請不要刪除。";
                        self.vaults_mut().sharing.left = Some(words.into());
                    }
                } else {
                    self.vaults_mut().sharing.stuck |= !passing(error.kind);
                }
                return Ok(nothing());
            }
        };
        let unread = from.unreadable().len();
        let taken = exchange.take_over(team, (&there, &mut from), clock, rng);
        let unread = unread + exchange.left_behind();
        // Nothing can be moved or removed while it is open.
        drop(from);
        match taken {
            Ok(Over::Done(changed)) if unread == 0 => {
                place.drop_space(self.personal(), &old)?;
                Ok((changed, true))
            }
            Ok(Over::Again) => Ok((BTreeSet::new(), true)),
            Ok(Over::Later) => Ok(nothing()),
            Ok(Over::Done(changed)) => {
                self.set_aside(old, true)?;
                let words = format!(
                    "換過來以前有 {unread} 份修改讀不出來，沒有帶過去。舊的檔案仍留在這台電腦，裡面可能還有沒搬完的內容，不在備份裡，請不要刪除。"
                );
                self.vaults_mut().sharing.left = Some(words);
                Ok((changed, true))
            }
            Err(error) => {
                let mut again = false;
                if let SaveError::Store(error) = error {
                    note("Share", error.kind);
                    again = passing(error.kind);
                }
                self.vaults_mut().sharing.stuck |= !again;
                Ok(nothing())
            }
        }
    }

    /// Whether there never was anything in the space but the name of the user: no other
    /// object, and nothing in the note about them, now or before.
    fn is_bare(&mut self) -> Result<bool, Error> {
        let me = self.vaults().me(Home::Team);
        let Some(team) = &mut self.vaults_mut().team else {
            return Ok(false);
        };
        let alone = team.objects().all(|(id, ..)| id == me) && team.unreadable().is_empty();
        let (gone, whole) = team.deleted()?;
        if !(alone && gone.is_empty() && whole) {
            return Ok(false);
        }
        let (older, whole) = team.older(me)?;
        let older = older.iter().filter_map(|older| match &older.object {
            Object::Note(note) => Some(&**note),
            _ => None,
        });
        let mut states = team.note(me).into_iter().chain(older);
        Ok(whole && states.all(says_nothing))
    }

    fn drop_space(&mut self, place: &Place) -> Result<(), ShareError> {
        let space = self.vaults().space().cloned();
        let space = space.ok_or(ShareError::NoRequest)?;
        let me = self.vaults().me(Home::Team);
        self.leave_team();
        let done = place.drop_space(self.personal(), &space);
        if done.is_err() && !space.waits() {
            // It is still theirs.
            if let Ok(mut team) = place.open_space(&space) {
                let _ = team.start_writing(false, self.parts().1);
                self.join(team);
            }
        }
        done?;
        self.renamed([me]);
        Ok(())
    }

    /// Takes in what a trip brought. Everything the user has open must have been saved
    /// before, as it may change.
    pub fn arrive(&mut self, place: &Place, brought: Brought) -> Result<Arrival, SaveError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        let mut arrival = Arrival::default();
        for part in brought.0 {
            // Receiving can have stored new names or deletions before sending fails.
            let part = self
                .arrive_part(place, part)
                .inspect_err(|_| self.relist())?;
            arrival.changed.extend(part.changed);
            arrival.again |= part.again;
            arrival.joined |= part.joined;
        }
        Ok(arrival)
    }

    fn arrive_part(&mut self, place: &Place, part: Part) -> Result<Arrival, SaveError> {
        // Meanwhile the user may have turned to another space.
        let space = match part.back {
            Back::Round(_) => self.vaults().space(),
            Back::Enter(_) => self.vaults().waiting(),
        };
        let folder = space.and_then(|space| space.shared.as_ref());
        // Or to another folder.
        let folder = folder.is_some_and(|shared| Path::new(&shared.folder) == part.folder);
        if space.map(Space::id) != Some(part.of) || !folder {
            return Ok(Arrival::default());
        }
        match part.back {
            Back::Round(found) => {
                let mut arrival = self.come_round(*found, part.entries)?;
                let sharing = &self.vaults().sharing;
                if !arrival.again && sharing.failed.is_none() {
                    let (changed, again) = self.take_over(place)?;
                    arrival.again = again;
                    self.renamed(changed.iter().copied());
                    arrival.changed.extend(changed);
                }
                Ok(arrival)
            }
            Back::Enter(Err(error)) => {
                self.vaults_mut().sharing.asking_failed = Some(error.kind());
                Ok(Arrival::default())
            }
            Back::Enter(Ok(answer)) => {
                let now = self.now_ms();
                let sharing = &mut self.vaults_mut().sharing;
                sharing.asking_failed = None;
                // With an exchange, only its own trips say when the folder was reached.
                if sharing.exchange.is_none() {
                    sharing.reached_ms = Some(now);
                }
                sharing.answer = Some(answer);
                let sharing = &mut self.vaults_mut().sharing;
                if let Some(Answer::In(list)) = &mut sharing.answer {
                    let list = std::mem::take(list);
                    if self.is_strange(&list) {
                        // Nothing of here goes there.
                        let _ = self.stop_asking(place);
                        self.vaults_mut().sharing.strange = true;
                        return Ok(Arrival::default());
                    }
                    self.come_in(place, &list, None)?;
                    return Ok(Arrival {
                        again: true,
                        joined: true,
                        ..Arrival::default()
                    });
                }
                Ok(Arrival::default())
            }
        }
    }

    /// Whether the space with this list, which would take the place of the one here, neither
    /// was made from that nor has the same owner.
    fn is_strange(&self, list: &[Vec<u8>]) -> bool {
        let waiting = self.vaults().waiting();
        let waiting = waiting.and_then(|space| space.shared.as_ref());
        let Some(waiting) = waiting.filter(|shared| shared.instead.is_some()) else {
            return false;
        };
        let here = self.vaults().sharing.exchange.as_ref();
        let first = list.first();
        let first = first.and_then(|first| Roster::begin(waiting.space, first).ok());
        let both = here.map(|exchange| exchange.received().roster()).zip(first);
        !both.is_some_and(|(here, there)| {
            let origin = there.origin.map(|origin| origin.space);
            here.owner == there.owner || origin == Some(here.space)
        })
    }

    /// Whether the seat for this new space is one that was retired in the space whose
    /// place it takes.
    fn seat_was_retired(&self, shared: &Shared) -> bool {
        let old = shared.instead.and_then(|instead| {
            let mut spaces = self.vaults().mine.spaces();
            spaces.find(|space| space.vault == instead)?.shared.as_ref()
        });
        let Some(old) = old else {
            return false;
        };
        let here = self.vaults().sharing.exchange.as_ref();
        let here = here.filter(|exchange| exchange.received().roster().space == old.space);
        let same_seat = old.space != shared.space && old.seat == shared.seat;
        born_retired(same_seat, here.map(Exchange::is_retired))
    }

    /// The owner has let this computer in, or this is a space that was made here, with what
    /// is in it. It may have stopped here before.
    fn come_in(
        &mut self,
        place: &Place,
        list: &[Vec<u8>],
        built: Option<Built>,
    ) -> Result<(), SaveError> {
        let Some((space, shared)) = self.vaults().waiting().and_then(|space| {
            let shared = space.shared.clone()?;
            Some((space.clone(), shared))
        }) else {
            return Ok(());
        };
        let keys = keys(&shared);
        let person = person_in(shared.space, list, &keys)?;
        let space = Space {
            me: person,
            shared: Some(Shared {
                asking: None,
                ..shared.clone()
            }),
            ..space
        };
        let retired = self.seat_was_retired(&shared);
        let mut team = place.open_space(&space)?;
        let (_, clock, rng) = self.parts();
        team.start_writing(false, clock)?;
        let begin = match retired {
            true => Exchange::begin_retired,
            false => Exchange::begin,
        };
        let mut exchange = begin(&mut team, keys, shared.space, list, (clock, rng))?;
        if let Some(built) = built {
            exchange.adopt(&mut team, built, clock, rng)?;
        }
        let (vaults, clock, rng) = self.parts();
        if let Some(before) = &vaults.sharing.exchange {
            exchange.saw_replaced(&mut team, before, (clock, rng))?;
        }
        self.keep_space(space)?;
        let reached_ms = self.vaults().sharing.reached_ms;
        self.leave_team();
        self.vaults_mut().sharing = Sharing {
            exchange: Some(exchange),
            reached_ms,
            ..Sharing::default()
        };
        self.join(team);
        Ok(())
    }
}

/// Who has the seat with these keys.
fn person_in(space: Id, list: &[Vec<u8>], keys: &SeatKeys) -> Result<Id, Error> {
    let damaged = |_| Error::new(ErrorKind::Damaged);
    let mut entries = list.iter();
    let first = entries.next().ok_or(ErrorKind::Damaged)?;
    let mut roster = Roster::begin(space, first).map_err(damaged)?;
    for entry in entries {
        roster.add(entry).map_err(damaged)?;
    }
    let seat = roster.seat(keys.public().id());
    Ok(seat.ok_or(ErrorKind::Damaged)?.person)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use fastnotes_team::seat::SeatPublic;

    use super::{
        applicant, born_retired, hopeless, passing, whole_path, Answered, ErrorKind, Request,
        Sharing,
    };

    fn asked(key: u8, name: &str) -> Request {
        let keys = SeatPublic {
            signing: [key; 32],
            sealing: [key; 32],
        };
        Request {
            keys,
            name: name.into(),
        }
    }

    #[test]
    fn the_name_of_who_asks_stays_in_its_place() {
        assert_eq!(applicant(" 王\r\n小\t明 "), "王  小 明");
        assert_eq!(applicant("王」核對字「"), "王核對字");
        assert_eq!(applicant(&"長".repeat(50)), "長".repeat(40));
        assert_eq!(applicant(" 「」\n"), "沒有名字");
        assert!(!applicant("王\u{202e}明").contains('\u{202e}'));
    }

    #[test]
    fn a_device_is_no_folder_however_its_slashes_lean() {
        let paths = [
            r"\\.\pipe\x",
            r"\\?\c:\x",
            "//./pipe/x",
            r"/\?\x",
            r"\/.\x",
            "//?\\x",
        ];
        for path in paths {
            assert_eq!(whole_path(path), None, "{path}");
        }
    }

    #[test]
    fn a_list_that_lacks_its_end_again_is_told_again() {
        let mut sharing = Sharing::default();
        assert!(sharing.warns(1));
        assert!(!sharing.warns(1));
        sharing.list_is(1);
        assert!(!sharing.warns(1));
        sharing.list_is(0);
        assert!(sharing.warns(1));
    }

    #[test]
    fn a_list_that_lacks_more_than_before_is_told_again() {
        let mut sharing = Sharing::default();
        assert!(sharing.warns(2));
        assert!(!sharing.warns(1));
        assert!(!sharing.warns(2));
        assert!(sharing.warns(3));
        assert!(!sharing.warns(3));
        assert!(!sharing.warns(0));
        assert!(sharing.warns(1));
    }

    #[test]
    fn a_retired_seat_stays_so_where_it_goes_on() {
        assert!(born_retired(true, Some(true)));
        assert!(born_retired(true, None));
        assert!(!born_retired(true, Some(false)));
        assert!(!born_retired(false, Some(true)));
    }

    #[test]
    fn what_may_work_later_is_not_given_up() {
        use ErrorKind::*;
        for kind in [NewerVersion, Locked, Io, Cancelled, OutOfMemory] {
            assert!(passing(kind) && !hopeless(kind), "{kind:?}");
        }
        for kind in [Damaged, Unusable, NotFound, WrongSecretOrDamaged] {
            assert!(hopeless(kind) && !passing(kind), "{kind:?}");
        }
    }

    #[test]
    fn the_name_that_came_first_stays() {
        let first = Answered::then(None, Some(asked(1, "王「一」")));
        let again = Answered::then(Some(&first), Some(asked(1, "李二")));
        let Answered::Someone(request) = again else {
            panic!("{again:?}");
        };
        assert_eq!(request.name, "王一");
    }
}

#[cfg(test)]
mod bare_tests {
    use fastnotes_note::File;

    use super::*;

    /// A space that is not shared takes no files through the screen, so this is asked here.
    #[test]
    fn a_note_with_only_a_file_a_tag_or_another_name_says_something() {
        let mut note = Note::new(1);
        note.title = "李美玲".into();
        note.text = " \n\u{3000}".into();
        assert!(says_nothing(&note));
        let file = File {
            id: Id([1; 16]),
            len: 1,
            name: "a.txt".into(),
        };
        let mut with = [note.clone(), note.clone(), note];
        with[0].files.push(file);
        with[1].tags.push(Id([1; 16]));
        with[2].aliases.push("美玲".into());
        assert!(with.iter().all(|note| !says_nothing(note)));
    }
}
