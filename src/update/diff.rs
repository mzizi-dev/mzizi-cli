//! What changes between two versions of a file, line by line.

/// A line of a comparison: kept, taken out or put in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line<'a> {
    /// In both.
    Same(&'a str),
    /// Only in the old version.
    Out(&'a str),
    /// Only in the new version.
    In(&'a str),
}

/// Compare two texts.
pub fn lines<'a>(old: &'a str, new: &'a str) -> Vec<Line<'a>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (x, y) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    // The longest run of lines both have, by the textbook table.
    let wide = y.len() + 1;
    let mut best = vec![0u32; (x.len() + 1) * wide];
    for i in (0..x.len()).rev() {
        for j in (0..y.len()).rev() {
            best[i * wide + j] = if x[i] == y[j] {
                best[(i + 1) * wide + j + 1] + 1
            } else {
                best[(i + 1) * wide + j].max(best[i * wide + j + 1])
            };
        }
    }
    let mut out: Vec<Line> = a[..head].iter().map(|l| Line::Same(l)).collect();
    let (mut i, mut j) = (0, 0);
    while i < x.len() || j < y.len() {
        if i < x.len() && j < y.len() && x[i] == y[j] {
            out.push(Line::Same(x[i]));
            (i, j) = (i + 1, j + 1);
        } else if i < x.len()
            && (j == y.len() || best[(i + 1) * wide + j] >= best[i * wide + j + 1])
        {
            out.push(Line::Out(x[i]));
            i += 1;
        } else {
            out.push(Line::In(y[j]));
            j += 1;
        }
    }
    out.extend(a[a.len() - tail..].iter().map(|l| Line::Same(l)));
    out
}

/// `+12 -4`.
pub fn count(old: &str, new: &str) -> String {
    let all = lines(old, new);
    let of = |f: fn(&Line) -> bool| all.iter().filter(|l| f(l)).count();
    format!(
        "+{} -{}",
        of(|l| matches!(l, Line::In(_))),
        of(|l| matches!(l, Line::Out(_)))
    )
}

/// The changed lines with two lines around them, as `+`, `-` and plain text.
pub fn render(old: &str, new: &str) -> String {
    const AROUND: usize = 2;
    let all = lines(old, new);
    let changed: Vec<usize> = (0..all.len())
        .filter(|i| !matches!(all[*i], Line::Same(_)))
        .collect();
    let (mut out, mut last) = (String::new(), None);
    for (i, line) in all.iter().enumerate() {
        let at = changed.partition_point(|c| c + AROUND < i);
        if !changed.get(at).is_some_and(|c| *c <= i + AROUND) {
            continue;
        }
        if last.is_some_and(|l| l + 1 != i) {
            out.push_str("    ...\n");
        }
        last = Some(i);
        let (mark, text) = match line {
            Line::Same(t) => (' ', t),
            Line::Out(t) => ('-', t),
            Line::In(t) => ('+', t),
        };
        out.push_str(&format!("  {mark} {text}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_what_changed_with_a_little_around_it() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\n";
        let new = "a\nb\nC\nd\ne\nf\ng\nh\ni\nj\n";
        assert_eq!(count(old, new), "+2 -1");
        assert_eq!(
            render(old, new),
            "    a\n    b\n  - c\n  + C\n    d\n    e\n    ...\n    h\n    i\n  + j\n"
        );
        assert_eq!(render(old, old), "");
    }
}
