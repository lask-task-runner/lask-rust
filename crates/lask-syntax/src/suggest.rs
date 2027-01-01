//! Corrections for a misspelt name (spec 14.3): the names of the same
//! kind in scope that lie close to what was written.

/// The candidates for a misspelt name, closest first and at most three.
/// Case does not count, and `-` and `_` are one character, so that the
/// command-line form `cowsay-hello` finds `cowsay_hello`. A candidate
/// is kept within a distance of a third of the name, and at least 1.
///
/// ```
/// use lask_syntax::suggest::suggest;
/// assert_eq!(suggest("helo", ["hello", "help", "world"]), ["hello", "help"]);
/// assert_eq!(suggest("cowsay-helo", ["cowsay_hello"]), ["cowsay_hello"]);
/// ```
pub fn suggest<S: AsRef<str>>(name: &str, pool: impl IntoIterator<Item = S>) -> Vec<String> {
    suggest_any(&[name], pool)
}

/// [`suggest`] for several names written at once, each candidate ranked
/// by its distance to the closest of them.
pub fn suggest_any<S: AsRef<str>>(
    written: &[&str],
    pool: impl IntoIterator<Item = S>,
) -> Vec<String> {
    let mut found: Vec<(usize, String)> = Vec::new();
    for c in pool {
        let c = c.as_ref();
        if written.contains(&c) || found.iter().any(|(_, f)| f == c) {
            continue;
        }
        let closest = written
            .iter()
            .filter_map(|w| {
                let d = edit_distance(&normalise(w), &normalise(c));
                (d <= (w.chars().count() / 3).max(1)).then_some(d)
            })
            .min();
        if let Some(d) = closest {
            found.push((d, c.to_string()));
        }
    }
    found.sort();
    found.truncate(3);
    found.into_iter().map(|(_, c)| c).collect()
}

fn normalise(name: &str) -> String {
    name.to_lowercase().replace('-', "_")
}

/// The optimal string alignment distance: insertions, deletions,
/// substitutions, and transpositions of two adjacent characters.
///
/// ```
/// use lask_syntax::suggest::edit_distance;
/// assert_eq!(edit_distance("hlelo", "hello"), 1);
/// assert_eq!(edit_distance("pyhton", "python"), 1);
/// assert_eq!(edit_distance("kitten", "sitting"), 3);
/// ```
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut before: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            row[j] = (prev[j] + 1).min(row[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut prev, row);
    }
    prev[b.len()]
}
