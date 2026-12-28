//! Making the space anew, as someone has left or a computer was lost, and going where it is
//! then (`docs/team.md` §8). The manager first says who stays; nothing is done before that.

use std::collections::BTreeSet;

use fastnotes_core::id::Id;
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::Shared;
use fastnotes_team::exchange::{Exchange, Gap};
use fastnotes_team::invite::Invite;
use fastnotes_team::roster::Role;
use fastnotes_team::seat::{SeatKeys, Signing};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng, SystemRng};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::{Error, ErrorKind};

use super::{keys, share_with, Seated, ShareError};
use crate::desk::{note, Desk};
use crate::page::{Of, Row};
use crate::place::Place;
use crate::vaults::Home;

/// Who is to be in the space that is made from this one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The seats that are not in it any more.
    out: BTreeSet<Id>,
    /// The people of whom it changes whether they may only read.
    turned: BTreeSet<Id>,
    /// It is another space, to which everyone has to be invited, with this user as its
    /// manager.
    apart: bool,
    /// What had not all come when the user was told of it.
    told: Option<BTreeSet<Gap>>,
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Whether this vault is complete, so that another space may be made from it.
    fn may_plan(&self) -> Result<(), ShareError> {
        self.may_leave()?;
        match self.is_out() {
            true => Err(ShareError::NotYet),
            false => Ok(()),
        }
    }

    /// Whether this computer can go to the space that was made from this one. One that
    /// was put back can, if the user has the key of the list: it sends nothing there
    /// before it has another seat.
    fn may_go_on(&self) -> Result<(), ShareError> {
        self.may_leave()?;
        match self.needs_invitation() {
            true => Err(ShareError::NotYet),
            false => Ok(()),
        }
    }

    /// Whether only another invitation gets this computer on. Who has the key of the
    /// list needs none.
    fn needs_invitation(&self) -> bool {
        self.is_out() && self.vaults().owner().is_none()
    }

    /// Whether all that is needed to leave this space is here.
    fn may_leave(&self) -> Result<(), ShareError> {
        let vaults = self.vaults();
        let sharing = &vaults.sharing;
        let exchange = sharing.exchange.as_ref().ok_or(ShareError::NotOwner)?;
        if exchange.is_building() || vaults.leaving().is_some() || vaults.waiting().is_some() {
            return Err(ShareError::Busy);
        }
        let sent = vaults
            .team
            .as_ref()
            .is_some_and(|team| !team.sent().is_empty());
        // Otherwise there may be something in the folder that is not here.
        if sharing.reached_ms.is_none() || sharing.failed.is_some() || !sent {
            return Err(ShareError::NotYet);
        }
        Ok(())
    }

    /// Lets the user say who stays, or start over with everyone by invitation: who does
    /// not have the key of the list can do nothing else.
    pub fn plan(&mut self, apart: bool) -> Result<(), ShareError> {
        self.may_plan()?;
        let apart = apart || !self.lets_in();
        if !apart && self.is_made_anew() {
            return Err(ShareError::GoOn);
        }
        let plan = Plan {
            apart,
            ..Plan::default()
        };
        self.vaults_mut().sharing.plan = Some(plan);
        Ok(())
    }

    /// Whether there is one space that was made from this one, to which the others go.
    fn is_made_anew(&self) -> bool {
        let exchange = self.vaults().sharing.exchange.as_ref();
        exchange.and_then(Exchange::next).is_some()
    }

    /// Forgets the plan.
    pub fn drop_plan(&mut self) {
        self.vaults_mut().sharing.plan = None;
    }

    /// Whether the user is saying who stays.
    pub fn is_planning(&self) -> bool {
        self.vaults().sharing.plan.is_some()
    }

    /// Whether the user can go to a space that takes the place of this one.
    pub(super) fn has_next(&self) -> bool {
        let exchange = self.vaults().sharing.exchange.as_ref();
        let next = exchange.and_then(|exchange| Some((exchange, exchange.next()?)));
        next.is_some_and(|(exchange, next)| exchange.is_in(next))
    }

    /// Who or what has not all come, by name.
    fn lacks(&self, gaps: BTreeSet<Gap>) -> String {
        let names: Vec<String> = gaps
            .into_iter()
            .map(|gap| match gap {
                Gap::Seat(seat) => self.seat_name(seat),
                Gap::More => "共用資料夾裡還沒收完的內容".into(),
                Gap::Copy => "上次重建前的內容".into(),
            })
            .collect();
        names.join("、")
    }

    /// Takes a computer out of the plan, or back into it.
    pub fn plan_seat(&mut self, seat: Id) {
        if let Some(plan) = &mut self.vaults_mut().sharing.plan {
            turn(&mut plan.out, seat);
        }
    }

    /// Changes in the plan whether who has this seat may only read.
    pub fn plan_role(&mut self, seat: Id) {
        let exchange = self.vaults().sharing.exchange.as_ref();
        let seat = exchange.and_then(|e| e.received().roster().seat(seat));
        let person = seat.map(|seat| seat.person);
        if let Some((plan, person)) = self.vaults_mut().sharing.plan.as_mut().zip(person) {
            turn(&mut plan.turned, person);
        }
    }

    /// The row of a seat while the user says who stays.
    pub(super) fn plan_row(&self, seated: &Seated, row: Row) -> Row {
        let sharing = &self.vaults().sharing;
        let Some(plan) = sharing.plan.as_ref().filter(|plan| !plan.apart) else {
            return Row { agree: None, ..row };
        };
        if seated.here {
            return Row { agree: None, ..row };
        }
        if plan.out.contains(&seated.seat) {
            return Row {
                detail: "重建時移出，之後的內容看不到".into(),
                agree: None,
                take_back: Some("留下"),
                ..row
            };
        }
        let turned = plan.turned.contains(&seated.person);
        let (detail, agree) = match (seated.role, turned) {
            (Role::Owner, _) => (row.detail, None),
            (Role::Editor, false) => (row.detail, Some("改成只能看")),
            (Role::Reader, false) => (row.detail, Some("改成可以修改")),
            (Role::Editor, true) => ("重建後只能看".into(), Some("改回可以修改")),
            (Role::Reader, true) => ("重建後可以修改".into(), Some("改回只能看")),
        };
        Row {
            detail,
            agree,
            take_back: Some("移出"),
            ..row
        }
    }

    /// The rows about making the space anew, or going where it is now.
    pub(super) fn rebuild_rows(&self) -> Vec<Row> {
        let row = |of, title: &str, detail: String, agree, take_back| Row {
            of,
            title: title.into(),
            detail,
            agree,
            take_back,
        };
        let sharing = &self.vaults().sharing;
        let Some(exchange) = &sharing.exchange else {
            return Vec::new();
        };
        if let Some(next) = exchange.next().filter(|next| exchange.is_in(next)) {
            let people = exchange.people(next).into_iter();
            let names: Vec<_> = people
                .map(|(person, name)| self.labelled(person, &name))
                .collect();
            let mut detail = format!("留下的人：{}。沒送出的修改會一起帶過去", names.join("、"));
            if exchange.is_behind(next) {
                detail += "；原來的空間還有沒收到的修改，可以等一下再換";
            }
            if !exchange.split_in(next).is_empty() {
                detail += "；有人的檔案出現過兩個版本，以主管那台電腦的為準";
            }
            let agree = match self.may_go_on() {
                Ok(()) => {
                    if self.is_out() {
                        detail += "；換過去以後，還要按「重新加入」才能送出修改";
                    }
                    Some("換過去")
                }
                // Without the button, say why in the sense of the error.
                Err(error) => {
                    detail += match error {
                        ShareError::Busy => "；現在還不能換：上一次的內容還在搬，請等一下",
                        _ if self.needs_invitation() => "；現在不能換：這台電腦要請主管重新邀請",
                        _ => "；現在還不能換：要先連上共用資料夾，把修改送完",
                    };
                    None
                }
            };
            let title = "主管重建了團隊空間";
            return vec![row(Of::Next, title, detail, agree, None)];
        }
        let busy = self.may_plan() == Err(ShareError::Busy);
        // Whoever has them brings them along, but nobody can be sure that someone does.
        let (lacking, start) = match exchange.lacking() {
            0 => (String::new(), ["開始重建", "開始另建"]),
            n => (
                format!("還缺 {n} 個附件，建議等下載完；沒有人有的會找不回來。"),
                ["缺附件仍要重建", "缺附件仍要另建"],
            ),
        };
        // Said again as long as the user has been told and it is still so.
        let told = sharing.plan.as_ref().and_then(|plan| plan.told.as_ref());
        let gaps = told.map(|_| exchange.gaps()).unwrap_or_default();
        let (lacking, start) = match gaps.is_empty() {
            true => (lacking, start),
            false => {
                let words = format!(
                    "還沒收齊：{}。重建後這些還沒收到的內容不會帶過去，仍留在他們的電腦。{lacking}",
                    self.lacks(gaps)
                );
                let start = match exchange.lacking() {
                    0 => ["仍要重建", "仍要另建"],
                    _ => start,
                };
                (words, start)
            }
        };
        let anew = exchange.next().is_some();
        match &sharing.plan {
            _ if busy => Vec::new(),
            Some(plan) if plan.apart => {
                let detail = format!(
                    "{lacking}由你當主管，現有內容都帶過去，每個人都要重新邀請。修改歷史留不下來"
                );
                let title = "另建團隊空間";
                vec![row(Of::Plan, title, detail, Some(start[1]), Some("取消"))]
            }
            Some(plan) => {
                let out = match plan.out.len() {
                    0 => "換新的金鑰".to_string(),
                    out => format!("移出 {out} 台電腦（也請資訊人員收回資料夾權限）並換新的金鑰"),
                };
                let detail = format!("{lacking}{out}，其他人按一次確認就能繼續。修改歷史留不下來");
                let apart = "主管的金鑰可能外洩時才用，每個人都要重新邀請";
                vec![
                    row(
                        Of::Plan,
                        "重建團隊空間",
                        detail,
                        Some(start[0]),
                        Some("取消"),
                    ),
                    row(
                        Of::Apart,
                        "全部重新邀請",
                        apart.into(),
                        Some("改成這樣"),
                        None,
                    ),
                ]
            }
            None if self.lets_in() && !anew => {
                let detail = "有人離開、電腦遺失或要改權限時使用。先選誰留下，再開始";
                let title = "重建團隊空間";
                vec![row(
                    Of::Rebuild,
                    title,
                    detail.into(),
                    Some("選擇誰留下"),
                    None,
                )]
            }
            None if exchange.may_write() => {
                let detail = "主管的電腦和備份都沒有了才用，由你用這台電腦的內容接手";
                let title = "另建團隊空間";
                vec![row(Of::Apart, title, detail.into(), Some("準備另建"), None)]
            }
            None => Vec::new(),
        }
    }
}

impl Plan {
    /// Whether it is for another space, to which everyone has to be invited.
    pub(super) fn is_apart(&self) -> bool {
        self.apart
    }
}

fn turn(set: &mut BTreeSet<Id>, id: Id) {
    if !set.remove(&id) {
        set.insert(id);
    }
}

impl<C: Clock, R: Rng> Desk<RealDisk, C, R> {
    /// Makes the space anew as planned, and goes there. The others hear of it once all of
    /// it is in the folder.
    pub fn rebuild(&mut self, place: &Place) -> Result<(), ShareError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        self.may_plan()?;
        // The plan is dropped when such a space comes without this computer.
        if !self.is_planning() && self.is_made_anew() {
            return Err(ShareError::GoOn);
        }
        let plan = self.vaults().sharing.plan.clone();
        let plan = plan.ok_or(ShareError::NotYet)?;
        if !plan.apart && !self.lets_in() {
            self.drop_plan();
            return Err(ShareError::PlanLost);
        }
        if !plan.apart && self.is_made_anew() {
            self.drop_plan();
            return Err(ShareError::GoOn);
        }
        self.all_is_here(&plan)?;
        let (vault, old) = self.current()?;
        let (owner, keys) = match plan.apart {
            // Whoever may have the keys of before must not have these.
            true => (
                Signing::random(&mut SystemRng)?,
                SeatKeys::random(&mut SystemRng)?,
            ),
            false => {
                let owner = self.vaults().owner().ok_or(ShareError::NotOwner)?;
                (owner, keys(&old))
            }
        };
        let seated = self.seated();
        let stays = |seat: &&Seated| !plan.apart && !seat.here && !plan.out.contains(&seat.seat);
        let role = |seat: &Seated| match (seat.role, plan.turned.contains(&seat.person)) {
            (Role::Editor, true) => Role::Reader,
            (Role::Reader, true) => Role::Editor,
            (role, _) => role,
        };
        let keep: Vec<_> = seated.iter().filter(stays).collect();
        let keep: Vec<_> = keep.iter().map(|seat| (seat.seat, role(seat))).collect();
        let (vaults, ..) = self.parts();
        let both = vaults.team.as_mut().zip(vaults.sharing.exchange.as_ref());
        let (team, exchange) = both.ok_or(ShareError::NotOwner)?;
        let built = exchange.build(team, (&owner, &keys), &keep, &mut SystemRng)?;

        let mut shared = share_with(built.space, &keys, old.folder);
        shared.owner = Some(owner.stored());
        self.go_to(place, shared, vault, |desk, place| {
            let list = built.list.clone();
            desk.come_in(place, &list, Some(built))
        })?;
        let me = self.vaults().me(Home::Team);
        let mut gone: BTreeSet<Id> = seated.iter().map(|seat| seat.person).collect();
        for seat in &seated {
            if plan.apart || seat.here || !plan.out.contains(&seat.seat) {
                gone.remove(&seat.person);
            }
        }
        gone.remove(&me);
        // If this fails, the space is there all the same, and only their note is as before.
        let left = gone.into_iter().filter_map(|id| self.person_left(id, true));
        let left: Vec<Change> = left.collect();
        if !left.is_empty() {
            if let Err(SaveError::Store(error)) = self.steps(Home::Team, left) {
                note("Share", error.kind);
            }
        }
        Ok(())
    }

    /// Whether what this computer wrote is in the folder, and what the others wrote is
    /// here, or the user has been told what is not and asks again.
    fn all_is_here(&mut self, plan: &Plan) -> Result<(), ShareError> {
        let exchange = self.vaults().sharing.exchange.as_ref();
        let exchange = exchange.ok_or(ShareError::NotOwner)?;
        // What cannot go, as it is damaged or must not, is not waited for.
        let goes = exchange.writes() && !exchange.is_halted() && !exchange.is_broken();
        if goes && !exchange.is_uploaded() {
            return Err(ShareError::NotYet);
        }
        let gaps = exchange.gaps();
        let told = plan.told.as_ref();
        if gaps.is_empty() || told.is_some_and(|told| gaps.is_subset(told)) {
            return Ok(());
        }
        if let Some(plan) = &mut self.vaults_mut().sharing.plan {
            plan.told = Some(gaps);
        }
        Err(ShareError::Uncollected)
    }

    /// Goes to the space that the manager has made from this one.
    pub fn go_on(&mut self, place: &Place) -> Result<(), ShareError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        self.may_go_on()?;
        let exchange = self.vaults().sharing.exchange.as_ref();
        let next = exchange.and_then(|e| e.next().filter(|next| e.is_in(next)));
        let next = next.cloned().ok_or(ShareError::NoRequest)?;
        let (vault, old) = self.current()?;
        let mut shared = share_with(next.space(), &keys(&old), old.folder);
        shared.owner = old.owner;
        self.go_to(place, shared, vault, |desk, place| {
            desk.come_in(place, next.list(), None)
        })
    }

    /// The vault of the space that is open, and what is kept about sharing it.
    fn current(&self) -> Result<([u8; 16], Shared), ShareError> {
        let space = self.vaults().space().cloned();
        let space = space.and_then(|space| Some((space.vault, space.shared?)));
        space.ok_or(ShareError::NotOwner)
    }

    /// Makes a vault for a space that takes the place of the one in `vault`, and goes there.
    fn go_to(
        &mut self,
        place: &Place,
        mut shared: Shared,
        vault: [u8; 16],
        come_in: impl FnOnce(&mut Self, &Place) -> Result<(), SaveError>,
    ) -> Result<(), ShareError> {
        let person = self.vaults().me(Home::Team);
        let name = self.names().get(&person).cloned();
        let name = name.unwrap_or_else(|| "成員".into());
        shared.instead = Some(vault);
        // Until all is in it, it is as one that the user has asked to be let into.
        let invite = Invite::new(shared.space, &mut SystemRng)?;
        self.ask(place, shared, &invite, name)?;
        let done = come_in(self, place);
        if done.is_err() && self.vaults().waiting().is_some() {
            let _ = self.stop_asking(place);
        }
        Ok(done?)
    }
}
