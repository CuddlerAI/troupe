use crate::skill_pack;
use anyhow::{Context, Result, anyhow, ensure};
use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use tokio::process::Command;
use troupe_contract::{
    config::OrgSource,
    domain::{OrgDoc, PortableRole, PortableTeamRole, PortableTeamTemplate},
};

const FILE_LIMIT: usize = 256 * 1024;
const REGISTRY_LIMIT: usize = 2 * 1024 * 1024;
const VIEW_LIMIT: usize = crate::protocol::MAX_MESSAGE / 2;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    pub org_name: String,
    pub description: Option<String>,
    pub teams: Vec<PortableTeamTemplate>,
    pub docs: Vec<OrgDoc>,
}

pub trait OrgProvider {
    async fn fetch(&self, repo: &Path) -> Result<String>;
    async fn revision(&self, repo: &Path, commit: &str) -> Result<Revision>;
    async fn keep(&self, repo: &Path, commit: &str) -> Result<()>;
}

struct GitOrgProvider<'a> {
    url: &'a str,
    branch: Option<&'a str>,
}

pub fn provider(source: &OrgSource) -> Result<impl OrgProvider + '_> {
    let OrgSource::Git { url, branch } = source;
    validate_url(url)?;
    if let Some(branch) = branch {
        ensure!(
            !branch.is_empty()
                && !branch.starts_with('-')
                && branch != "HEAD"
                && !branch.ends_with('.')
                && !branch.contains("..")
                && !branch.contains("@{")
                && branch
                    .split('/')
                    .all(|s| !s.is_empty() && !s.starts_with('.') && !s.ends_with(".lock"))
                && !branch
                    .chars()
                    .any(|c| c.is_control() || " ~^:?*[\\".contains(c)),
            "Invalid organization repository Git branch name"
        );
    }
    Ok(GitOrgProvider {
        url,
        branch: branch.as_deref(),
    })
}

fn validate_url(url: &str) -> Result<()> {
    ensure!(
        !url.is_empty()
            && !url.starts_with('-')
            && !url.chars().any(|c| c.is_whitespace() || c.is_control()),
        "Invalid organization repository Git URL"
    );
    let uri = url
        .split_once(':')
        .and_then(|(scheme, rest)| Some((scheme, rest.strip_prefix("//")?)));
    let credentials = match uri {
        Some((scheme, rest)) => {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            authority.rsplit_once('@').is_some_and(|(user, _)| {
                scheme.eq_ignore_ascii_case("http")
                    || scheme.eq_ignore_ascii_case("https")
                    || user.contains(':')
            })
        }
        _ => url
            .split('/')
            .next()
            .and_then(|segment| segment.split_once('@'))
            .is_some_and(|(user, _)| user.contains(':')),
    };
    ensure!(!credentials, "Git URL cannot contain embedded credentials");
    Ok(())
}

fn git(repo: &Path) -> Command {
    let mut command = skill_pack::git(repo);
    command.args(["-c", "core.hooksPath=/dev/null", "--no-replace-objects"]);
    command
}

async fn command(cmd: &mut Command, message: &'static str) -> Result<Vec<u8>> {
    skill_pack::run(cmd, None)
        .await
        .map_err(|_| anyhow!(message))
}

impl OrgProvider for GitOrgProvider<'_> {
    async fn fetch(&self, repo: &Path) -> Result<String> {
        let branch = self
            .branch
            .map_or_else(|| "HEAD".to_owned(), |b| format!("refs/heads/{b}"));
        if !repo.join("HEAD").is_file() {
            let refs = command(
                git(repo).args(["ls-remote", "--exit-code", "--", self.url, &branch]),
                "Cannot read organization repository branch. Check network, branch and access.",
            )
            .await?;
            let head = std::str::from_utf8(&refs)?
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(_, name)| *name == branch)
                .map(|(oid, _)| oid)
                .context("Organization repository branch not found")?;
            ensure!(skill_pack::valid_commit(head), "Invalid remote commit ID");
            let format = if head.len() == 64 {
                "--object-format=sha256"
            } else {
                "--object-format=sha1"
            };
            command(
                git(repo)
                    .args(["init", "--bare", "--template=", "-q", format])
                    .arg(repo),
                "Cannot initialize organization repository mirror",
            )
            .await?;
        }
        command(
            git(repo).args(["fetch", "-q", "--no-tags", "--", self.url, &branch]),
            "Cannot fetch organization repository. Check network, branch and access.",
        )
        .await?;
        let head = command(
            git(repo).args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]),
            "Cannot read latest organization repository commit",
        )
        .await?;
        let head = std::str::from_utf8(&head)?.trim();
        ensure!(skill_pack::valid_commit(head), "Invalid remote commit ID");
        command(
            git(repo).args(["update-ref", "refs/troupe/fetched", head]),
            "Cannot save latest organization repository commit",
        )
        .await?;
        Ok(head.to_owned())
    }

    async fn revision(&self, repo: &Path, commit: &str) -> Result<Revision> {
        ensure!(
            skill_pack::valid_commit(commit),
            "Invalid organization repository commit ID"
        );
        let object_type = || {
            let mut cmd = git(repo);
            cmd.args(["cat-file", "-t", commit]);
            cmd
        };
        if command(&mut object_type(), "Commit missing from local mirror")
            .await
            .is_err()
        {
            command(
                git(repo).args(["fetch", "-q", "--no-tags", "--", self.url, commit]),
                "Commit not found in organization repository",
            )
            .await?;
        }
        ensure!(
            command(
                &mut object_type(),
                "Commit not found in organization repository"
            )
            .await?
                == b"commit\n",
            "Expected a Git commit"
        );
        scan(repo, commit).await
    }

    async fn keep(&self, repo: &Path, commit: &str) -> Result<()> {
        ensure!(
            skill_pack::valid_commit(commit),
            "Invalid organization repository commit ID"
        );
        command(
            git(repo).args(["update-ref", "refs/troupe/locked", commit]),
            "Cannot save pinned organization repository commit",
        )
        .await?;
        Ok(())
    }
}

fn valid_slug(slug: &str) -> bool {
    (1..=64).contains(&slug.len())
        && slug.as_bytes()[0] != b'-'
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    org_name: String,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamFile {
    schema_version: u32,
    slug: String,
    name: String,
    description: Option<String>,
    roles: Vec<PortableTeamRole>,
    #[serde(default)]
    docs: Vec<String>,
}

fn parse<T: DeserializeOwned>(text: &str, message: &'static str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| anyhow!(message))
}

fn front_matter(text: &str) -> Result<(&str, &str)> {
    let rest = text
        .strip_prefix("---\n")
        .context("Missing JSON header in Markdown")?;
    if let Some(parts) = rest.split_once("\n---\n") {
        return Ok(parts);
    }
    Ok((
        rest.strip_suffix("\n---")
            .context("Unclosed Markdown JSON header")?,
        "",
    ))
}

fn role(slug: &str, text: &str) -> Result<PortableRole> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Header {
        slug: String,
        name: String,
        #[serde(default = "writes_code_default")]
        writes_code: bool,
    }
    fn writes_code_default() -> bool {
        true
    }
    let (head, body) = front_matter(text)?;
    let header: Header = parse(head, "Invalid Role JSON header")?;
    ensure!(
        header.slug == slug && !header.name.trim().is_empty(),
        "Invalid Role name or slug"
    );
    Ok(PortableRole {
        slug: header.slug,
        name: header.name,
        writes_code: header.writes_code,
        instructions: body.to_owned(),
    })
}

fn doc(slug: &str, text: &str) -> Result<OrgDoc> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Header {
        title: Option<String>,
    }
    let (title, content) = if text
        .strip_prefix("---\n")
        .is_some_and(|rest| rest.trim_start().starts_with('{'))
    {
        let (head, content) = front_matter(text)?;
        (
            parse::<Header>(head, "Invalid document JSON header")?.title,
            content,
        )
    } else {
        (None, text)
    };
    let title = title
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| {
            let mut markdown = Parser::new(content);
            if markdown.any(|event| {
                matches!(
                    event,
                    Event::Start(Tag::Heading {
                        level: HeadingLevel::H1,
                        ..
                    })
                )
            }) {
                let heading: String = markdown
                    .take_while(|event| !matches!(event, Event::End(TagEnd::Heading(_))))
                    .filter_map(|event| match event {
                        Event::Text(text) | Event::Code(text) => Some(text.into_string()),
                        _ => None,
                    })
                    .collect();
                if !heading.trim().is_empty() {
                    return heading;
                }
            }
            slug.to_owned()
        });
    Ok(OrgDoc {
        slug: slug.to_owned(),
        title,
        content: content.to_owned(),
    })
}

impl TeamFile {
    fn resolve(
        self,
        roles: &BTreeMap<String, PortableRole>,
        docs: &BTreeMap<String, OrgDoc>,
        inline_bytes: &mut usize,
    ) -> Result<PortableTeamTemplate> {
        ensure!(
            self.schema_version == 1 && !self.name.trim().is_empty(),
            "Invalid Team schemaVersion or name"
        );
        ensure!(
            self.docs
                .iter()
                .all(|slug| valid_slug(slug) && docs.contains_key(slug)),
            "Team references a missing document"
        );
        let mut role_definitions = Vec::new();
        let mut seen = BTreeSet::new();
        for member in &self.roles {
            ensure!(
                (1..=5).contains(&member.model_preferences.len()),
                "Each Team member requires 1 to 5 modelPreferences"
            );
            for skill in &member.skills {
                validate_url(&skill.source_url)?;
                let portable_url = if let Some((scheme, _)) = skill.source_url.split_once("://") {
                    matches!(
                        scheme.to_ascii_lowercase().as_str(),
                        "http" | "https" | "ssh" | "git"
                    )
                } else {
                    skill
                        .source_url
                        .split_once(':')
                        .is_some_and(|(host, path)| {
                            !host.is_empty()
                                && !host.contains(['/', '\\'])
                                && !(host.len() == 1 && path.starts_with(['/', '\\']))
                                && !path.is_empty()
                        })
                };
                ensure!(
                    portable_url
                        && skill_pack::valid_name(&skill.skill)
                        && skill
                            .locked_commit
                            .as_deref()
                            .is_none_or(skill_pack::valid_commit),
                    "Invalid Team Git Skill reference"
                );
            }
            let role = roles
                .get(&member.role_slug)
                .context("Team references a missing Role")?;
            ensure!(
                seen.insert(&member.role_slug),
                "Duplicate Team member roleSlug"
            );
            *inline_bytes += role.instructions.len() + role.name.len() + role.slug.len();
            ensure!(
                *inline_bytes <= VIEW_LIMIT,
                "Inline Role exceeds organization repository snapshot limit"
            );
            role_definitions.push(role.clone());
        }
        Ok(PortableTeamTemplate {
            schema_version: self.schema_version,
            slug: self.slug,
            name: self.name,
            description: self.description,
            roles: self.roles,
            docs: self.docs,
            role_definitions,
        })
    }
}

async fn scan(repo: &Path, commit: &str) -> Result<Revision> {
    let listing = command(
        git(repo).args([
            "ls-tree",
            "-rlz",
            "--full-tree",
            commit,
            "--",
            "troupe-org.json",
            "roles",
            "teams",
            "docs",
        ]),
        "Cannot read organization repository Git tree",
    )
    .await?;
    let mut manifest: Option<Manifest> = None;
    let mut roles = BTreeMap::new();
    let mut teams = Vec::new();
    let mut docs = BTreeMap::new();
    let mut total = 0;
    for item in listing.split(|&b| b == 0).filter(|item| !item.is_empty()) {
        let (fields, path) = std::str::from_utf8(item)?
            .split_once('\t')
            .context("Invalid Git tree entry")?;
        let mut fields = fields.split_ascii_whitespace();
        if !matches!(fields.next(), Some("100644" | "100755")) || fields.next() != Some("blob") {
            continue;
        }
        let object = fields.next().context("Invalid Git object")?;
        let (kind, slug) = match path.split_once('/') {
            None if path == "troupe-org.json" => ("manifest", ""),
            Some((kind, name)) => {
                let ext = match kind {
                    "roles" | "docs" => ".md",
                    "teams" => ".json",
                    _ => continue,
                };
                let Some(slug) = name.strip_suffix(ext) else {
                    continue;
                };
                ensure!(
                    valid_slug(slug),
                    "Invalid organization repository file slug"
                );
                (kind, slug)
            }
            _ => continue,
        };
        let size: usize = fields.next().context("Invalid Git object size")?.parse()?;
        ensure!(
            size <= FILE_LIMIT,
            "Organization repository file exceeds 256 KiB"
        );
        total += size;
        ensure!(
            total <= REGISTRY_LIMIT,
            "Organization repository content exceeds 2 MiB"
        );
        let bytes = command(
            git(repo).args(["cat-file", "blob", object]),
            "Cannot read organization repository Git object",
        )
        .await?;
        let text =
            std::str::from_utf8(&bytes).context("Organization repository files must use UTF-8")?;
        match kind {
            "manifest" => {
                let entry: Manifest = parse(text, "Invalid troupe-org.json format")?;
                ensure!(
                    entry.schema_version == 1,
                    "troupe-org.json schemaVersion must be 1"
                );
                ensure!(
                    !entry.org_name.trim().is_empty(),
                    "troupe-org.json orgName cannot be empty"
                );
                manifest = Some(entry);
            }
            "roles" => {
                let role = role(slug, &text.replace("\r\n", "\n"))?;
                roles.insert(slug.to_owned(), role);
            }
            "teams" => {
                let team: TeamFile = parse(text, "Invalid Team JSON format")?;
                ensure!(team.slug == slug, "Team slug does not match filename");
                teams.push(team);
            }
            "docs" => {
                docs.insert(slug.to_owned(), doc(slug, &text.replace("\r\n", "\n"))?);
            }
            _ => unreachable!(),
        }
    }
    let manifest = manifest.context("Missing troupe-org.json in organization repository")?;
    let mut inline_bytes = 0;
    let teams = teams
        .into_iter()
        .map(|team| team.resolve(&roles, &docs, &mut inline_bytes))
        .collect::<Result<_>>()?;
    let revision = Revision {
        org_name: manifest.org_name,
        description: manifest.description,
        docs: docs.into_values().collect(),
        teams,
    };
    ensure!(
        serde_json::to_vec(&revision)?.len() <= VIEW_LIMIT,
        "Expanded organization repository snapshot exceeds size limit"
    );
    Ok(revision)
}
