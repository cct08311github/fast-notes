//! What the page about sharing shows, and what the line on it does. What that is depends on
//! how this computer stands towards the others.

use fastnotes_core::id::Id;
use fastnotes_team::folder::Answer;
use fastnotes_team::roster::Role;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::real_disk::RealDisk;
use zeroize::Zeroizing;

use super::{invited_to, whole_path, Asks, Open, Seated, ShareError, Standing};
use crate::desk::Desk;
use crate::files::size;
use crate::place::Place;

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

/// What the line did.
#[derive(Debug, PartialEq, Eq)]
pub enum Did {
    /// The space is shared now.
    Shared,
    /// This is to be handed to whom it is for.
    Invited(Zeroizing<String>),
    /// The user asks to be let in.
    Asked,
}

/// The name in the line that invites, and whether they may only read.
fn person(line: &str) -> (&str, bool) {
    let line = line.trim();
    let line = line.strip_prefix("邀請").map_or(line, str::trim_start);
    let rest = ["唯讀", "唯读"]
        .iter()
        .find_map(|end| line.strip_suffix(end));
    // Without the space it is a part of the name.
    match rest.filter(|rest| rest.ends_with(char::is_whitespace)) {
        Some(rest) => (rest.trim_end(), true),
        None => (line, false),
    }
}

/// What someone who asked to be let in waits for.
fn waits_for(answer: Option<&Answer>) -> &'static str {
    match answer {
        None => "正在把申請送到共用資料夾…",
        Some(Answer::NoSpace) => {
            "在共用資料夾裡還找不到團隊空間。請主管先開著程式連上一次，這裡會自動再試。"
        }
        Some(Answer::Waits(_)) => "申請已送出。請和主管當面或打電話核對這組字，相同才讓主管核准：",
        Some(Answer::Taken) => "這份邀請已經被別人用掉了。請立刻告訴主管，並請主管重新邀請。",
        Some(Answer::In(_)) => "主管已核准，正在接收團隊的內容…",
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// What the page shows now.
    pub fn share_page(&self) -> Page {
        let standing = self.standing();
        let mut page = Page {
            said: self.tell_standing(&standing),
            ..Page::default()
        };
        match standing {
            Standing::None => page.line = Some(Line::Invitation),
            Standing::Alone => {
                page.line = Some(Line::Folder);
                page.folder = Some("選擇資料夾");
            }
            Standing::Waits(answer) => {
                page.asks = true;
                if let Some(Answer::Waits(letters)) = answer {
                    page.letters = Some(letters);
                }
            }
            Standing::Shared => {
                let vaults = self.vaults();
                let waits = vaults.waiting().is_some();
                page.line = match self.lets_in() {
                    true => Some(Line::Person),
                    false => (!waits).then_some(Line::Another),
                };
                page.folder = Some("換資料夾");
                if waits {
                    page.asks = true;
                    let answer = vaults.sharing.answer.clone();
                    page.said
                        .insert(0, (waits_for(answer.as_ref()).into(), false));
                    if let Some(Answer::Waits(letters)) = answer {
                        page.letters = Some(letters);
                    }
                }
                if self.is_out() && self.lets_in() {
                    page.rows.push(Row {
                        of: Of::Again,
                        title: "這台電腦要重新加入".into(),
                        detail: "換一個新的身分，還沒送出的修改會一起帶過去".into(),
                        agree: Some("重新加入"),
                        take_back: None,
                    });
                }
                let mut rebuild = self.rebuild_rows();
                // What someone has to do comes first.
                let first = |row: &Row| matches!(row.of, Of::Next | Of::Plan);
                if rebuild.first().is_some_and(first) {
                    page.rows.append(&mut rebuild);
                }
                let invites = self.invites();
                let invites = invites.iter().map(|open| self.invite_row(open));
                page.rows.extend(invites);
                page.rows.extend(self.much_files().map(|len| Row {
                    of: Of::Files,
                    title: "很多附件等著下載".into(),
                    detail: format!("共 {}，會存在這台電腦", size(len)),
                    agree: Some("下載"),
                    take_back: None,
                }));
                let much = self.much();
                let seated = self.seated();
                let seated = seated
                    .iter()
                    .map(|seated| self.seat_row(seated, much.contains(&seated.seat)));
                page.rows.extend(seated);
                page.rows.extend(self.folder_rows());
                page.rows.append(&mut rebuild);
            }
            Standing::Broken => {}
        }
        page
    }

    fn tell_standing(&self, standing: &Standing) -> Vec<(String, bool)> {
        let said = |words: &str| (words.to_string(), false);
        let mut all = match standing {
            Standing::None => vec![
                said("還沒有團隊空間。"),
                said("主管請在左邊輸入自己的姓名建立；同事請在下面貼上主管給的邀請。"),
            ],
            Standing::Alone => vec![
                said("團隊空間目前只在這台電腦上，同事還看不到。"),
                said("指定一個大家都能寫入的共用資料夾，就能開始邀請。放進去的內容都有加密。"),
            ],
            Standing::Waits(answer) => vec![said(waits_for(answer.as_ref()))],
            Standing::Shared if !self.in_team() => vec![said("正在接收團隊的內容…")],
            Standing::Shared => match &self.vaults().sharing.exchange {
                Some(exchange) if exchange.is_building() => {
                    vec![said(
                        "正在把內容放到重建的團隊空間，好了以後其他人就能換過來…",
                    )]
                }
                Some(exchange) if !exchange.received().is_whole() => {
                    vec![said("正在接收團隊的內容…")]
                }
                _ => Vec::new(),
            },
            Standing::Broken => vec![("團隊空間沒有開啟成功，目前不會同步。".to_string(), true)],
        };
        if let Some(folder) = self.folder() {
            all.push((format!("共用資料夾：{folder}"), false));
        }
        if matches!(standing, Standing::Shared) {
            all.push((
                match self.reached_ms() {
                    Some(ms) if self.is_out() => {
                        format!("上次連上：{}，重新加入後才能送出修改", self.time(ms))
                    }
                    Some(ms) if self.unsent() => {
                        format!("上次連上：{}，還有修改等著送出", self.time(ms))
                    }
                    Some(ms) => format!("上次連上：{}，修改都已送出", self.time(ms)),
                    None => "開啟程式後還沒有連上過".into(),
                },
                false,
            ));
        }
        if self.vaults().leaving().is_some() {
            all.push(said(
                "換過來以前還沒送出的修改，收完團隊的內容後會自動帶過來。",
            ));
        }
        all.extend(self.troubles().into_iter().map(|words| (words, true)));
        all
    }

    /// How the exchange is going, in a few words.
    pub fn tell_sync(&self) -> Option<String> {
        if self.standing() != Standing::Shared {
            return None;
        }
        Some(match self.reached_ms() {
            _ if !self.troubles().is_empty() => "同步有問題".into(),
            _ if self.has_next() => "團隊空間已重建".into(),
            Some(ms) => format!("{} 同步", self.time(ms).trim_start_matches("今天 ")),
            None => "還沒同步".into(),
        })
    }

    fn invite_row(&self, open: &Open) -> Row {
        let kind = if open.reads { "，只能看" } else { "" };
        let (detail, agree) = match &open.request {
            _ if open.ended => ("邀請已過期，請重新邀請".into(), None),
            Asks::Nothing => {
                let until = self.time(open.until_ms);
                (
                    format!("已邀請{kind}，等對方申請，{until} 前有效。邀請等於鑰匙，請只交給本人"),
                    None,
                )
            }
            Asks::Unreadable => (
                "收到不正確的申請，可能有人動過檔案。請取消後重新邀請".into(),
                None,
            ),
            Asks::Someone(name, letters) => (
                format!("「{name}」申請加入{kind}。核對字：{letters}"),
                Some("核對相同，核准"),
            ),
        };
        Row {
            of: Of::Invite(open.invite),
            title: open.name.clone(),
            detail,
            agree,
            take_back: Some("取消邀請"),
        }
    }

    /// What was found in the shared folder, and what can be done about it.
    fn folder_rows(&self) -> Vec<Row> {
        let Some(exchange) = &self.vaults().sharing.exchange else {
            return Vec::new();
        };
        let repair = exchange.repaired();
        let left = repair.map_or(0, |repair| repair.left());
        let wrong = repair.map_or(0, |repair| repair.wrong());
        let mut rows = Vec::new();
        if left == 0 && wrong > 0 && self.lets_in() {
            rows.push(Row {
                of: Of::Wrong,
                title: format!("共用資料夾裡有 {wrong} 個檔案內容不符"),
                detail: "可以換成這台電腦上的正確內容，原來的檔案改名留著".into(),
                agree: Some("換成正確的"),
                take_back: None,
            });
        }
        let detail = match repair {
            Some(_) if left > 0 => format!("檢查中，還有 {left} 個檔案"),
            Some(repair) => {
                let mut said = match repair.back() {
                    0 => "檢查過了，沒有補回檔案".to_string(),
                    back => format!("檢查過了，補回 {back} 個檔案"),
                };
                if wrong > 0 {
                    said += &format!("；{wrong} 個內容不符，由主管決定是否換掉");
                }
                if repair.lost() > 0 {
                    said += &format!("；{} 個這台電腦也沒有，請在別台再檢查一次", repair.lost());
                }
                said
            }
            None => "補回被刪掉的檔案，不會動到其他檔案".into(),
        };
        rows.push(Row {
            of: Of::Folder,
            title: "檢查共用資料夾".into(),
            detail,
            agree: (left == 0).then_some("檢查並補回"),
            take_back: None,
        });
        rows
    }

    fn seat_row(&self, seated: &Seated, much: bool) -> Row {
        let role = match seated.role {
            Role::Owner => "主管",
            Role::Editor => "成員",
            Role::Reader => "只能看",
        };
        let heard = match seated.heard_ms {
            _ if seated.here => "這台電腦".into(),
            Some(ms) => format!("最近一次修改：{}", self.time(ms)),
            None => "還沒有收到過修改".into(),
        };
        let detail = match much {
            true => format!("{role}・一次送來很多資料，確認沒問題才接收"),
            false => format!("{role}・{heard}"),
        };
        let row = Row {
            of: Of::Seat(seated.seat),
            title: seated.name.clone(),
            detail,
            agree: much.then_some("接收"),
            take_back: None,
        };
        match self.is_planning() {
            true => self.plan_row(seated, row),
            false => row,
        }
    }

    /// What the line would do, in words.
    pub fn preview_share(&self, line: Line, text: &str) -> Result<String, ShareError> {
        if line != Line::Person {
            if let Some(folder) = invited_to(text) {
                return Ok(format!("Enter 申請加入，會連到：{folder}"));
            }
        }
        match line {
            Line::Invitation | Line::Another => Err(ShareError::NoInvite),
            Line::Folder => {
                let folder = whole_path(text).ok_or(ShareError::NoFolder)?;
                Ok(format!("Enter 用這個資料夾和同事共用：{folder}"))
            }
            Line::Person => Ok(match person(text) {
                (name, true) => format!("Enter 邀請 {name}，只能看"),
                (name, false) => format!("Enter 邀請 {name}"),
            }),
        }
    }

    /// Whether the user may write in the team space.
    pub fn writes_team(&self) -> bool {
        self.vaults()
            .may_change(crate::vaults::Home::Team, Id([0; 16]), None)
    }

    /// Whether the open note may be changed by this user.
    pub fn may_edit(&self) -> bool {
        let open = self.open_note().zip(self.home());
        open.is_none_or(|(id, home)| self.vaults().may_change(home, id, None))
    }
}

impl<C: Clock, R: Rng> Desk<RealDisk, C, R> {
    /// Does what the line says.
    pub fn share_line(&mut self, place: &Place, line: Line, text: &str) -> Result<Did, ShareError> {
        if line != Line::Person && invited_to(text).is_some() {
            return self.ask_in(place, text).map(|()| Did::Asked);
        }
        match line {
            Line::Invitation | Line::Another => Err(ShareError::NoInvite),
            Line::Folder => self.share(text).map(|()| Did::Shared),
            Line::Person => {
                let (name, reads) = person(text);
                self.invite(name, reads).map(Did::Invited)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::person;

    #[test]
    fn who_only_reads_is_told_from_a_name() {
        assert_eq!(person(" 李美玲 "), ("李美玲", false));
        assert_eq!(person("邀請 李美玲　唯讀"), ("李美玲", true));
        assert_eq!(person("王唯讀"), ("王唯讀", false));
        assert_eq!(person("唯讀"), ("唯讀", false));
    }
}
