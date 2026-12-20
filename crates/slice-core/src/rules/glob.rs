//! The glob matching rules use for paths and branches.

/// Whether `path` matches `pattern`. `*` matches within one path segment, `?` one character, `**/` zero or more
/// whole segments, a trailing `/**` everything below. Case-sensitive, like Git paths.
///
/// The pattern is trimmed first (a stray space typed in the editor never makes a rule silently miss), and an empty
/// pattern matches nothing.
pub fn glob(pattern: &str, path: &str) -> bool {
    matches(pattern, path, false)
}

/// [`glob`], ignoring case: `src/auth/**` matches `src/Auth/Login.cs`. For paths that guard something (sensitive
/// paths, `never_touches`), where a capitalised folder must not slip through.
pub fn glob_ignoring_case(pattern: &str, path: &str) -> bool {
    matches(pattern, path, true)
}

/// [`glob`] or [`glob_ignoring_case`].
fn matches(pattern: &str, path: &str, fold: bool) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path, fold)
}

/// Whole segments against whole segments. `**` takes zero or more of them, except last, where it takes at least
/// one (what is below a folder, not the folder itself); a pattern that is only `**` takes everything.
///
/// Dynamic programming over (pattern segment, path segment), from the end: `ok[i][j]` is whether `pattern[i..]`
/// matches `path[j..]`. Polynomial however many `**` a pattern stacks; a hostile glob must not freeze the UI.
fn segments(pattern: &[&str], path: &[&str], fold: bool) -> bool {
    let (p, n) = (pattern.len(), path.len());
    let mut ok = vec![vec![false; n + 1]; p + 1];
    ok[p][n] = true;
    for i in (0..p).rev() {
        for j in (0..=n).rev() {
            ok[i][j] = match pattern[i] {
                "**" if i == p - 1 => j < n,
                "**" => ok[i + 1][j] || (j < n && ok[i][j + 1]),
                one => j < n && ok[i + 1][j + 1] && segment(one, path[j], fold),
            };
        }
    }
    ok[0][0]
}

/// One segment: `*` any run of characters, `?` exactly one. The greedy two-pointer match: on a mismatch, the last
/// `*` takes one more character and matching resumes after it. At most pattern × name steps. `fold`: characters
/// compare by their lowercase forms.
fn segment(pattern: &str, name: &str, fold: bool) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    // The last `*` seen and the name position it was tried at.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || same(pattern[p], name[n], fold)) {
            p += 1;
            n += 1;
        } else if let Some((sp, sn)) = star {
            star = Some((sp, sn + 1));
            p = sp + 1;
            n = sn + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// `a` and `b` are the same character, or, with `fold`, the same in lowercase.
fn same(a: char, b: char, fold: bool) -> bool {
    a == b || (fold && a.to_lowercase().eq(b.to_lowercase()))
}

#[cfg(test)]
mod tests;
