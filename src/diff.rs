//! A small line diff for showing people what a file change does.

/// Above this many changed lines on either side the middle is shown as one
/// replaced block instead of being aligned line by line.
const MAX_ALIGN: usize = 1_500;
const CONTEXT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// `@@ L12 @@`, starting a separate hunk.
    Hunk,
    Context,
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Line number in the new file (in the old one for removed lines).
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub lines: Vec<DiffLine>,
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Keep,
    Remove,
    Add,
}

/// Longest-common-subsequence alignment of two short line slices.
fn align(old: &[&str], new: &[&str]) -> Vec<Op> {
    let (n, m) = (old.len(), new.len());
    if n > MAX_ALIGN || m > MAX_ALIGN {
        let mut ops = vec![Op::Remove; n];
        ops.extend(vec![Op::Add; m]);
        return ops;
    }
    // len[i][j]: common lines in old[i..] and new[j..].
    let w = m + 1;
    let mut len = vec![0u16; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            len[i * w + j] = if old[i] == new[j] {
                len[(i + 1) * w + j + 1] + 1
            } else {
                len[(i + 1) * w + j].max(len[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::with_capacity(n + m);
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            ops.push(Op::Keep);
            i += 1;
            j += 1;
        } else if i < n && (j == m || len[(i + 1) * w + j] >= len[i * w + j + 1]) {
            ops.push(Op::Remove);
            i += 1;
        } else {
            ops.push(Op::Add);
            j += 1;
        }
    }
    ops
}

/// Compare two texts line by line. Line endings are ignored, so converting
/// CRLF to LF alone shows no difference.
pub fn diff(old: &str, new: &str) -> Diff {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let ops = align(&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let mut d = Diff::default();
    if ops.is_empty() {
        return d;
    }

    // Unchanged lines around and between changes, trimmed to CONTEXT.
    let lead = prefix.min(CONTEXT);
    let all = std::iter::repeat_n(Op::Keep, lead)
        .chain(ops)
        .chain(std::iter::repeat_n(Op::Keep, suffix.min(CONTEXT)))
        .collect::<Vec<_>>();
    let changed: Vec<usize> = (0..all.len()).filter(|&k| all[k] != Op::Keep).collect();
    let mut near = vec![false; all.len()];
    for &k in &changed {
        let hi = (k + CONTEXT + 1).min(all.len());
        near[k.saturating_sub(CONTEXT)..hi].fill(true);
    }
    let (mut i, mut j) = (prefix - lead, prefix - lead);
    let mut in_hunk = false;
    for (op, near) in all.iter().zip(near) {
        if near && !in_hunk {
            d.lines.push(DiffLine {
                kind: LineKind::Hunk,
                number: j + 1,
                text: String::new(),
            });
        }
        in_hunk = near;
        let (kind, number, text) = match op {
            Op::Keep => (LineKind::Context, j + 1, a[i]),
            Op::Remove => (LineKind::Removed, i + 1, a[i]),
            Op::Add => (LineKind::Added, j + 1, b[j]),
        };
        if near {
            d.lines.push(DiffLine {
                kind,
                number,
                text: text.to_string(),
            });
        }
        match op {
            Op::Keep => {
                i += 1;
                j += 1;
            }
            Op::Remove => {
                i += 1;
                d.removed += 1;
            }
            Op::Add => {
                j += 1;
                d.added += 1;
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(d: &Diff) -> String {
        d.lines
            .iter()
            .map(|l| match l.kind {
                LineKind::Hunk => format!("@{}", l.number),
                LineKind::Context => format!(" {}:{}", l.number, l.text),
                LineKind::Removed => format!("-{}:{}", l.number, l.text),
                LineKind::Added => format!("+{}:{}", l.number, l.text),
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn shows_only_changed_lines_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let d = diff(old, &old.replace("5\n", "five\n5b\n"));
        assert_eq!(
            show(&d),
            "@2| 2:2| 3:3| 4:4|-5:5|+5:five|+6:5b| 7:6| 8:7| 9:8"
        );
        assert_eq!((d.added, d.removed), (2, 1));
    }

    #[test]
    fn distant_changes_become_separate_hunks() {
        let old: String = (1..=30).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l2\n", "").replace("l25\n", "x\n");
        let d = diff(&old, &new);
        let hunks = d.lines.iter().filter(|l| l.kind == LineKind::Hunk).count();
        assert_eq!(hunks, 2, "{}", show(&d));
        assert_eq!((d.added, d.removed), (1, 2));
        assert!(show(&d).contains("-25:l25|+24:x"), "{}", show(&d));
    }

    #[test]
    fn new_empty_equal_and_line_ending_only_changes() {
        assert_eq!(show(&diff("", "a\nb\n")), "@1|+1:a|+2:b");
        assert_eq!(show(&diff("a\n", "")), "@1|-1:a");
        assert_eq!(diff("a\nb\n", "a\nb\n"), Diff::default());
        assert_eq!(diff("a\r\nb\r\n", "a\nb\n"), Diff::default());
    }

    /// Applying the diff's lines must rebuild both sides, whatever the input.
    #[test]
    fn random_edits_are_consistent() {
        let mut rng = fastrand::Rng::with_seed(7);
        for _ in 0..500 {
            let mut text = |n: usize| -> Vec<String> {
                (0..rng.usize(0..n))
                    .map(|_| rng.u8(0..4).to_string())
                    .collect()
            };
            let (a, b) = (text(12), text(12));
            let d = diff(&a.join("\n"), &b.join("\n"));
            assert_eq!(a.len() + d.added, b.len() + d.removed);
            for l in &d.lines {
                match l.kind {
                    LineKind::Removed => assert_eq!(a[l.number - 1], l.text),
                    LineKind::Added | LineKind::Context => assert_eq!(b[l.number - 1], l.text),
                    LineKind::Hunk => {}
                }
            }
        }
    }

    #[test]
    fn huge_rewrites_are_not_aligned() {
        let a: String = (0..5000).map(|i| format!("a{i}\n")).collect();
        let b: String = (0..5000).map(|i| format!("b{i}\n")).collect();
        let d = diff(&a, &b);
        assert_eq!((d.added, d.removed), (5000, 5000));
    }
}
