pub fn adjust_index_after_remove(index: &mut usize, removed: usize, remaining: usize) {
    if removed < *index {
        *index -= 1;
    } else if *index >= remaining {
        *index = remaining.saturating_sub(1);
    }
}

/// `base`, or `base 2`, `base 3` and so on. The daemon addresses profiles and macros by
/// name, so a duplicate would make every later request ambiguous.
pub fn unique_name(base: &str, is_taken: impl Fn(&str) -> bool) -> String {
    if !is_taken(base) {
        return base.to_string();
    }

    (2..)
        .map(|suffix| format!("{base} {suffix}"))
        .find(|candidate| !is_taken(candidate))
        .expect("an unbounded range always has a free suffix")
}
