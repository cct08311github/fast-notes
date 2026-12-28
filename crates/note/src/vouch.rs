//! Which logs of the notes in a team space are vouched for, and by what the user did
//! (`docs/format.md` 15.10).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document};
use fastnotes_work::{NoteKind, NoteWork};

use crate::{derived, Damaged, MAX_VOUCHED};

/// Stands for one log, exactly as it is written, below one task, by one person.
pub(crate) type Print = [u8; 16];

/// One log that a person vouches for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Vouch {
    /// The log.
    pub(crate) log: Print,
    /// The words of the task when it was written, or the title if it is below none.
    pub(crate) words: Print,
}

/// A list of these as it is stored and sent.
pub fn vouched_bytes(vouched: &[Vouch]) -> Vec<u8> {
    let parts = vouched.iter().flat_map(|vouch| [vouch.log, vouch.words]);
    parts.collect::<Vec<_>>().into_flattened()
}

/// Reads what [`vouched_bytes`] gave, which is in order and names no log twice.
pub fn read_vouched(bytes: &[u8]) -> Result<Vec<Vouch>, Damaged> {
    let vouch = |bytes: &[u8]| {
        let (log, words) = bytes.split_at_checked(16)?;
        Some(Vouch {
            log: log.try_into().ok()?,
            words: words.try_into().ok()?,
        })
    };
    let vouched: Option<Vec<_>> = bytes.chunks(32).map(vouch).collect();
    let vouched = vouched.ok_or(Damaged)?;
    let ordered = vouched
        .windows(2)
        .all(|two| matches!(two, [a, b] if a.log < b.log));
    ordered.then_some(vouched).ok_or(Damaged)
}

/// How a state of a note came to be, as far as it matters for the logs in it.
#[derive(Clone, Copy, Debug)]
pub enum Cause<'a> {
    /// It was typed, pasted or put together.
    Written,
    /// An action of this program that the user asked for wrote the log of this name.
    Said(Anchor),
    /// It is an older state of the note, for which this was vouched.
    Older(&'a [Vouch]),
    /// The user chose between versions that others made at the same time.
    Chosen,
}

/// A log that names who wrote it, as it stands in a note.
pub(crate) struct Written {
    pub anchor: Anchor,
    pub by: Id,
    pub vouch: Vouch,
    /// Stands for the line alone, wherever it is.
    line: Print,
    /// Neither it nor the task above it shares its name with another line.
    pub alone: bool,
}

/// The logs of a note that name who wrote them, and that have a name themselves as has
/// the task above them.
pub(crate) fn written(id: Id, title: &str, document: &Document) -> Vec<Written> {
    let mut names: HashMap<Anchor, usize> = HashMap::new();
    for anchor in document.lines().iter().filter_map(|l| l.fields().anchor) {
        *names.entry(anchor).or_default() += 1;
    }
    let alone = |anchor: &Anchor| names.get(anchor) == Some(&1);
    // The kind and the title do not change what the logs are.
    let read = NoteWork::read(id, NoteKind::Plain, "", document);
    let below = read.tasks.iter().filter_map(|task| {
        let name = task.at.anchor?;
        let words = words(content(document, task.at.line)?);
        let logs = task.logs.iter();
        Some(logs.map(move |log| (Some(name), words, log)))
    });
    let title = words(title);
    let loose = read.loose_logs.iter().map(|log| (None, title, log));
    let logs = below.flatten().chain(loose);
    logs.filter_map(|(task, words, log)| {
        let (anchor, by) = (log.at.anchor?, log.by?);
        let range = document.lines().get(log.at.line)?.range();
        let line = document.text().get(range)?;
        let line = bare(line);
        let name = task.as_ref().map_or("", Anchor::as_str).as_bytes();
        let length = [u8::try_from(name.len()).ok()?];
        let parts: [&[u8]; 5] = [&id.0, &by.0, &length, name, line.as_bytes()];
        let log = derived(b"fastnotes/v1/team-log", &parts).0;
        Some(Written {
            anchor,
            by,
            vouch: Vouch { log, words },
            line: print_of(line),
            alone: alone(&anchor) && task.as_ref().is_none_or(alone),
        })
    })
    .collect()
}

/// A line without what sets it in and without its end.
fn bare(line: &str) -> &str {
    let line = line.trim_start_matches([' ', '\t']);
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn print_of(line: &str) -> Print {
    derived(b"fastnotes/v1/team-line", &[line.as_bytes()]).0
}

/// The most `^` in one line that are read as names.
const MAX_SIGNS: usize = 32;
/// One more than the longest name of a line.
const LONGEST_SIGN: usize = 17;
/// Stands for names that are not kept one by one.
const UNKEPT: &str = "";
/// Stands for a sign that no name follows, which is no name of a line.
const BARE: &str = "-";

/// The lines in which something like the name of a line is, whatever else they are, by
/// the name and with how often they are there.
type Lines = BTreeMap<String, BTreeMap<Print, usize>>;

fn named(text: &str) -> Lines {
    let mut found = Lines::new();
    for line in text.split('\n').filter(|line| line.contains('^')) {
        let print = print_of(bare(line));
        let crowded = line.matches('^').take(MAX_SIGNS + 1).count() > MAX_SIGNS;
        let signs = if crowded { 1 } else { MAX_SIGNS };
        for rest in line.split('^').skip(1).take(signs) {
            let end = rest.find(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit());
            let name = rest.get(..end.unwrap_or(rest.len())).unwrap_or_default();
            // Longer than any name of a line: what is after that tells nothing.
            let name = name.get(..LONGEST_SIGN).unwrap_or(name);
            // Also with no name after the sign: the rest of it may be on another line.
            let name = if name.is_empty() { BARE } else { name };
            // A line with too many signs, or one more name than is kept, stands for all
            // names, as they are not told apart.
            let full = found.len() >= MAX_VOUCHED && !found.contains_key(name);
            let name = if crowded || full { UNKEPT } else { name };
            let lines = found.entry(name.into()).or_default();
            *lines.entry(print).or_default() += 1;
        }
    }
    found
}

/// What a line says between its marker and its fields.
fn content(document: &Document, line: usize) -> Option<&str> {
    let line = document.lines().get(line)?;
    let (from, to) = (line.content.start as usize, line.content.end as usize);
    document.text().get(line.start + from..line.start + to)
}

fn words(text: &str) -> Print {
    let text = text.trim_matches([' ', '\t']);
    derived(b"fastnotes/v1/team-words", &[text.as_bytes()]).0
}

/// What one person vouches for in one note, and what that rests on.
#[derive(Debug, Default)]
pub(crate) struct Mine {
    /// What is vouched for.
    pub vouched: Vec<Vouch>,
    /// Their logs in the note as it was last shown to them, also once it is deleted: what
    /// was there without being vouched for must not be so by bringing the note back.
    seen: BTreeSet<Print>,
    /// Everything vouched for since the vault was opened, so that a line taken out and
    /// put back again by the user is still theirs, about the words it was written for.
    known: BTreeMap<Print, Print>,
    /// The logs among `known` whose name others had at some time. They do not come back
    /// by being put where they were, whatever becomes of those lines in between.
    lost: BTreeSet<Print>,
    /// The names of their logs that were in a note.
    names: BTreeMap<Print, Anchor>,
    /// Names that others have in lines of it other than logs that count. A log of such a
    /// name may be hidden, such as in code, and come out by whatever the user does next.
    foreign: BTreeSet<String>,
}

impl Mine {
    /// Someone who vouches for this, before they saw the note.
    pub fn new(vouched: Vec<Vouch>) -> Self {
        Mine {
            vouched,
            ..Mine::default()
        }
    }

    /// Takes note of what is shown now, which the user made if `own`.
    pub fn show(&mut self, logs: &[Written], text: &str, me: Id, vouched: &[Vouch], own: bool) {
        let mine: Vec<&Written> = logs.iter().filter(|log| log.by == me).collect();
        self.seen = mine.iter().map(|log| log.vouch.log).collect();
        let names = mine.iter().map(|log| (log.vouch.log, log.anchor));
        self.names.extend(names);
        let prints: BTreeSet<Print> = vouched.iter().map(|vouch| vouch.log).collect();
        let mut lines = named(text);
        // Logs that count are where they belong.
        for log in mine.iter().filter(|log| prints.contains(&log.vouch.log)) {
            let count = lines.get_mut(log.anchor.as_str());
            if let Some(count) = count.and_then(|lines| lines.get_mut(&log.line)) {
                *count = count.saturating_sub(1);
            }
        }
        // With such a sign one line may stand for any name, so that the user cannot
        // have taken away any that were there.
        let counts = |lines: &BTreeMap<Print, usize>| lines.values().any(|count| *count > 0);
        let unnamed = [UNKEPT, BARE]
            .iter()
            .any(|name| lines.get(*name).is_some_and(counts));
        // What the user made adds no name, and takes one away only with its last line.
        // But names that were not kept one by one may be any that are still there.
        let unkept = self.foreign.contains(UNKEPT);
        let foreign = lines.iter().filter(|(name, lines)| {
            counts(lines) && (!own || unkept || self.foreign.contains(*name))
        });
        let mut foreign: BTreeSet<String> = foreign.map(|(name, _)| name.clone()).collect();
        if own && unnamed {
            foreign.append(&mut self.foreign);
        }
        self.foreign = foreign;
        let vouches = vouched.iter().map(|vouch| (vouch.log, vouch.words));
        self.known.extend(vouches);
        self.vouched = vouched.to_vec();
    }

    /// To be called once what others made was shown: whatever was vouched for and has a
    /// name that they have in it, or a name that is not known, is not to be put back any
    /// more. That goes also for what is vouched for now, which counts until the user
    /// takes it out.
    pub fn forget_brought(&mut self) {
        let brought = |log: &&Print| {
            let name = self.names.get(*log);
            name.is_none_or(|name| self.brought(*name))
        };
        let brought: Vec<Print> = self.known.keys().filter(brought).copied().collect();
        self.lost.extend(brought);
    }

    /// What is vouched for when the user makes the note into one with these logs.
    ///
    /// Only what the user did counts, which is how it differs from what was shown to
    /// them. What someone else took out or changed in it stays vouched for as it was.
    /// The words a log was written about never change, whoever changes the task.
    pub fn next(&self, logs: &[Written], me: Id, cause: Cause) -> Vec<Vouch> {
        let mine = logs.iter().filter(|log| log.by == me);
        let now: BTreeMap<Print, &Written> = mine.map(|log| (log.vouch.log, log)).collect();
        let kept = self.vouched.iter();
        // What they saw and is not there any more they took out.
        let kept = kept.filter(|v| !self.seen.contains(&v.log) || now.contains_key(&v.log));
        let mut next: BTreeMap<Print, Print> = kept.map(|v| (v.log, v.words)).collect();
        for (print, log) in now {
            if self.seen.contains(&print) {
                continue;
            }
            let words = match cause {
                Cause::Said(name) if log.anchor == name => Some(log.vouch.words),
                Cause::Older(vouched) => {
                    let vouch = vouched.iter().find(|vouch| vouch.log == print);
                    vouch.map(|vouch| vouch.words)
                }
                _ => None,
            };
            let known = || match cause {
                // To choose what others made is not to say it again.
                Cause::Chosen => None,
                _ => self
                    .known
                    .get(&print)
                    .filter(|_| !self.lost.contains(&print) && !self.brought(log.anchor)),
            };
            if let Some(words) = words.or_else(|| known().copied()) {
                next.entry(print).or_insert(words);
            }
        }
        let next = next.into_iter();
        next.map(|(log, words)| Vouch { log, words }).collect()
    }

    /// Whether others have this name in what is shown, maybe with more after it, or only
    /// its beginning.
    fn brought(&self, name: Anchor) -> bool {
        let name = name.as_str();
        let mut after = self.foreign.range(name.to_string()..);
        let longer = after.next().is_some_and(|other| other.starts_with(name));
        let mut starts = (0..name.len()).filter_map(|end| name.get(..end));
        // `starts` has the empty one, which is `UNKEPT`.
        self.foreign.contains(BARE) || longer || starts.any(|start| self.foreign.contains(start))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ME: Id = Id([9; 16]);
    const NOTE: Id = Id([1; 16]);

    fn logs(text: &str) -> Vec<Written> {
        written(NOTE, "標題", &Document::parse(text.into()).unwrap())
    }

    /// Of the logs in this text, those that count, and whether under other words.
    fn valid(text: &str, vouched: &[Vouch]) -> Vec<(String, bool)> {
        let logs = logs(text).into_iter().filter(|log| log.alone);
        let found = logs.filter_map(|log| {
            let vouch = vouched.iter().find(|v| v.log == log.vouch.log)?;
            Some((log.anchor.as_str().into(), vouch.words != log.vouch.words))
        });
        found.collect()
    }

    /// What others made of the note, or I.
    fn show(mine: &mut Mine, text: &str, vouched: &[Vouch], own: bool) {
        mine.show(&logs(text), text, ME, vouched, own);
    }

    /// Shows me one text, with what I vouch for so far, and lets me make another of it.
    fn edit(mine: &mut Mine, shown: &str, to: &str, cause: Cause) -> Vec<Vouch> {
        let vouched = mine.vouched.clone();
        show(mine, shown, &vouched, false);
        let next = mine.next(&logs(to), ME, cause);
        show(mine, to, &next, true);
        next
    }

    fn said() -> (Mine, String) {
        let mut mine = Mine::default();
        let text = format!("- [ ] 選廠商 ^t\n  - [!log] 可以 k:note by:[n:{ME}] ^a\n");
        let name = Cause::Said(Anchor::parse("a").unwrap());
        let next = edit(&mut mine, "- [ ] 選廠商 ^t\n", &text, name);
        assert_eq!(valid(&text, &next), [("a".into(), false)]);
        (mine, text)
    }

    #[test]
    fn what_others_put_in_never_becomes_mine() {
        let (mut mine, text) = said();
        let forged = format!("{text}  - [!log] 同意 k:note by:[n:{ME}] ^b\n");
        // Hidden under a name that is there twice, until I take the other away.
        let twice = format!("{forged}- 別的 ^b\n");
        for (shown, to) in [
            (forged.as_str(), format!("{forged}更多\n")),
            (twice.as_str(), forged.clone()),
            // Below another task, from where I move it.
            (
                forged.as_str(),
                forged.replace("  - [!log] 同意", "- [ ] 乙 ^u\n  - [!log] 同意"),
            ),
        ] {
            let next = edit(&mut mine, shown, &to, Cause::Written);
            assert_eq!(valid(&to, &next), [("a".into(), false)], "{to}");
        }
    }

    #[test]
    fn what_others_do_to_my_log_does_not_take_it_back() {
        let (mut mine, text) = said();
        // Someone took it out, I wrote on, and someone put it in again.
        let next = edit(
            &mut mine,
            "- [ ] 選廠商 ^t\n",
            "- [ ] 選廠商 ^t\n我\n",
            Cause::Written,
        );
        assert_eq!(valid(&text, &next), [("a".into(), false)]);
        // Someone gave its name to another line, and I wrote on.
        let twice = format!("{text}- 別的 ^a\n");
        let next = edit(&mut mine, &twice, &format!("{twice}我\n"), Cause::Written);
        assert_eq!(valid(&twice, &next), []);
        assert_eq!(valid(&text, &next), [("a".into(), false)]);
    }

    #[test]
    fn a_log_that_i_took_out_cannot_be_put_back_by_others() {
        let (mut mine, text) = said();
        let without = "- [ ] 選廠商 ^t\n";
        let next = edit(&mut mine, &text, without, Cause::Written);
        assert_eq!(valid(&text, &next), []);
        let next = edit(&mut mine, &text, &format!("{text}我\n"), Cause::Written);
        assert_eq!(valid(&text, &next), []);
        // I can, as long as the program runs.
        let next = edit(&mut mine, without, &text, Cause::Written);
        assert_eq!(valid(&text, &next), [("a".into(), false)]);
    }

    /// What others hid is not said again by what I do around it.
    #[test]
    fn a_log_that_others_put_back_in_disguise_does_not_come_out_as_mine() {
        let (_, text) = said();
        let without = "- [ ] 選廠商 ^t\n";
        let log = text.replace(without, "");
        let hidden = [
            format!("{without}```\n{log}```\n"),
            format!("{without}\n{log}"),
            format!("{without}  - 別的\n  {log}"),
            text.replace(" ^t", ""),
            text.replace("  - [!log]", "  x- [!log]"),
            text.replace("^a", "^ab"),
            format!("- 又\n{log}{without}"),
        ];
        for hidden in &hidden {
            let (mut mine, text) = said();
            edit(&mut mine, &text, without, Cause::Written);
            let next = edit(&mut mine, hidden, &text, Cause::Written);
            assert_eq!(valid(&text, &next), [], "{hidden}");
            // Also not after some other thing, or if they put it there before I took mine
            // out.
            let (mut mine, text) = said();
            let both = format!("{text}{hidden}");
            edit(&mut mine, &both, &format!("{hidden}我\n"), Cause::Written);
            edit(&mut mine, &format!("{hidden}我\n"), hidden, Cause::Written);
            let next = edit(&mut mine, hidden, &text, Cause::Written);
            assert_eq!(valid(&text, &next), [], "{hidden}");
            // What I did to my own I can take back, also at the next start.
            for restarted in [false, true] {
                let (mut mine, text) = said();
                if restarted {
                    let last = mine.vouched.clone();
                    mine = Mine::default();
                    show(&mut mine, &text, &last, false);
                }
                let next = mine.next(&logs(hidden), ME, Cause::Written);
                show(&mut mine, hidden, &next, true);
                let next = mine.next(&logs(&text), ME, Cause::Written);
                assert_eq!(valid(&text, &next), [("a".into(), false)], "{hidden}");
            }
        }
    }

    #[test]
    fn other_words_above_my_log_are_told() {
        let (mut mine, text) = said();
        let others = text.replace("選廠商", "不選廠商");
        let next = edit(&mut mine, &others, &format!("{others}我\n"), Cause::Written);
        assert_eq!(valid(&others, &next), [("a".into(), true)]);
        // Its fields are not its words.
        let due = text.replace("選廠商 ", "選廠商 due:2027-01-05 ");
        assert_eq!(valid(&due, &next), [("a".into(), false)]);

        // Nor does it stay the same if it is I who change them.
        let better = text.replace("選廠商", "選新的廠商");
        let next = edit(&mut mine, &text, &better, Cause::Written);
        assert_eq!(valid(&better, &next), [("a".into(), true)]);
        assert_eq!(valid(&text, &next), [("a".into(), false)]);
        // What others made of it does not become what I said by my changing that.
        let last = others.replace("不選", "都不選");
        let next = edit(&mut mine, &others, &last, Cause::Written);
        assert_eq!(valid(&last, &next), [("a".into(), true)]);
    }
    /// Deletes the note and brings it back, in one way or the other.
    fn back(mine: &mut Mine, text: &str, restarted: bool) -> Vec<(String, bool)> {
        let last = mine.vouched.clone();
        let mut new = Mine::default();
        let (mine, cause) = match restarted {
            true => (&mut new, Cause::Older(&last)),
            false => (mine, Cause::Written),
        };
        let next = mine.next(&logs(text), ME, cause);
        show(mine, text, &next, true);
        valid(text, &next)
    }

    #[test]
    fn deleting_and_bringing_back_says_nothing_new() {
        for restarted in [false, true] {
            // Under words that others put there.
            let (mut mine, text) = said();
            let others = text.replace("選廠商", "不選廠商");
            let vouched = mine.vouched.clone();
            show(&mut mine, &others, &vouched, false);
            assert_eq!(back(&mut mine, &others, restarted), [("a".into(), true)]);

            // A log that I took out, and that others put back.
            let (mut mine, text) = said();
            let next = edit(&mut mine, &text, "- [ ] 選廠商 ^t\n", Cause::Written);
            show(&mut mine, &text, &next, false);
            assert_eq!(back(&mut mine, &text, restarted), []);
        }
        // One that others took out is not lost.
        let (mut mine, text) = said();
        let without = "- [ ] 選廠商 ^t\n";
        let vouched = mine.vouched.clone();
        show(&mut mine, without, &vouched, false);
        back(&mut mine, without, false);
        assert_eq!(valid(&text, &mine.vouched), [("a".into(), false)]);
    }

    #[test]
    fn a_copy_under_other_words_does_not_take_my_log() {
        let (mut mine, text) = said();
        let others = text.replace("選廠商", "不選廠商");
        let vouched = mine.vouched.clone();
        for twice in [format!("{others}{text}"), format!("{text}{others}")] {
            show(&mut mine, &twice, &vouched, false);
            let next = mine.next(&logs(&others), ME, Cause::Written);
            assert_eq!(valid(&others, &next), [("a".into(), true)]);
        }
    }

    #[test]
    fn a_name_that_others_use_does_not_keep_my_log_out() {
        let mut mine = Mine::default();
        let shown = "- [ ] 甲 ^t\n";
        let to = format!("- [ ] 甲 ^t\n  - [!log] 好 k:note by:[n:{ME}] ^a\n- 別的 ^t\n");
        let name = Cause::Said(Anchor::parse("a").unwrap());
        let next = edit(&mut mine, shown, &to, name);
        assert_eq!(valid(&to, &next), []);
        let alone = to.replace("- 別的 ^t\n", "");
        assert_eq!(valid(&alone, &next), [("a".into(), false)]);
    }

    /// Lets me take my log out, shows me what others made of the note, and then lets me
    /// make the first text of it again. What counts then.
    fn put_back(mine: &mut Mine, text: &str, without: &str, others: &str) -> Vec<(String, bool)> {
        let next = edit(mine, text, without, Cause::Written);
        assert_eq!(valid(without, &next), []);
        let next = edit(mine, others, text, Cause::Written);
        valid(text, &next)
    }

    #[test]
    fn a_log_moved_and_then_hidden_by_others_stays_unverified() {
        let (mut mine, text) = said();
        let log = text.replace("- [ ] 選廠商 ^t\n", "");
        let moved = format!("- [ ] 乙 ^u\n{log}");
        let next = edit(&mut mine, &text, &moved, Cause::Written);
        assert_eq!(valid(&moved, &next), []);
        let hidden = format!("- [ ] 選廠商 ^t\n```\n{log}```\n");
        let next = edit(&mut mine, &hidden, &text, Cause::Written);
        assert_eq!(valid(&text, &next), []);
    }

    #[test]
    fn a_log_whose_task_i_took_out_stays_unverified() {
        let (mut mine, text) = said();
        let log = text.replace("- [ ] 選廠商 ^t\n", "");
        let others = format!("- [ ] 選廠商 ^t\n\n{log}");
        assert_eq!(put_back(&mut mine, &text, &log, &others), []);
    }

    #[test]
    fn a_log_whose_name_others_split_stays_unverified() {
        for split in ["^ab\ncd", "^\nabcd"] {
            let mut mine = Mine::default();
            let without = "- [ ] 選廠商 ^t\n";
            let text = format!("{without}  - [!log] 可以 k:note by:[n:{ME}] ^abcd\n");
            let name = Cause::Said(Anchor::parse("abcd").unwrap());
            let next = edit(&mut mine, without, &text, name);
            assert_eq!(valid(&text, &next), [("abcd".into(), false)]);
            let others = text.replace("^abcd", split);
            assert_eq!(put_back(&mut mine, &text, without, &others), [], "{split}");
        }
    }

    /// Shows me what others made of the note, as a team space does.
    fn others(mine: &mut Mine, text: &str) {
        let vouched = mine.vouched.clone();
        show(mine, text, &vouched, false);
        mine.forget_brought();
    }

    /// Saves this text as mine.
    fn save(mine: &mut Mine, to: &str) -> Vec<Vouch> {
        let next = mine.next(&logs(to), ME, Cause::Written);
        show(mine, to, &next, true);
        next
    }

    #[test]
    fn a_split_name_that_i_join_beside_my_log_stays_brought() {
        for split in ["^ab\ncd", "^\nabcd"] {
            let mut mine = Mine::default();
            let task = "- [ ] 選廠商 ^t\n";
            let log = format!("  - [!log] 可以 k:note by:[n:{ME}] ^abcd\n");
            let text = format!("{task}{log}");
            let name = Cause::Said(Anchor::parse("abcd").unwrap());
            edit(&mut mine, task, &text, name);
            let hidden = format!("{text}```\n{}```\n", log.replace("^abcd", split));
            others(&mut mine, &hidden);
            save(&mut mine, &format!("{text}```\n{log}```\n"));
            save(&mut mine, &format!("{task}```\n{log}```\n"));
            let next = save(&mut mine, &text);
            assert_eq!(valid(&text, &next), [], "{split:?}");
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// The ways in which others hide a copy of my log.
    #[derive(Clone, Copy)]
    struct Hidden {
        fenced: bool,
        split: Option<usize>,
        set_in: bool,
        crowded: bool,
        past_most: bool,
    }

    impl Hidden {
        fn write(&self, log: &str, fill: &str) -> String {
            let mut line = log.to_string();
            if self.crowded {
                let signs: String = (0..=MAX_SIGNS).map(|n| format!("^x{n} ")).collect();
                line = line.replace("^abcd", &format!("{signs}^abcd"));
            }
            if let Some(at) = self.split {
                let (head, tail) = "abcd".split_at(at);
                line = line.replace("^abcd", &format!("^{head}\n{tail}"));
            }
            if self.set_in {
                line = format!("- 別的\n      {}", line.trim_start());
            }
            if self.fenced {
                line = format!("```\n{line}```\n");
            }
            match self.past_most {
                true => format!("{fill}{line}"),
                false => line,
            }
        }

        /// Takes away one of the ways, if it is used.
        fn open(&mut self, which: u64) {
            match which {
                0 => self.fenced = false,
                1 => self.split = None,
                2 => self.set_in = false,
                3 => self.crowded = false,
                _ => self.past_most = false,
            }
        }
    }

    #[test]
    fn what_i_took_out_stays_out_however_others_hid_it() {
        let rounds = std::env::var("FASTNOTES_ROUNDS").map_or(300, |n| n.parse().unwrap());
        let task = "- [ ] 選廠商 ^t\n";
        let log = format!("  - [!log] 可以 k:note by:[n:{ME}] ^abcd\n");
        let text = format!("{task}{log}");
        let print = logs(&text)[0].vouch.log;
        let names: Vec<String> = (0..MAX_VOUCHED).map(|n| format!("^n{n}")).collect();
        let lines = names.chunks(MAX_SIGNS).map(|some| some.join(" ") + "\n");
        let fill: String = lines.collect();
        for seed in 0..rounds {
            let rng = &mut Rng((seed + 1u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let mut hidden = Hidden {
                fenced: rng.below(2) == 0,
                split: (rng.below(2) == 0).then(|| rng.below(5) as usize),
                set_in: rng.below(3) == 0,
                crowded: rng.below(4) == 0,
                // Slow to read, so only now and then.
                past_most: seed % 500 == 7,
            };
            if hidden.split.is_none() && !hidden.set_in && !hidden.crowded {
                hidden.fenced = true;
            }
            let mut mine = Mine::default();
            let name = Cause::Said(Anchor::parse("abcd").unwrap());
            edit(&mut mine, task, &text, name);
            let (mut there, mut taken) = (true, false);
            // Mostly they hide it while mine is there, sometimes after I took it out.
            if rng.below(4) == 0 {
                save(&mut mine, task);
                (there, taken) = (false, true);
            }
            let shown = |there: bool, hidden: &Hidden| {
                let mine = if there { log.as_str() } else { "" };
                format!("{task}{mine}{}", hidden.write(&log, &fill))
            };
            others(&mut mine, &shown(there, &hidden));
            let mut more = String::new();
            for _ in 0..rng.below(10) {
                match rng.below(8) {
                    0 => there = false,
                    1 => there = true,
                    2 => more.push_str("我\n"),
                    which => hidden.open(which - 3),
                }
                let to = shown(there, &hidden) + &more;
                let next = save(&mut mine, &to);
                let written = logs(&to).iter().any(|log| log.vouch.log == print);
                taken |= !written;
                if written {
                    let counts = next.iter().any(|vouch| vouch.log == print);
                    assert_eq!(counts, !taken, "seed {seed}: {to:.300}");
                }
            }
            let next = save(&mut mine, &text);
            let counts = next.iter().any(|vouch| vouch.log == print);
            assert_eq!(counts, !taken, "seed {seed}");
        }
    }

    #[test]
    fn a_log_that_i_cut_and_put_back_alone_stays_verified() {
        let (mut mine, text) = said();
        let next = mine.next(&logs("- [ ] 選廠商 ^t\n"), ME, Cause::Written);
        show(&mut mine, "- [ ] 選廠商 ^t\n", &next, true);
        assert_eq!(valid(&text, &next), []);
        let next = mine.next(&logs(&text), ME, Cause::Written);
        assert_eq!(valid(&text, &next), [("a".into(), false)]);
    }

    /// A name of another that no longer fits among those that are kept still counts.
    #[test]
    fn names_past_the_most_that_are_kept_do_not_free_a_hidden_log() {
        let (mut mine, text) = said();
        let task = "- [ ] 選廠商 ^t\n";
        let log = text.replace(task, "");
        // With `a` and `t` as many names as are kept.
        let names: Vec<String> = (0..MAX_VOUCHED - 2).map(|n| format!("^n{n}")).collect();
        let lines = names.chunks(MAX_SIGNS).map(|some| some.join(" ") + "\n");
        let fill: String = lines.collect();
        let fenced = format!("{fill}```\n{log}```\n");
        let others = format!("{text}{fenced}");
        let vouched = mine.vouched.clone();
        show(&mut mine, &others, &vouched, false);
        // I take out the line that shows, and add one more name before the other.
        let without = format!("{task}{fill}- 又 ^z\n```\n{log}```\n");
        let next = mine.next(&logs(&without), ME, Cause::Written);
        show(&mut mine, &without, &next, true);
        let out = format!("{task}{log}");
        let next = mine.next(&logs(&out), ME, Cause::Written);
        assert_eq!(valid(&out, &next), []);
    }

    /// Nor when the names become few enough to be kept one by one after that.
    #[test]
    fn a_hidden_log_stays_unverified_when_fewer_names_are_left() {
        let (_, text) = said();
        let task = "- [ ] 選廠商 ^t\n";
        let log = text.replace(task, "");
        // With `t` as many names as are kept, so that `a` is not kept by itself.
        let names: Vec<String> = (0..MAX_VOUCHED - 1).map(|n| format!("^n{n}")).collect();
        let fill = |names: &[String]| -> String {
            let lines = names.chunks(MAX_SIGNS).map(|some| some.join(" ") + "\n");
            lines.collect()
        };
        let others = format!("{}{text}```\n{log}```\n", fill(&names));
        // One line with more signs than are read, among them the name of my log.
        let signs: String = (0..MAX_SIGNS).map(|n| format!("^x{n} ")).collect();
        let among = log.replace("^a", &format!("{signs}^a"));
        let crowded = format!("{text}```\n{among}```\n");
        let fewer = format!("{task}{}```\n{log}```\n", fill(&names[..1]));
        let thinned = format!("{task}```\n{}```\n", log.replace("^a", "^x0 ^a"));
        for (others, without) in [(others, fewer), (crowded, thinned)] {
            let (mut mine, _) = said();
            let vouched = mine.vouched.clone();
            show(&mut mine, &others, &vouched, false);
            // I take out the line that shows, and most of the other names.
            let next = mine.next(&logs(&without), ME, Cause::Written);
            show(&mut mine, &without, &next, true);
            let out = format!("{task}{log}");
            let next = mine.next(&logs(&out), ME, Cause::Written);
            assert_eq!(valid(&out, &next), []);
        }
    }

    /// A sign with no name is not taken to stand for names that were not kept.
    #[test]
    fn a_sign_with_no_name_does_not_keep_what_i_write_from_being_mine() {
        let (mut mine, text) = said();
        let others = format!("好 ^_^\n{text}");
        let vouched = mine.vouched.clone();
        show(&mut mine, &others, &vouched, false);
        // Until it is gone, no log counts as brought back.
        assert!(mine.brought(Anchor::parse("b").unwrap()));
        let new = format!("{others}  - [!log] 新的 k:note by:[n:{ME}] ^b\n");
        let name = Cause::Said(Anchor::parse("b").unwrap());
        let next = mine.next(&logs(&new), ME, name);
        show(&mut mine, &new, &next, true);
        // A line of my own with a name, which I then make into a log again.
        let plain = new.replace("  - [!log] 新的", "  新的");
        let next = mine.next(&logs(&plain), ME, Cause::Written);
        show(&mut mine, &plain, &next, true);
        let tidy = plain.replace("好 ^_^\n", "");
        let next = mine.next(&logs(&tidy), ME, Cause::Written);
        show(&mut mine, &tidy, &next, true);
        let back = tidy.replace("  新的", "  - [!log] 新的");
        let next = mine.next(&logs(&back), ME, Cause::Written);
        assert_eq!(
            valid(&back, &next),
            [("a".into(), false), ("b".into(), false)]
        );
    }

    #[test]
    fn many_signs_are_not_kept_one_by_one() {
        let line = |n: usize| (0..n).map(|n| format!("^x{n} ")).collect::<String>();
        assert_eq!(named(&line(MAX_SIGNS)).len(), MAX_SIGNS);
        let crowded = named(&line(100_000));
        assert_eq!(crowded.keys().collect::<Vec<_>>(), [""]);
        // Which stands for every name, so hiding one among many does not help.
        let mut mine = Mine::default();
        show(&mut mine, &line(MAX_SIGNS + 1), &[], false);
        assert!(mine.brought(Anchor::parse("t").unwrap()));
        let long = named(&format!("^{}", "a".repeat(1_000)));
        assert!(long.keys().all(|name| name.len() == LONGEST_SIGN));
    }
}
