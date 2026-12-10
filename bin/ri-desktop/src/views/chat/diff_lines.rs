pub fn hunk_starts(line: &str) -> Option<(usize, usize)> {
    let mut tokens = line.split_whitespace();
    if tokens.next()? != "@@" {
        return None;
    }
    let old = tokens
        .next()?
        .trim_start_matches('-')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    let new = tokens
        .next()?
        .trim_start_matches('+')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new))
}

pub fn diff_row_numbers(
    line: &str,
    old_ln: &mut usize,
    new_ln: &mut usize,
) -> (Option<usize>, Option<usize>, &'static str) {
    match line.as_bytes().first() {
        Some(b'+') => {
            let number = *new_ln;
            *new_ln += 1;
            (None, Some(number), "+")
        }
        Some(b'-') => {
            let number = *old_ln;
            *old_ln += 1;
            (Some(number), None, "-")
        }
        _ => {
            let old_number = *old_ln;
            let new_number = *new_ln;
            *old_ln += 1;
            *new_ln += 1;
            (Some(old_number), Some(new_number), "")
        }
    }
}
