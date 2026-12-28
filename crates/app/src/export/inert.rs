//! Keeps other programs from fetching anything out of exported Markdown, in a way that
//! the import of this program can take back (`docs/exports.md` section 1).
//!
//! Every `<` that could begin HTML and every `![` that this export did not write is
//! escaped, in code too: programs do not agree on what is code, so none of it is trusted.
//!
//! What was added can be told apart from what was there: a sign that had no backslash of
//! its own gets one, and one that had is written as an entity. Outside code that shows
//! the same; in code a program shows the added backslash or the entity as written.

use super::archive::FILES;

/// The entities that stand for a sign with its backslash.
const ENTITIES: [&str; 2] = ["lt;", "#91;"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Out,
    Back,
}

/// Lines of Markdown from which another program fetches nothing: a `<` that could begin
/// HTML and a `![` that could be a picture from elsewhere get a backslash.
pub(crate) fn inert(lines: Vec<String>) -> Vec<String> {
    lines.iter().map(|line| guarded(line, Way::Out)).collect()
}

/// One line as [`inert`] leaves it, for code in an export that escapes its words itself.
pub(crate) fn inert_line(line: &str) -> String {
    guarded(line, Way::Out)
}

/// The lines as they were before [`inert`].
pub(crate) fn live(lines: Vec<String>) -> Vec<String> {
    lines.iter().map(|line| guarded(line, Way::Back)).collect()
}

/// The next byte as it was before anything was added, so that both ways see the same.
fn seen(rest: &mut &[u8]) -> Option<u8> {
    loop {
        if let Some(more) = rest
            .strip_prefix(b"\\")
            .or_else(|| rest.strip_prefix(b"amp;"))
        {
            *rest = more;
        } else {
            let (first, more) = rest.split_first()?;
            *rest = more;
            return Some(*first);
        }
    }
}

/// Whether a `<` before this could begin HTML or a mail address.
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

/// Whether what follows a `&` reads as one of the [`ENTITIES`], or was made from one.
fn spells(mut rest: &str) -> bool {
    while let Some(more) = rest.strip_prefix("amp;") {
        rest = more;
    }
    ENTITIES.iter().any(|entity| rest.starts_with(entity))
}

/// One line. Only the backslashes right before a sign count, whatever surrounds them.
fn guarded(line: &str, way: Way) -> String {
    let mut out = String::with_capacity(line.len());
    // Takes the line up to `to`, puts `with` in place of what is up to `next`.
    let mut from = 0;
    let mut put = |out: &mut String, to: usize, with: &str, next: usize| {
        out.push_str(line.get(from..to).unwrap_or_default());
        out.push_str(with);
        from = next;
    };
    for (at, byte) in line.bytes().enumerate() {
        let after = || line.get(at + 1..).unwrap_or_default();
        // Looked at only for a few signs, and each run stands before one, so it is linear.
        let escaped = || {
            let before = line.get(..at).unwrap_or_default();
            (before.len() - before.trim_end_matches('\\').len()) % 2 == 1
        };
        match byte {
            b'<' if opens_html(after()) => match (way, escaped()) {
                (Way::Out, false) => put(&mut out, at, "\\", at),
                (Way::Out, true) => put(&mut out, at - 1, "&lt;", at + 1),
                (Way::Back, true) => put(&mut out, at - 1, "", at),
                (Way::Back, false) => {}
            },
            b'!' if !escaped() => {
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
                } else if way == Way::Back && !odd && next.starts_with("&#91;") {
                    put(&mut out, bracket, "\\[", bracket + 5);
                }
            }
            b'&' => match way {
                Way::Out if spells(after()) => put(&mut out, at + 1, "amp;", at + 1),
                Way::Out => {}
                Way::Back => {
                    let rest = after();
                    if rest.strip_prefix("amp;").is_some_and(spells) {
                        put(&mut out, at + 1, "", at + 5);
                    } else if !escaped() && rest.strip_prefix("lt;").is_some_and(opens_html) {
                        put(&mut out, at, "\\<", at + 4);
                    }
                }
            },
            _ => {}
        }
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

    /// Whether a `<` that could begin HTML, or a `![` that leads elsewhere, is left without
    /// a backslash, wherever it is. It shares nothing with what it checks.
    fn bare(text: &str) -> bool {
        text.split('\n').any(|line| {
            let mut slashes = 0;
            line.char_indices().any(|(at, c)| {
                let free = slashes % 2 == 0;
                slashes = if c == '\\' { slashes + 1 } else { 0 };
                let rest = &line[at..];
                let html = rest.strip_prefix('<').is_some_and(|next| {
                    next.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c))
                });
                let local = (rest.starts_with("![[") && rest.contains("]]"))
                    || (rest.contains("](<附件/") && rest.contains(">)"));
                free && (html || (rest.starts_with("![") && !local))
            })
        })
    }

    fn check(cases: &[(&str, &str)]) {
        for (text, want) in cases {
            let got = out(text);
            assert_eq!(got, *want, "{text:?}");
            assert_eq!(live(lines(&got)).join("\n"), *text, "{got:?}");
        }
    }

    #[test]
    fn signs_are_escaped_in_code_too() {
        check(&[
            ("```\n<b>\n```\n<i>", "```\n\\<b>\n```\n\\<i>"),
            ("`<b>` <i>", "`\\<b>` \\<i>"),
            ("~~~\n![a](u)\n~~~", "~~~\n!\\[a](u)\n~~~"),
            ("`a`", "`a`"),
            (
                "<a@b.c> <1@b.c> </p> <?x",
                "\\<a@b.c> \\<1@b.c> \\</p> \\<?x",
            ),
            ("x <3 <- <= < b <附件/x>", "x <3 <- <= < b <附件/x>"),
            // A picture that only looks like a file of the note.
            ("![a](<附件/x>y)", "!\\[a](<附件/x>y)"),
            ("![a](<附件/R&D.png>)", "![a](<附件/R&D.png>)"),
        ]);
    }

    #[test]
    fn what_other_programs_read_differently_is_escaped() {
        check(&[
            (
                "$$\n```\n$$\n<img src=//a.example/x>\n```",
                "$$\n```\n$$\n\\<img src=//a.example/x>\n```",
            ),
            (
                "$$\n\n`\n$$ <img src=//a.example/x> `",
                "$$\n\n`\n$$ \\<img src=//a.example/x> `",
            ),
            (
                "| a |\n|---|\n| [^`a] |\n\n[^`a]: <img src=//a.example/x>`",
                "| a |\n|---|\n| [^`a] |\n\n[^`a]: \\<img src=//a.example/x>`",
            ),
        ]);
    }

    #[test]
    fn what_was_escaped_already_is_told_apart() {
        check(&[
            ("\\<b", "&lt;b"),
            ("\\\\<b", "\\\\\\<b"),
            ("\\` `", "\\` `"),
            ("!\\[x\\](u)", "!&#91;x\\](u)"),
            ("![x](u)", "!\\[x](u)"),
            (
                "&lt;b &#96; &#91; &amp;lt; &amp;",
                "&amp;lt;b &#96; &amp;#91; &amp;amp;lt; &amp;",
            ),
        ]);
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
            "$$",
            "[^",
            "]:",
            " ",
            "\t",
            "\u{a0}",
            "|",
            ">",
            "-",
            "\n",
            "\\",
            "!",
            "[",
            "&amp;lt;",
            "&#91;",
            "<",
            "b",
            "<img src=x>",
        ];
        random(&pieces, |text| {
            let got = out(text);
            assert!(!bare(&got), "{text:?} -> {got:?}");
            assert_eq!(live(lines(&got)).join("\n"), text, "{got:?}");
        });
    }

    #[test]
    fn any_random_text_comes_back() {
        let pieces = [
            "`", "```", "~~~", "$$", "[^", " ", "\t", "\u{a0}", "|", ">", "-", "\n", "<", "b", "1",
            "@", ".", ">", "\\", "!", "[", "]", "(", ")", "&", "#96;", "#91;", "lt;", "amp;",
            "&amp;lt;", "://", "附件/",
        ];
        random(&pieces, |text| {
            let got = out(text);
            assert!(!bare(&got), "{text:?} -> {got:?}");
            assert_eq!(live(lines(&got)).join("\n"), text, "{got:?}");
        });
    }
}
