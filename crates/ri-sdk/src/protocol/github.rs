//! GitHub repository specs shared by the desktop field and the server clone.

/// A github.com owner and repository, without the `.git` suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub repo: String,
}

/// `github:owner/repo` stored on the workspace description.
pub fn github_marker(repo: &GithubRepo) -> String {
    format!("github:{}/{}", repo.owner, repo.repo)
}

/// The description mark, when it is exactly one accepted spec.
pub fn parse_github_marker(description: &str) -> Option<GithubRepo> {
    let rest = description.strip_prefix("github:")?;
    parse_github_spec(rest).ok()
}

/// `https://github.com/owner/repo.git`
pub fn github_clone_url(repo: &GithubRepo) -> String {
    format!("https://github.com/{}/{}.git", repo.owner, repo.repo)
}

/// True when `url` names the same owner and repo, ignoring ASCII case.
pub fn github_origin_matches(url: &str, repo: &GithubRepo) -> bool {
    parse_github_spec(url.trim()).ok().is_some_and(|parsed| {
        parsed.owner.eq_ignore_ascii_case(&repo.owner)
            && parsed.repo.eq_ignore_ascii_case(&repo.repo)
    })
}

/// Parse `owner/repo` or a github.com URL. See the workspace-choice spec.
pub fn parse_github_spec(input: &str) -> Result<GithubRepo, &'static str> {
    let spec = input.trim();
    if spec.is_empty() {
        return Err("empty github spec");
    }
    let pair = if let Some(rest) = spec.strip_prefix("git@github.com:") {
        split_pair(rest)?
    } else if let Some(rest) = strip_github_http(spec) {
        split_pair(rest)?
    } else if spec.contains("://") || spec.contains('@') || spec.contains(':') {
        return Err("not a github.com spec");
    } else {
        split_pair(spec)?
    };
    let repo = pair
        .1
        .strip_suffix(".git")
        .filter(|rest| !rest.is_empty())
        .unwrap_or(pair.1);
    if !segment_ok(pair.0) || !segment_ok(repo) {
        return Err("invalid github name");
    }
    Ok(GithubRepo {
        owner: pair.0.to_string(),
        repo: repo.to_string(),
    })
}

fn strip_github_http(spec: &str) -> Option<&str> {
    let rest = spec
        .strip_prefix("https://github.com/")
        .or_else(|| spec.strip_prefix("http://github.com/"))?;
    if rest.contains('@') || rest.contains('?') || rest.contains('#') || rest.contains(':') {
        return None;
    }
    Some(rest)
}

fn split_pair(path: &str) -> Result<(&str, &str), &'static str> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let (owner, repo) = path.split_once('/').ok_or("missing repo")?;
    if repo.contains('/') {
        return Err("extra path");
    }
    Ok((owner, repo))
}

fn segment_ok(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return false;
    }
    let last = *bytes.last().unwrap_or(&0);
    last != b'.' && last != b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCEPT: &[(&str, &str, &str)] = &[
        ("acme/widgets", "acme", "widgets"),
        ("  acme/widgets  ", "acme", "widgets"),
        ("acme/widgets.git", "acme", "widgets"),
        ("https://github.com/acme/widgets", "acme", "widgets"),
        ("https://github.com/acme/widgets.git", "acme", "widgets"),
        ("https://github.com/acme/widgets/", "acme", "widgets"),
        ("http://github.com/acme/widgets.git", "acme", "widgets"),
        ("git@github.com:acme/widgets.git", "acme", "widgets"),
        ("git@github.com:acme/widgets", "acme", "widgets"),
        ("Acme/Widgets", "Acme", "Widgets"),
        ("a.b/c-d_e", "a.b", "c-d_e"),
    ];

    const REJECT: &[&str] = &[
        "",
        "   ",
        "acme",
        "acme/",
        "/widgets",
        "acme/widgets/extra",
        "https://gitlab.com/acme/widgets",
        "https://github.com/acme/widgets/extra",
        "https://github.com/acme/widgets.git?x=1",
        "https://github.com/acme/widgets#frag",
        "https://github.com:443/acme/widgets",
        "https://user@github.com/acme/widgets",
        "acme/../widgets",
        "acme/widgets;rm",
        ".hidden/widgets",
        "acme/.git",
        "-acme/widgets",
        "acme/widgets.",
        "github.com/acme/widgets",
    ];

    #[test]
    fn accepted_specs_name_the_repo_and_rejected_specs_fail() {
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for (spec, owner, repo) in ACCEPT {
            let parsed = parse_github_spec(spec).unwrap_or_else(|err| panic!("{spec}: {err}"));
            assert_eq!(parsed.owner, *owner, "{spec}");
            assert_eq!(parsed.repo, *repo, "{spec}");
            assert_eq!(
                github_clone_url(&parsed),
                format!("https://github.com/{owner}/{repo}.git")
            );
            assert_eq!(github_marker(&parsed), format!("github:{owner}/{repo}"));
            assert!(github_origin_matches(
                &format!(
                    "https://github.com/{}/{}.git",
                    owner.to_ascii_lowercase(),
                    repo.to_ascii_lowercase()
                ),
                &parsed
            ));
            accepted += 1;
        }
        for spec in REJECT {
            assert!(parse_github_spec(spec).is_err(), "accepted {spec:?}");
            rejected += 1;
        }
        assert_eq!(accepted, ACCEPT.len());
        assert_eq!(rejected, REJECT.len());
        assert!(accepted >= 11 && rejected >= 19);
    }
}
