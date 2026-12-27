//! Keeps other programs from fetching anything out of exported Markdown, in a way that
//! the import of this program can take back (`docs/exports.md` section 1).
//!
//! A `<` stays as it is only where this program and CommonMark or GFM must both see code.
//! Where they might differ, it gets a backslash.
//!
//! What was added can be told apart from what was there: a sign that had no backslash of
//! its own gets one, and one that had is written as an entity, which shows the same.

use std::collections::{HashMap, VecDeque};

use super::archive::FILES;

/// The entities that stand for a sign with its backslash.
const ENTITIES: [&str; 3] = ["lt;", "#96;", "#91;"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Out,
    Back,
}

/// Lines of Markdown from which another program fetches nothing: a `<` that could begin
/// HTML and a `![` that could be a picture from elsewhere get a backslash. Code stays.
pub(crate) fn inert(lines: Vec<String>) -> Vec<String> {
    walk(lines, Way::Out)
}

/// The lines as they were before [`inert`].
pub(crate) fn live(lines: Vec<String>) -> Vec<String> {
    walk(lines, Way::Back)
}

/// The backticks at the start and what is after them.
fn opening(line: &str) -> (usize, &str) {
    let rest = line.trim_start_matches('`');
    (line.len() - rest.len(), rest)
}

/// Only these, as this program and CommonMark have it.
fn blank(text: &str) -> bool {
    text.trim_start_matches([' ', '\t']).is_empty()
}

/// Whether some programs join the next line to this opening of a fence, and then see no
/// fence at all.
fn runs_on(info: &str) -> bool {
    info.trim_end().ends_with('\\')
}

/// The next byte as it was before anything was added, so that both ways see the same.
fn seen(rest: &mut &[u8]) -> Option<u8> {
    loop {
        if let Some(more) = rest
            .strip_prefix(b"\\")
            .or_else(|| rest.strip_prefix(b"amp;"))
        {
            *rest = more;
        } else if let Some(more) = rest.strip_prefix(b"&#96;") {
            *rest = more;
            return Some(b'`');
        } else {
            let (first, more) = rest.split_first()?;
            *rest = more;
            return Some(*first);
        }
    }
}

/// Whether all fences of the text are ones that this program and others read alike.
fn certain(lines: &[String]) -> bool {
    let mut fence = 0;
    let mut sure = true;
    for line in lines {
        let (ticks, rest) = opening(line);
        if fence > 0 && ticks >= fence && blank(rest) {
            fence = 0;
            continue;
        }
        if fence == 0 && ticks >= 3 && !rest.contains('`') {
            fence = ticks;
            sure &= !runs_on(rest);
            continue;
        }
        let view = line.replace('\\', "").replace("amp;", "");
        let view = view.replace("&#96;", "`");
        if fence > 0 {
            // Others may take this for the end.
            let inner = view.trim_start_matches(' ');
            let (ticks, rest) = opening(inner);
            sure &= view.len() - inner.len() > 3 || ticks < fence || !rest.trim().is_empty();
        } else {
            // A fence that others see and this program does not would shift what is code.
            let start = view.trim_start_matches([' ', '\t', '>', '-', '*', '+']);
            sure &= !start.starts_with("```") && !start.starts_with("~~~");
        }
    }
    sure
}

fn walk(lines: Vec<String>, way: Way) -> Vec<String> {
    let sure = certain(&lines);
    let mut fence = 0;
    // Something in this paragraph may end elsewhere for others than here.
    let mut doubt = false;
    let out = lines.into_iter().map(|line| {
        let (ticks, rest) = opening(&line);
        if fence > 0 {
            if ticks >= fence && blank(rest) {
                fence = 0;
                return line;
            }
            if sure {
                return line;
            }
        } else if ticks >= 3 && !rest.contains('`') {
            fence = ticks;
            if !runs_on(rest) {
                return line;
            }
            let (signs, rest) = line.split_at(ticks);
            return format!("{signs}{}", guarded(rest, false, &mut doubt, way));
        }
        doubt &= !blank(&line);
        guarded(&line, sure, &mut doubt, way)
    });
    out.collect()
}

/// Where backticks would be part of an address, which some programs read first.
fn addresses(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    for word in line.split_inclusive([' ', '\t']) {
        let signs = ["://", "www.", "mailto:", "xmpp:"].iter();
        if let Some(at) = signs.filter_map(|sign| word.find(sign)).min() {
            found.push(from + at..from + word.len());
        }
        from += word.len();
    }
    found
}

/// Whether a `<` before this could begin HTML, or an address that is read as a whole with
/// any backtick in it.
fn opens_html(rest: &str) -> bool {
    let first = rest.bytes().next();
    if first.is_some_and(|c| c.is_ascii_alphabetic() || b"/!?".contains(&c)) {
        return true;
    }
    let mut rest = rest.as_bytes();
    let mut local = 0;
    let after = loop {
        match seen(&mut rest) {
            Some(c) if c.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&c) => {
                local += 1;
            }
            after => break after,
        }
    };
    if local == 0 || after != Some(b'@') {
        return false;
    }
    loop {
        match seen(&mut rest) {
            Some(c) if c.is_ascii_alphanumeric() || b".-".contains(&c) => {}
            end => return end == Some(b'>'),
        }
    }
}

/// Whether the link after `](` surely ends here for all, with no backtick in it.
fn simple(rest: &str) -> bool {
    let rest = rest.as_bytes();
    let mut file = rest;
    let packed = "<附件/".bytes().all(|b| seen(&mut file) == Some(b));
    let (mut rest, stops) = match packed {
        true => (file, "<>`\\"),
        false => (rest, " \t<>`\"'()\\"),
    };
    loop {
        match seen(&mut rest) {
            Some(c) if stops.as_bytes().contains(&c) => {
                return match packed {
                    true => c == b'>' && seen(&mut rest) == Some(b')'),
                    false => c == b')',
                };
            }
            Some(_) => {}
            None => return false,
        }
    }
}

/// Whether what follows a `&` reads as one of the [`ENTITIES`], or was made from one.
fn spells(mut rest: &str) -> bool {
    while let Some(more) = rest.strip_prefix("amp;") {
        rest = more;
    }
    ENTITIES.iter().any(|entity| rest.starts_with(entity))
}

/// One line outside fences, or in one that is not sure.
fn guarded(line: &str, sure: bool, doubt: &mut bool, way: Way) -> String {
    let bytes = line.as_bytes();
    // Where the runs of backticks are, by length, so that a partner is found at once.
    let mut runs: HashMap<usize, VecDeque<usize>> = HashMap::new();
    let mut at = 0;
    while at < bytes.len() {
        let count = bytes[at..].iter().take_while(|b| **b == b'`').count();
        if count > 0 {
            runs.entry(count).or_default().push_back(at);
        }
        at += count.max(1);
    }
    let addresses = addresses(line);
    let mut out = String::with_capacity(line.len());
    // Takes the line up to `to`, puts `with` in place of what is up to `next`.
    let mut from = 0;
    let mut put = |out: &mut String, to: usize, with: &str, next: usize| {
        out.push_str(line.get(from..to).unwrap_or_default());
        out.push_str(with);
        from = next;
    };
    let (mut at, mut escaped) = (0, false);
    // Up to here is the inside of code that others may not take for code.
    let mut inside = 0;
    while let Some(&byte) = bytes.get(at) {
        let mut step = 1;
        let open = !std::mem::take(&mut escaped);
        let after = || line.get(at + 1..).unwrap_or_default();
        match byte {
            b'\\' => escaped = open,
            b'`' => {
                let count = bytes[at..].iter().take_while(|b| **b == b'`').count();
                if at < inside {
                    step = count;
                } else if !open {
                    // The backslash before it.
                    match way {
                        Way::Out => put(&mut out, at - 1, "&#96;", at + 1),
                        Way::Back => put(&mut out, at - 1, "", at),
                    }
                } else {
                    let same = runs.entry(count).or_default();
                    while same.front().is_some_and(|next| *next <= at) {
                        same.pop_front();
                    }
                    step = count;
                    match same.front().and_then(|next| line.get(at..next + count)) {
                        Some(code) => {
                            // Code in a table ends at a bar for others.
                            let here = addresses.partition_point(|a| a.end <= at);
                            *doubt |= code.contains('|')
                                || addresses.get(here).is_some_and(|a| a.start < at);
                            match sure && !*doubt {
                                true => step = code.len(),
                                false => inside = at + code.len(),
                            }
                        }
                        // It could pair with one further down and shift what is code.
                        None if way == Way::Out => {
                            put(&mut out, at, &"\\`".repeat(count), at + count);
                        }
                        None => {}
                    }
                }
            }
            // A backtick in the address of a link or its title begins no code.
            b']' if open && after().starts_with('(') => {
                *doubt |= !simple(after().get(1..).unwrap_or_default());
            }
            // Nor does one in what some programs read as mathematics.
            b'$' if open && after().starts_with(|c: char| !c.is_whitespace()) => {
                *doubt |= at >= inside;
            }
            b'<' if opens_html(after()) => match (way, open) {
                (Way::Out, true) => put(&mut out, at, "\\", at),
                (Way::Out, false) => put(&mut out, at - 1, "&lt;", at + 1),
                (Way::Back, false) => put(&mut out, at - 1, "", at),
                (Way::Back, true) => {}
            },
            b'!' if open => {
                let slashes = after().len() - after().trim_start_matches('\\').len();
                let next = after().get(slashes..).unwrap_or_default();
                let bracket = at + 1 + slashes;
                let odd = slashes % 2 == 1;
                if next.starts_with('[') {
                    match way {
                        Way::Out if slashes == 0 && !embedded(&line[at..]) => {
                            put(&mut out, bracket, "\\", bracket);
                        }
                        Way::Out if odd => put(&mut out, bracket - 1, "&#91;", bracket + 1),
                        Way::Back if odd => put(&mut out, bracket - 1, "", bracket),
                        _ => {}
                    }
                    step = slashes + 2;
                } else if way == Way::Back && !odd && next.starts_with("&#91;") {
                    put(&mut out, bracket, "\\[", bracket + 5);
                    step = slashes + 6;
                }
            }
            b'&' => match way {
                Way::Out if spells(after()) => put(&mut out, at + 1, "amp;", at + 1),
                Way::Out => {}
                Way::Back => {
                    let rest = after();
                    if rest.strip_prefix("amp;").is_some_and(spells) {
                        put(&mut out, at + 1, "", at + 5);
                        step = 5;
                    } else if open && rest.starts_with("#96;") {
                        put(&mut out, at, "\\`", at + 5);
                        step = 5;
                    } else if open && rest.strip_prefix("lt;").is_some_and(opens_html) {
                        put(&mut out, at, "\\<", at + 4);
                        step = 4;
                    }
                }
            },
            _ => {}
        }
        at += step;
    }
    put(&mut out, line.len(), "", line.len());
    out
}

/// Whether the `![` here is one that this export writes, which leads to nothing outside:
/// a note shown in place, or a file packed with it.
fn embedded(rest: &str) -> bool {
    if let Some(inner) = rest.strip_prefix("![[") {
        let end = inner.find(['[', ']', '`', '\\']);
        return end.and_then(|at| inner.get(at..)).is_some_and(|after| {
            let after = after.strip_prefix("]]");
            after.is_some_and(|after| !after.starts_with(['(', '[']))
        });
    }
    // The words of an attachment have their brackets escaped.
    let mut skip = false;
    let mut label = rest.strip_prefix("![").unwrap_or_default().char_indices();
    let end = label.find(|(_, c)| {
        !std::mem::take(&mut skip) && {
            skip = *c == '\\';
            matches!(c, '[' | ']' | '`')
        }
    });
    let target = end.and_then(|(at, _)| rest.get(at + 2..));
    let place = target.and_then(|target| {
        target
            .strip_prefix("](<")?
            .strip_prefix(FILES)?
            .strip_prefix('/')
    });
    // A link that does not end as one would leave `![…]` to a definition elsewhere.
    place.is_some_and(|place| {
        let end = place.find(['<', '>', '\\']);
        end.is_some_and(|at| place.get(at..).is_some_and(|end| end.starts_with(">)")))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(String::from).collect()
    }

    fn out(text: &str) -> String {
        inert(lines(text)).join("\n")
    }

    /// Whether a `<` that could begin HTML is left without a backslash and outside what is
    /// surely code: a fence at the top, or backticks within one line.
    fn bare(text: &str) -> bool {
        let mut fence: Option<(u8, usize)> = None;
        for line in text.split('\n') {
            let inner = line.trim_start_matches(' ');
            let mark = inner.bytes().next().filter(|c| matches!(c, b'`' | b'~'));
            let run = mark.map_or(0, |m| inner.bytes().take_while(|c| *c == m).count());
            let rest = inner.get(run..).unwrap_or_default();
            let top = line.len() - inner.len() <= 3 && run >= 3;
            if let Some((open, count)) = fence {
                if top && mark == Some(open) && run >= count && blank(rest) {
                    fence = None;
                }
                continue;
            }
            if let Some(mark) = mark.filter(|m| top && !(*m == b'`' && rest.contains('`'))) {
                fence = Some((mark, run));
                continue;
            }
            let bytes = line.as_bytes();
            let ticks = |at: usize| bytes[at..].iter().take_while(|c| **c == b'`').count();
            let mut at = 0;
            while at < bytes.len() {
                match bytes[at] {
                    b'\\' => at += 1,
                    b'`' => {
                        let count = ticks(at);
                        let mut end = at + count;
                        while end < bytes.len() && ticks(end) != count {
                            end += ticks(end).max(1);
                        }
                        // Code with a bar is not sure, as it may be in a table.
                        let code = line.get(at..end).unwrap_or_default();
                        if end < bytes.len() && !code.contains('|') {
                            at = end;
                        }
                        at += count - 1;
                    }
                    b'<' if line[at + 1..].starts_with(|c: char| c.is_ascii_alphabetic()) => {
                        return true;
                    }
                    _ => {}
                }
                at += 1;
            }
        }
        false
    }

    #[test]
    fn only_what_all_read_as_code_stays() {
        for (text, want) in [
            ("```\n<b>\n```\n<i>", "```\n<b>\n```\n\\<i>"),
            ("`<b>` <i>", "`<b>` \\<i>"),
            // Ends of fences that others read and this program does not, and the reverse.
            ("```\n ```\n<i>", "```\n \\`\\`\\`\n\\<i>"),
            ("```\n```\u{a0}\n<i>", "```\n\\`\\`\\`\u{a0}\n\\<i>"),
            ("```\n```\u{3000}\n<i>", "```\n\\`\\`\\`\u{3000}\n\\<i>"),
            ("```\n``` \t\n<i>", "```\n``` \t\n\\<i>"),
            // Then the opening is no fence for all, and its own line is not safe.
            ("``` <b>\\\n<i>", "``` \\<b>\\\n\\<i>"),
            // Tables without a bar at the start.
            ("`a|<b>`", "`a|\\<b>`"),
            ("a | b\n--|--\n`x | <i>` y", "a | b\n--|--\n`x | \\<i>` y"),
            ("> | `x|<i>` |", "> | `x|\\<i>` |"),
            ("`a|` <i> `b`", "`a|` \\<i> `b`"),
            // Links, titles and addresses take backticks first.
            // The last backtick has no partner left.
            ("[x](u \"`\") <i> `z`", "[x](u \"`\") \\<i> `z\\`"),
            ("[x](u \"\n`\") <i> `z`", "[x](u \"\n`\") \\<i> `z\\`"),
            ("$`x$<i> `z`", "$`x$\\<i> `z\\`"),
            ("www.a/` <i> `", "www.a/` \\<i> `"),
            // Escaped, it is no address, and the backticks begin code after all.
            ("<1`@b.c> <i> `z`", "\\<1`@b.c> <i> `z\\`"),
            ("[a](<附件/a.md>) `<i>`", "[a](<附件/a.md>) `<i>`"),
            ("x <3 <- <=", "x <3 <- <="),
            // A picture that only looks like a file of the note.
            ("![a](<附件/x>y)", "!\\[a](\\<附件/x>y)"),
            ("![a](<附件/R&D.png>)", "![a](<附件/R&D.png>)"),
        ] {
            let got = out(text);
            // `<附` begins no HTML.
            let want = want.replace("\\<附", "<附");
            assert_eq!(got, want, "{text:?}");
            assert_eq!(live(lines(&got)).join("\n"), text, "{got:?}");
        }
    }

    #[test]
    fn what_was_escaped_already_is_told_apart() {
        for (text, want) in [
            ("\\<b", "&lt;b"),
            ("\\\\<b", "\\\\\\<b"),
            ("\\`", "&#96;"),
            ("`", "\\`"),
            ("!\\[x\\](u)", "!&#91;x\\](u)"),
            ("![x](u)", "!\\[x](u)"),
            (
                "&lt;b &#96; &#91; &amp;lt; &amp;",
                "&amp;lt;b &amp;#96; &amp;#91; &amp;amp;lt; &amp;",
            ),
        ] {
            assert_eq!(out(text), want, "{text:?}");
            assert_eq!(live(lines(want)).join("\n"), text);
        }
    }

    fn random(pieces: &[&str], each: impl Fn(&str)) {
        let rounds = std::env::var("FASTNOTES_ROUNDS").ok();
        let rounds = rounds.and_then(|r| r.parse().ok()).unwrap_or(40_000);
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        for _ in 0..rounds {
            let text: String = (0..next(24)).map(|_| pieces[next(pieces.len())]).collect();
            each(&text);
        }
    }

    #[test]
    fn no_random_text_leaves_html() {
        let pieces = [
            "`",
            "```",
            "~",
            "~~~",
            " ",
            "\t",
            "\u{a0}",
            "|",
            ">",
            "-",
            "\n",
            "<img src=x>",
        ];
        random(&pieces, |text| {
            let got = out(text);
            assert!(!bare(&got), "{text:?} -> {got:?}");
        });
    }

    #[test]
    fn any_random_text_comes_back() {
        let pieces = [
            "`", "```", "~~~", " ", "\t", "\u{a0}", "|", ">", "-", "\n", "<", "b", "1", "@", ".",
            "\\", "!", "[", "]", "(", ")", "&", "#96;", "#91;", "lt;", "amp;", "://", "附件/",
        ];
        random(&pieces, |text| {
            let got = out(text);
            assert_eq!(live(lines(&got)).join("\n"), text, "{got:?}");
        });
    }
}
