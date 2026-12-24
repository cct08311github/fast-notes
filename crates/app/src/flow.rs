//! Heights of all lines, and the way between a line and a scroll offset.
//!
//! A height is a guess until the line is laid out. The sums are kept in a Fenwick
//! tree, so both ways and a changed height cost O(log n).

/// The line at the top of the view and how far into it the view starts. Keeping
/// this, and not the scroll offset, keeps what is looked at in place when heights
/// above it change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    /// Number of the line.
    pub line: usize,
    /// Distance from the top of the line.
    pub into: f64,
}

/// The heights of the lines of a note.
#[derive(Clone, Debug, Default)]
pub struct Flow {
    heights: Vec<f64>,
    tree: Vec<f64>,
}

fn sane(height: f32) -> f64 {
    let height = f64::from(height);
    if height.is_finite() {
        height.max(0.0)
    } else {
        0.0
    }
}

/// The Fenwick tree of the heights.
fn tree(heights: &[f64]) -> Vec<f64> {
    let mut tree = vec![0.0; heights.len() + 1];
    for (i, &h) in heights.iter().enumerate() {
        let node = i + 1;
        tree[node] += h;
        let parent = node + (node & node.wrapping_neg());
        if parent < tree.len() {
            tree[parent] += tree[node];
        }
    }
    tree
}

impl Flow {
    /// From one height for each line.
    pub fn new(heights: Vec<f32>) -> Flow {
        let heights: Vec<f64> = heights.into_iter().map(sane).collect();
        let tree = tree(&heights);
        Flow { heights, tree }
    }

    /// Replaces `removed` lines from `first` with lines of these heights.
    pub fn splice(&mut self, first: usize, removed: usize, heights: Vec<f32>) {
        let first = first.min(self.len());
        let end = first.saturating_add(removed).min(self.len());
        // As many lines as before, as in typing: no need to build the sums anew.
        if end - first == heights.len() {
            for (line, height) in (first..end).zip(heights) {
                self.set(line, height);
            }
            return;
        }
        self.heights
            .splice(first..end, heights.into_iter().map(sane));
        self.tree = tree(&self.heights);
    }

    /// Number of lines.
    pub fn len(&self) -> usize {
        self.heights.len()
    }

    /// Whether there is no line.
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// Height of all lines.
    pub fn total(&self) -> f64 {
        self.top(self.len())
    }

    /// Distance from the start to the top of a line; past the end means the end.
    pub fn top(&self, line: usize) -> f64 {
        let mut node = line.min(self.len());
        let mut sum = 0.0;
        while node > 0 {
            sum += self.tree[node];
            node &= node - 1;
        }
        sum
    }

    /// Height of a line, zero past the end.
    pub fn height(&self, line: usize) -> f64 {
        self.heights.get(line).copied().unwrap_or(0.0)
    }

    /// Changes the height of a line.
    pub fn set(&mut self, line: usize, height: f32) {
        let Some(old) = self.heights.get_mut(line) else {
            return;
        };
        let change = sane(height) - *old;
        *old = sane(height);
        let mut node = line + 1;
        while node < self.tree.len() {
            self.tree[node] += change;
            node += node & node.wrapping_neg();
        }
    }

    /// The line at a distance from the start, clamped to the first and last.
    pub fn line_at(&self, y: f64) -> usize {
        let mut node = 0;
        let mut left = y;
        let mut step = self.len().checked_ilog2().map_or(0, |log| 1 << log);
        while step > 0 {
            if node + step < self.tree.len() && self.tree[node + step] <= left {
                node += step;
                left -= self.tree[node];
            }
            step >>= 1;
        }
        node.min(self.len().saturating_sub(1))
    }

    /// What is at the top of the view at a scroll offset.
    pub fn anchor(&self, scroll: f64) -> Anchor {
        let line = self.line_at(scroll);
        Anchor {
            line,
            into: scroll - self.top(line),
        }
    }

    /// The scroll offset that puts the anchor back at the top of the view.
    pub fn scroll_of(&self, anchor: Anchor) -> f64 {
        let inside = (self.height(anchor.line) - 0.5).max(0.0);
        self.top(anchor.line) + anchor.into.min(inside)
    }
}

/// A guess at the height of a source line that is not laid out yet, from its
/// length: wide characters fill one em, others about half.
pub fn estimate(source: &str, size: f32, line: f32, width: f32) -> f32 {
    let ems: f32 = source
        .chars()
        .map(|c| if c.len_utf8() > 2 { 1.0 } else { 0.5 })
        .sum();
    let rows = (ems * size / width.max(size)).ceil().max(1.0);
    rows * line
}
