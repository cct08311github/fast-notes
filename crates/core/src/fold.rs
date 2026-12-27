//! Which characters count as the same when searching: script, width and case.
//!
//! Folding works on one UTF-16 unit and always gives one unit, so a position in
//! folded text is the same position in the original.

use std::sync::LazyLock;

/// The folded form of every unit, read from the shared table on first use.
static TABLE: LazyLock<Vec<u16>> =
    LazyLock::new(|| parse(include_str!("../../../shared/folding.txt")));

/// The unit that `unit` is found as.
pub fn fold_unit(unit: u16) -> u16 {
    TABLE.get(usize::from(unit)).copied().unwrap_or(unit)
}

/// One class per line: hex units, all folded to the first. `#` starts a comment.
fn parse(source: &str) -> Vec<u16> {
    let mut table: Vec<u16> = (0..=u16::MAX).collect();
    for line in source.lines() {
        let data = line.split('#').next().unwrap_or("");
        // A line with anything that is not a unit is left out as a whole.
        let class: Result<Vec<u16>, _> = data
            .split_whitespace()
            .map(|hex| u16::from_str_radix(hex, 16))
            .collect();
        let Ok(class) = class else { continue };
        // Surrogates are halves of a character and must never change.
        let mut units = class.iter().filter(|&&u| !(0xD800..=0xDFFF).contains(&u));
        let Some(&first) = units.next() else { continue };
        for &unit in units {
            if let Some(slot) = table.get_mut(usize::from(unit)) {
                *slot = first;
            }
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn malformed_lines_and_surrogates_change_nothing() {
        let table = parse("zz 0041\n0042 10000\n\n# only a comment\n0043 D800 0063 # ok\n0044");
        let changed: Vec<usize> = (0..table.len())
            .filter(|&u| usize::from(table[u]) != u)
            .collect();
        assert_eq!(changed, [0x63]);
        assert_eq!(table[0x63], 0x43);
    }
}
