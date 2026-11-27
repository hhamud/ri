//! Agent Skills: protocol directories the composer can attach to a prompt.
//!
//! Skills are local files, not server records, so the list is available while
//! disconnected and editing is just editing a file. The only search roots are
//! the Agent Skills locations:
//!
//! - `<workspace>/.agents/skills` for project skills
//! - `~/.agents/skills` for global skills
//!
//! Every skill is a directory containing `SKILL.md`; a project skill shadows a
//! global one with the same name.
//!
//! ```text
//! ---
//! name: review
//! description: Review a diff for correctness and missing tests
//! ---
//! Read the diff, list concrete defects first, then ...
//! ```
//!
//! The body is what reaches the model. Frontmatter is stripped before sending.

use std::path::{Path, PathBuf};

/// The composer command that opens the picker.
pub const COMMAND: &str = "/skills";

/// A skill directory must contain this file.
pub const SKILL_FILE: &str = "SKILL.md";

/// Longest derived description kept for the picker row.
const DESCRIPTION_PREVIEW_CHARS: usize = 140;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Stable identity: what `/skills` selection and dedupe key on.
    pub name: String,
    /// One line shown beside the name and matched by the filter.
    pub description: String,
    /// The instructions sent to the model. Frontmatter is stripped.
    pub body: String,
    /// Absolute path to `SKILL.md`.
    pub path: PathBuf,
}

impl Skill {
    /// The skill's own directory, where `scripts/`, `references/` and
    /// `assets/` live.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }
}

/// Where the picker searches, most specific first.
///
/// `global` is normally [`global_dir`]; callers pass it explicitly so a test
/// run never reads or writes the real home folder. An empty or missing
/// directory is not an error: skills are optional and the picker's empty state
/// says where to put one.
pub fn roots(workspace_root: Option<&Path>, global: Option<PathBuf>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = workspace_root.filter(|root| !root.as_os_str().is_empty()) {
        roots.push(root.join(".agents").join("skills"));
    }
    roots.extend(global);
    roots
}

/// `~/.agents/skills`, the path that exists regardless of the open workspace.
pub fn global_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".agents").join("skills"))
}

/// Every skill in every root, project shadows global, sorted by name.
pub fn load(roots: &[PathBuf]) -> Vec<Skill> {
    let mut skills: Vec<Skill> = Vec::new();
    for root in roots {
        for skill in discover(root) {
            if skills.iter().all(|known| known.name != skill.name) {
                skills.push(skill);
            }
        }
    }
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    skills
}

/// Read the skill directories in one root.
///
/// Only `<name>/SKILL.md` counts. Flat markdown files, hidden directories, and
/// directories without a `SKILL.md` are ignored so the folder can hold notes
/// without inventing skills.
pub fn discover(root: &Path) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut skills = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || is_hidden(&path) {
            continue;
        }
        let nested = path.join(SKILL_FILE);
        if nested.is_file()
            && let Some(skill) = read_skill(&nested, dir_name(&path))
        {
            skills.push(skill);
        }
    }
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    skills
}

/// Read one skill again from the file it was loaded from.
///
/// The picker's list is a snapshot: a staged skill carries the body that was on
/// disk when the list was scanned, and the file can be edited after that (in
/// the in-app editor, in `$EDITOR`, by a branch switch). Sending re-reads so the
/// model gets what the file says now. `None` means the file is gone or
/// unreadable, and the caller keeps what it already had.
pub fn reread(skill: &Skill) -> Option<Skill> {
    read_skill(&skill.path, skill.name.clone())
}

/// What a rescan found different from the list the picker was showing.
///
/// A refresh is worth reporting even when it finds nothing: "no changes" is the
/// answer to "did my edit land", and silence would read the same as a refresh
/// that never ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    added: Vec<String>,
    edited: Vec<String>,
    removed: Vec<String>,
}

impl Changes {
    /// Compare the loaded list with a fresh scan. Names are the identity, so a
    /// rename reads as one removal and one addition.
    pub fn between(previous: &[Skill], current: &[Skill]) -> Self {
        let mut changes = Changes::default();
        for skill in current {
            match previous.iter().find(|known| known.name == skill.name) {
                None => changes.added.push(skill.name.clone()),
                Some(known)
                    if known.description != skill.description || known.body != skill.body =>
                {
                    changes.edited.push(skill.name.clone());
                }
                Some(_) => {}
            }
        }
        for skill in previous {
            if !current.iter().any(|fresh| fresh.name == skill.name) {
                changes.removed.push(skill.name.clone());
            }
        }
        changes
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.edited.is_empty() && self.removed.is_empty()
    }

    /// One line for the palette footer. Counts only: the rows underneath already
    /// name the skills, so this answers "did anything change" and nothing more.
    pub fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (count, label) in [
            (self.added.len(), "added"),
            (self.edited.len(), "edited"),
            (self.removed.len(), "removed"),
        ] {
            if count > 0 {
                parts.push(format!("{count} {label}"));
            }
        }
        if parts.is_empty() {
            return "Skills reloaded · no changes".to_string();
        }
        format!("Skills reloaded · {}", parts.join(" · "))
    }
}

/// The query typed after `/skills`, or `None` when the draft is not a command.
///
/// `/skills` and `/skills ` both yield an empty query, so the picker opens
/// with every skill listed before the first character of a filter.
pub fn command_query(draft: &str) -> Option<&str> {
    let rest = draft.strip_prefix(COMMAND)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix(' ')
    }
}

/// Filter and rank skills for the picker. An empty query keeps every skill.
pub fn filter<'a>(skills: &'a [Skill], query: &str) -> Vec<&'a Skill> {
    let needle = query.trim().to_lowercase();
    let mut matched: Vec<(MatchRank, &Skill)> = skills
        .iter()
        .filter_map(|skill| rank(skill, &needle).map(|rank| (rank, skill)))
        .collect();
    matched.sort_by(|(left_rank, left), (right_rank, right)| {
        left_rank
            .cmp(right_rank)
            .then_with(|| left.name.cmp(&right.name))
    });
    matched.into_iter().map(|(_, skill)| skill).collect()
}

/// The prompt handed to the model: the skill body first, then what the person
/// typed. Wrapping the body in a tag keeps a long skill from reading as if the
/// person wrote it.
pub fn compose_prompt(skill: &Skill, prompt: &str) -> String {
    let mut out = format!(
        "<skill name=\"{}\">\n{}\n</skill>",
        skill.name,
        skill.body.trim()
    );
    let prompt = prompt.trim();
    if !prompt.is_empty() {
        out.push_str("\n\n");
        out.push_str(prompt);
    }
    out
}

/// Create `<dir>/<slug>/SKILL.md` and return the file path.
///
/// An existing skill is never overwritten: repeated calls land on `name-2`,
/// `name-3`, and so on. The new skill is a protocol directory from the start.
pub fn create(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    use anyhow::Context;

    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let slug = slugify(name);
    for attempt in 1.. {
        let skill_name = if attempt == 1 {
            slug.clone()
        } else {
            format!("{slug}-{attempt}")
        };
        let skill_dir = dir.join(&skill_name);
        match std::fs::create_dir(&skill_dir) {
            Ok(()) => {
                let path = skill_dir.join(SKILL_FILE);
                std::fs::write(&path, template(&skill_name).as_bytes())
                    .with_context(|| format!("write {}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("create {}", skill_dir.display()));
            }
        }
    }
    unreachable!("the loop only returns")
}

/// Save an existing skill after an in-app edit.
///
/// The name is slugified and becomes the directory name; renaming moves the
/// whole skill directory so `scripts/`, `references/` and `assets/` travel with
/// it. Unknown frontmatter keys are preserved. Returns the `SKILL.md` path.
pub fn save(
    original: &Skill,
    name: &str,
    description: &str,
    body: &str,
) -> anyhow::Result<PathBuf> {
    use anyhow::{Context, bail};

    let root = original
        .path
        .parent()
        .and_then(Path::parent)
        .context("skill path has no root")?;
    let slug = slugify(name);
    let new_dir = root.join(&slug);
    if new_dir != original.dir() {
        if new_dir.exists() {
            bail!("a skill named {slug} already exists");
        }
        std::fs::rename(original.dir(), &new_dir).with_context(|| {
            format!(
                "rename {} to {}",
                original.dir().display(),
                new_dir.display()
            )
        })?;
    }
    let path = new_dir.join(SKILL_FILE);
    let raw = std::fs::read_to_string(&path).unwrap_or_default();
    let (header, _) = split_frontmatter(&raw);
    let description =
        non_empty(description.to_string()).unwrap_or_else(|| first_line_preview(body));
    let mut extra = Vec::new();
    for line in header.unwrap_or_default().lines() {
        let key = line
            .split_once(':')
            .map(|(key, _)| key.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if key != "name" && key != "description" {
            extra.push(line.trim_end());
        }
    }
    let mut next = format!("---\nname: {slug}\ndescription: {description}\n");
    for line in extra {
        if !line.is_empty() {
            next.push_str(line);
            next.push('\n');
        }
    }
    next.push_str("---\n");
    let body = body.trim();
    if !body.is_empty() {
        next.push('\n');
        next.push_str(body);
        next.push('\n');
    }
    std::fs::write(&path, next).with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

/// What one bulk import did. Paths are not returned because the picker
/// rescans the target root immediately afterwards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
}

/// Copy Claude Code skills, Claude commands, and legacy Codex prompts into
/// `target`.
///
/// Standard Claude skill directories are copied verbatim, including their
/// `scripts/`, `references/`, and `assets/`. Flat command files are converted
/// to `<name>/SKILL.md`; their `$ARGUMENTS` / `$1` placeholders are left as
/// written because ri passes the typed prompt after the skill body. Existing
/// names are skipped, never overwritten.
pub fn import_external(
    target: &Path,
    workspace_root: Option<&Path>,
    home: Option<&Path>,
) -> ImportReport {
    let mut report = ImportReport::default();
    let mut sources: Vec<(PathBuf, bool)> = Vec::new();
    if let Some(root) = workspace_root {
        sources.push((root.join(".claude").join("skills"), true));
        sources.push((root.join(".claude").join("commands"), false));
    }
    if let Some(home) = home {
        sources.push((home.join(".claude").join("skills"), true));
        sources.push((home.join(".claude").join("commands"), false));
        sources.push((home.join(".codex").join("prompts"), false));
    }
    if std::fs::create_dir_all(target).is_err() {
        report.failed.push(format!("create {}", target.display()));
        return report;
    }
    for (source, directory_skills) in sources {
        let Ok(entries) = std::fs::read_dir(&source) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if directory_skills {
                if !file_type.is_dir() || is_hidden(&path) || !path.join(SKILL_FILE).is_file() {
                    continue;
                }
                let Some(name) = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                else {
                    continue;
                };
                let destination = target.join(&name);
                if destination.exists() {
                    report.skipped += 1;
                    continue;
                }
                match copy_tree(&path, &destination) {
                    Ok(()) => report.imported += 1,
                    Err(error) => report.failed.push(format!("{name}: {error}")),
                }
            } else if file_type.is_file() && is_markdown(&path) && !is_hidden(&path) {
                let fallback = file_stem(&path);
                let slug = slugify(&fallback);
                let destination = target.join(&slug);
                if destination.exists() {
                    report.skipped += 1;
                    continue;
                }
                let Ok(raw) = std::fs::read_to_string(&path) else {
                    report.failed.push(format!("{fallback}: unreadable"));
                    continue;
                };
                let parsed = parse(&raw, fallback, path.clone());
                let description = if parsed.description.is_empty() {
                    "Imported command".to_string()
                } else {
                    parsed.description
                };
                let body = parsed.body;
                let contents = format!(
                    "---\nname: {slug}\ndescription: {description}\n---\n\n{}\n",
                    body.trim()
                );
                if let Err(error) = std::fs::create_dir_all(&destination)
                    .and_then(|()| std::fs::write(destination.join(SKILL_FILE), contents))
                {
                    report.failed.push(format!("{slug}: {error}"));
                } else {
                    report.imported += 1;
                }
            }
        }
    }
    report
}

fn copy_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_tree(&from, &to)?;
        } else if file_type.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn template(name: &str) -> String {
    format!(
        "---\n\
         name: {name}\n\
         description: When this skill should be used, on one line.\n\
         ---\n\
         \n\
         Write the instructions the agent should follow. This body is sent with\n\
         the prompt you type after choosing the skill from /skills.\n"
    )
}

fn rank(skill: &Skill, needle: &str) -> Option<MatchRank> {
    if needle.is_empty() {
        return Some(MatchRank::Description);
    }
    let name = skill.name.to_lowercase();
    if name.starts_with(needle) {
        Some(MatchRank::NamePrefix)
    } else if name.contains(needle) {
        Some(MatchRank::NameContains)
    } else if skill.description.to_lowercase().contains(needle) {
        Some(MatchRank::Description)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MatchRank {
    NamePrefix,
    NameContains,
    Description,
}

fn read_skill(path: &Path, fallback_name: String) -> Option<Skill> {
    let raw = std::fs::read_to_string(path).ok()?;
    Some(parse(&raw, fallback_name, path.to_path_buf()))
}

/// Split frontmatter from its body. `None` means the file has no complete
/// fenced header, so the whole file is instructions.
fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    // Editors on Windows may save a byte-order mark ahead of the fence.
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let Some(rest) = raw.strip_prefix("---") else {
        return (None, raw);
    };
    // The opening fence must be the whole first line.
    let Some(rest) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    else {
        return (None, raw);
    };
    let Some(header_end) = rest.find("\n---") else {
        return (None, raw);
    };
    let header = &rest[..header_end];
    let after = &rest[header_end + 4..];
    // Consume the rest of the closing fence line.
    let body = after
        .strip_prefix('\r')
        .unwrap_or(after)
        .strip_prefix('\n')
        .unwrap_or(after);
    (Some(header), body)
}

fn parse(raw: &str, fallback_name: String, path: PathBuf) -> Skill {
    let (header, body) = split_frontmatter(raw);
    let mut name = None;
    let mut description = None;
    for line in header.unwrap_or_default().lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = non_empty(unquote(value.trim()).to_string());
        match key.trim().to_ascii_lowercase().as_str() {
            "name" => name = value,
            "description" => description = value,
            _ => {}
        }
    }
    let name = name.unwrap_or(fallback_name);
    let body = body.trim().to_string();
    let description = description.unwrap_or_else(|| first_line_preview(&body));
    Skill {
        name,
        description,
        body,
        path,
    }
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim().to_string())
        .unwrap_or_default()
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .map(|name| name.to_string_lossy().starts_with('.'))
        .unwrap_or(true)
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().trim().to_string())
        .unwrap_or_default()
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn first_line_preview(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() > DESCRIPTION_PREVIEW_CHARS {
        let preview: String = line.chars().take(DESCRIPTION_PREVIEW_CHARS - 1).collect();
        format!("{preview}…")
    } else {
        line.to_string()
    }
}

/// `Review Diff!` becomes `review-diff`, which is also the default skill name.
fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(character.to_ascii_lowercase());
        } else if character.is_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.extend(character.to_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if slug.is_empty() {
        "skill".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, description: &str) -> Skill {
        Skill {
            name: name.to_string(),
            description: description.to_string(),
            body: format!("{name} body"),
            path: PathBuf::from(format!("{name}/SKILL.md")),
        }
    }

    fn write_skill(root: &Path, name: &str, body: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), body).unwrap();
    }

    #[test]
    fn there_is_no_command_without_the_whole_prefix() {
        assert_eq!(command_query("/skills"), Some(""));
        assert_eq!(command_query("/skills "), Some(""));
        assert_eq!(command_query("/skills rev"), Some("rev"));
        assert_eq!(command_query("/skills\t"), None);
        assert_eq!(command_query("/skill"), None);
        assert_eq!(command_query("please run /skills"), None);
        assert_eq!(command_query("hello"), None);
    }

    #[test]
    fn frontmatter_supplies_name_and_description() {
        let parsed = parse(
            "---\nname: review\ndescription: \"Find bugs: then report\"\n---\nRead the diff.\n",
            "fallback".into(),
            PathBuf::from("ignored/SKILL.md"),
        );
        assert_eq!(parsed.name, "review");
        assert_eq!(parsed.description, "Find bugs: then report");
        assert_eq!(parsed.body, "Read the diff.");
        assert_eq!(parsed.path, PathBuf::from("ignored/SKILL.md"));
    }

    #[test]
    fn frontmatter_is_optional_and_the_directory_names_the_skill() {
        let parsed = parse(
            "Summarise a document for a busy reader.\n\nKeep it under one page.\n",
            "summarise".into(),
            PathBuf::from("summarise/SKILL.md"),
        );
        assert_eq!(parsed.name, "summarise");
        assert_eq!(
            parsed.description,
            "Summarise a document for a busy reader."
        );
        assert_eq!(
            parsed.body,
            "Summarise a document for a busy reader.\n\nKeep it under one page."
        );
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_the_frontmatter() {
        let parsed = parse(
            "\u{feff}---\nname: notes\n---\nBody.",
            "fallback".into(),
            PathBuf::from("notes/SKILL.md"),
        );
        assert_eq!(parsed.name, "notes");
        assert_eq!(parsed.body, "Body.");
    }

    #[test]
    fn an_unterminated_fence_leaves_the_instructions_intact() {
        let parsed = parse(
            "---\nname: broken\nStill instructions.\n",
            "broken".into(),
            PathBuf::from("broken/SKILL.md"),
        );
        assert_eq!(parsed.name, "broken");
        assert_eq!(parsed.body, "---\nname: broken\nStill instructions.");
    }

    #[test]
    fn an_empty_name_or_description_falls_back() {
        let parsed = parse(
            "---\nname:   \ndescription:\n---\nDo the thing.\n",
            "fallback".into(),
            PathBuf::from("fallback/SKILL.md"),
        );
        assert_eq!(parsed.name, "fallback");
        assert_eq!(parsed.description, "Do the thing.");
    }

    #[test]
    fn long_descriptions_from_the_body_are_capped() {
        let body = "x".repeat(DESCRIPTION_PREVIEW_CHARS + 30);
        let parsed = parse(&body, "long".into(), PathBuf::from("long/SKILL.md"));
        assert_eq!(
            parsed.description.chars().count(),
            DESCRIPTION_PREVIEW_CHARS
        );
        assert!(parsed.description.ends_with('…'));
    }

    #[test]
    fn filtering_prefers_name_prefixes_then_name_then_description() {
        let skills = vec![
            skill("review", "look at a diff"),
            skill("release", "look at a review checklist"),
            skill("deploy", "review then ship"),
        ];
        let names: Vec<&str> = filter(&skills, "re")
            .into_iter()
            .map(|skill| skill.name.as_str())
            .collect();
        assert_eq!(names, vec!["release", "review", "deploy"]);
    }

    #[test]
    fn composing_keeps_the_prompt_after_the_instructions() {
        let skill = skill("review", "review a diff");
        assert_eq!(
            compose_prompt(&skill, "  focus on tests  "),
            "<skill name=\"review\">\nreview body\n</skill>\n\nfocus on tests"
        );
        assert_eq!(
            compose_prompt(&skill, "   "),
            "<skill name=\"review\">\nreview body\n</skill>"
        );
    }

    #[test]
    fn discovery_reads_only_directories_with_a_skill_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        write_skill(&root, "review", "Review body.");
        write_skill(&root, "explain", "---\nname: explain\n---\nExplain body.");
        // A flat markdown file is not a protocol skill.
        std::fs::write(root.join("legacy.md"), "Legacy body.").unwrap();
        // A directory without SKILL.md is a note folder, not a skill.
        std::fs::create_dir_all(root.join("notes")).unwrap();
        // Hidden directories never load.
        write_skill(&root, ".hidden", "Hidden body.");

        let skills = discover(&root);
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "explain");
        assert_eq!(skills[1].name, "review");
    }

    #[test]
    fn a_project_skill_shadows_the_global_one() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project/.agents/skills");
        let global = dir.path().join("home/.agents/skills");
        write_skill(&project, "review", "project body");
        write_skill(&global, "review", "global body");
        write_skill(&global, "explain", "global only");

        let skills = load(&[project, global]);
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "explain");
        assert_eq!(skills[1].body, "project body");
    }

    #[test]
    fn created_skills_are_directories_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let first = create(&root, "Review Diff!").unwrap();
        let second = create(&root, "review diff").unwrap();
        assert!(first.ends_with("review-diff/SKILL.md"));
        assert!(second.ends_with("review-diff-2/SKILL.md"));
        let body = std::fs::read_to_string(second).unwrap();
        assert!(body.contains("name: review-diff-2\n"));
        assert!(body.contains("description: "));
    }

    #[test]
    fn saving_renames_the_directory_and_keeps_extra_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let path = create(&root, "review").unwrap();
        std::fs::write(
            &path,
            "---\nname: review\ndescription: old\nlicense: MIT\n---\n\nOld body.\n",
        )
        .unwrap();
        let skill = parse(
            &std::fs::read_to_string(&path).unwrap(),
            "review".into(),
            path,
        );
        let saved = save(&skill, "Code Review", "new description", "New body.").unwrap();
        assert!(saved.ends_with("code-review/SKILL.md"));
        assert!(!root.join("review").exists());
        assert_eq!(
            std::fs::read_to_string(&saved).unwrap(),
            "---\nname: code-review\ndescription: new description\nlicense: MIT\n---\n\nNew body.\n"
        );
    }

    #[test]
    fn saving_refuses_to_replace_a_different_skill() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let review = create(&root, "review").unwrap();
        create(&root, "deploy").unwrap();
        let skill = parse(
            &std::fs::read_to_string(&review).unwrap(),
            "review".into(),
            review,
        );
        assert!(save(&skill, "deploy", "d", "b").is_err());
    }

    #[test]
    fn imports_claude_skills_commands_and_codex_prompts() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write_skill(
            &home.join(".claude/skills"),
            "review",
            "---\nname: review\ndescription: Review a diff\n---\nReview body.",
        );
        let script = home.join(".claude/skills/review/scripts/check.sh");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "echo hi\n").unwrap();
        let commands = home.join(".claude/commands");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::write(
            commands.join("deploy.md"),
            "---\ndescription: Deploy the app\n---\nDeploy $ARGUMENTS.",
        )
        .unwrap();
        let prompts = home.join(".codex/prompts");
        std::fs::create_dir_all(&prompts).unwrap();
        std::fs::write(prompts.join("explain.md"), "Explain the change.").unwrap();

        let target = dir.path().join("target");
        let report = import_external(&target, None, Some(&home));
        assert_eq!(report.imported, 3, "{report:?}");
        assert_eq!(report.skipped, 0);
        assert!(report.failed.is_empty());
        assert!(target.join("review/scripts/check.sh").is_file());
        let deploy = std::fs::read_to_string(target.join("deploy/SKILL.md")).unwrap();
        assert!(deploy.contains("name: deploy\n"));
        assert!(deploy.contains("description: Deploy the app\n"));
        assert!(deploy.contains("Deploy $ARGUMENTS."));
        let explain = std::fs::read_to_string(target.join("explain/SKILL.md")).unwrap();
        assert!(explain.contains("name: explain\n"));
    }

    #[test]
    fn imports_never_overwrite_an_existing_skill() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write_skill(
            &home.join(".claude/skills"),
            "review",
            "---\nname: review\ndescription: upstream\n---\nUpstream.",
        );
        let target = dir.path().join("target");
        write_skill(
            &target,
            "review",
            "---\nname: review\ndescription: local\n---\nLocal.",
        );
        let report = import_external(&target, None, Some(&home));
        assert_eq!(report.imported, 0);
        assert_eq!(report.skipped, 1);
        assert!(
            std::fs::read_to_string(target.join("review/SKILL.md"))
                .unwrap()
                .contains("Local.")
        );
    }

    #[test]
    fn slugs_keep_letters_and_digits_and_drop_the_rest() {
        assert_eq!(slugify("Review Diff!"), "review-diff");
        assert_eq!(slugify("  ---  "), "skill");
        assert_eq!(slugify("Café Notes"), "café-notes");
        assert_eq!(slugify("a__b"), "a-b");
    }

    #[test]
    fn roots_put_the_project_before_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("checkout");
        let home = dir.path().join("home/.agents/skills");
        assert_eq!(
            roots(Some(&project), Some(home.clone())),
            vec![project.join(".agents/skills"), home]
        );
        assert!(roots(None, None).is_empty());
        assert_eq!(
            roots(Some(Path::new("")), None),
            Vec::<PathBuf>::new(),
            "an empty workspace root is not a directory named .agents"
        );
    }

    #[test]
    fn a_missing_directory_is_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        assert!(discover(&dir.path().join("absent")).is_empty());
    }

    #[test]
    fn a_reread_returns_what_the_file_says_now() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        write_skill(&root, "review", "First body.");
        let loaded = discover(&root).remove(0);
        assert_eq!(loaded.body, "First body.");

        write_skill(
            &root,
            "review",
            "---\nname: review\ndescription: Rewritten\n---\nSecond body.",
        );
        let fresh = reread(&loaded).unwrap();
        assert_eq!(fresh.name, "review");
        assert_eq!(fresh.description, "Rewritten");
        assert_eq!(fresh.body, "Second body.");
        assert_eq!(fresh.path, loaded.path);
        assert_eq!(loaded.body, "First body.", "the loaded skill is untouched");
    }

    #[test]
    fn a_reread_of_a_file_that_is_gone_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        write_skill(&root, "review", "Review body.");
        let loaded = discover(&root).remove(0);
        std::fs::remove_dir_all(root.join("review")).unwrap();
        assert!(reread(&loaded).is_none());
    }

    #[test]
    fn changes_name_what_a_rescan_found() {
        let previous = vec![skill("explain", "Explain code"), skill("review", "Review")];
        let current = vec![
            skill("explain", "Explain code"),
            Skill {
                body: "review body, revised".into(),
                ..skill("review", "Review")
            },
            skill("audit", "Audit deps"),
        ];
        let changes = Changes::between(&previous, &current);
        assert_eq!(changes.added, vec!["audit".to_string()]);
        assert_eq!(changes.edited, vec!["review".to_string()]);
        assert!(changes.removed.is_empty());
        assert_eq!(changes.describe(), "Skills reloaded · 1 added · 1 edited");
    }

    #[test]
    fn a_description_only_edit_counts_as_edited() {
        let previous = vec![skill("review", "Review")];
        let current = vec![skill("review", "Review a diff")];
        assert_eq!(Changes::between(&previous, &current).edited, ["review"]);
    }

    #[test]
    fn a_rename_reads_as_one_addition_and_one_removal() {
        let changes = Changes::between(&[skill("review", "Review")], &[skill("audit", "Review")]);
        assert_eq!(changes.added, ["audit"]);
        assert_eq!(changes.removed, ["review"]);
        assert_eq!(changes.describe(), "Skills reloaded · 1 added · 1 removed");
    }

    #[test]
    fn an_unchanged_rescan_says_so() {
        let skills = vec![skill("review", "Review")];
        let changes = Changes::between(&skills, &skills);
        assert!(changes.is_empty());
        assert_eq!(changes.describe(), "Skills reloaded · no changes");
    }
}
