#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
}

/// Deterministic case-insensitive fuzzy subsequence matcher.
///
/// Prefers exact matches, prefixes, consecutive runs, word boundaries (`_`, `-`, `.`, ` `, `:`),
/// and shorter candidates.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    let q = query.trim();
    if q.is_empty() {
        return Some(FuzzyMatch { score: 0 });
    }

    let q_chars: Vec<char> = q.chars().map(|c| c.to_ascii_lowercase()).collect();
    let c_chars: Vec<char> = candidate.chars().map(|c| c.to_ascii_lowercase()).collect();

    if c_chars.len() < q_chars.len() {
        return None;
    }

    if c_chars == q_chars {
        return Some(FuzzyMatch { score: 10_000 });
    }

    let mut score: i32 = 0;
    let mut qi = 0;
    let mut last_match: Option<usize> = None;

    for (ci, &ch) in c_chars.iter().enumerate() {
        if qi < q_chars.len() && ch == q_chars[qi] {
            let mut bonus = 10;
            if ci == 0 {
                bonus += 24;
            }
            if ci == qi {
                bonus += 16;
            }
            if let Some(prev) = last_match
                && prev + 1 == ci
            {
                bonus += 22;
            }
            if ci > 0 && is_word_boundary(c_chars[ci - 1]) {
                bonus += 18;
            }
            score += bonus;
            last_match = Some(ci);
            qi += 1;
        }
    }

    if qi != q_chars.len() {
        return None;
    }

    // Small penalty for candidate length so tighter names rank first.
    score -= (c_chars.len().saturating_sub(q_chars.len())).min(200) as i32;
    Some(FuzzyMatch { score })
}

fn is_word_boundary(prev: char) -> bool {
    matches!(prev, '_' | '-' | '.' | ' ' | ':' | '/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_with_zero_score() {
        assert_eq!(fuzzy_match("", "anything"), Some(FuzzyMatch { score: 0 }));
        assert_eq!(fuzzy_match("   ", "main"), Some(FuzzyMatch { score: 0 }));
    }

    #[test]
    fn exact_beats_prefix_beats_loose_subsequence() {
        let exact = fuzzy_match("mix", "mix").unwrap().score;
        let prefix = fuzzy_match("mix", "mix_values").unwrap().score;
        let boundary = fuzzy_match("mix", "mirage_mix_fn").unwrap().score;
        let loose = fuzzy_match("mix", "my_internal_execute").unwrap().score;

        assert!(exact > prefix);
        assert!(prefix > loose);
        assert!(boundary > loose);
    }

    #[test]
    fn case_insensitive_and_non_match() {
        assert!(fuzzy_match("VARARGS", "mirage_sum_varargs").is_some());
        assert!(fuzzy_match("xyz", "mirage_mix").is_none());
    }
}
