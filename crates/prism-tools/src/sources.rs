use crate::catalogue::BUNDLED_RELEASE;
use prism_core::package::{PackageAge, age_of_package_format};
use prism_core::tool::RETIRED_BUILTIN_NAMESPACE;
use serde::{Deserialize, Serialize};

pub const DEFAULT_SOURCE: &str = "bitmvk/prism-tools";

pub const BUILTIN_NAMESPACE: &str = "bitmvk";

pub const INDEX_FORMAT: u32 = 1;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

const INDEX_ASSET_NAME: &str = "tools.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    GitHub {
        owner: String,
        repo: String,
    },
    GitLab {
        project: String,
    },
    Gitea {
        host: String,
        owner: String,
        repo: String,
    },
    Index {
        url: String,
    },
}

impl Address {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Type an address, like owner/repo".into());
        }
        if text.starts_with("http://") {
            return Err("Only https addresses are allowed".into());
        }
        if text.ends_with(".json") {
            return match text.strip_prefix("https://") {
                Some(rest) if rest.contains('/') && !rest.starts_with('/') => Ok(Self::Index {
                    url: text.to_string(),
                }),
                _ => Err("A tools.json address must start with https://".into()),
            };
        }
        let rest = text.strip_prefix("https://").unwrap_or(text);
        let rest = rest.trim_end_matches('/');
        let rest = rest.strip_suffix(".git").unwrap_or(rest);
        let parts: Vec<&str> = rest.split('/').collect();
        let bad = || format!("`{text}` isn't owner/repo, a forge address or a tools.json URL");
        if parts.iter().any(|p| !is_name(p)) {
            return Err(bad());
        }
        let host = parts[0].to_ascii_lowercase();
        match parts.as_slice() {
            [owner, repo] if !owner.contains('.') => Ok(Self::GitHub {
                owner: owner.to_string(),
                repo: repo.to_string(),
            }),
            [_, owner, repo] if host == "github.com" => Ok(Self::GitHub {
                owner: owner.to_string(),
                repo: repo.to_string(),
            }),
            [_, path @ ..] if host == "gitlab.com" && path.len() >= 2 => Ok(Self::GitLab {
                project: path.join("/"),
            }),
            [_, owner, repo] if host.contains('.') => Ok(Self::Gitea {
                host,
                owner: owner.to_string(),
                repo: repo.to_string(),
            }),
            _ => Err(bad()),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::GitHub { owner, repo } => format!("{owner}/{repo}"),
            Self::GitLab { project } => format!("gitlab.com/{project}"),
            Self::Gitea { host, owner, repo } => format!("{host}/{owner}/{repo}"),
            Self::Index { url } => url.clone(),
        }
    }

    pub fn is_default(&self) -> bool {
        self.text().eq_ignore_ascii_case(DEFAULT_SOURCE)
    }

    pub fn releases_url(&self) -> Option<String> {
        match self {
            Self::GitHub { owner, repo } => Some(format!(
                "https://api.github.com/repos/{owner}/{repo}/releases?per_page=1"
            )),
            Self::GitLab { project } => Some(format!(
                "https://gitlab.com/api/v4/projects/{}/releases?per_page=1",
                project.replace('/', "%2F")
            )),
            Self::Gitea { host, owner, repo } => Some(format!(
                "https://{host}/api/v1/repos/{owner}/{repo}/releases?limit=1"
            )),
            Self::Index { .. } => None,
        }
    }

    pub fn index_url(&self, releases: Option<&[u8]>) -> Result<String, String> {
        if let Self::Index { url } = self {
            return Ok(url.clone());
        }
        let json: serde_json::Value = serde_json::from_slice(releases.unwrap_or_default())
            .map_err(|e| format!("the releases list can't be read: {e}"))?;
        let release =
            (json.as_array().and_then(|a| a.first())).ok_or("the source has no releases")?;
        let named = |a: &&serde_json::Value| a["name"] == INDEX_ASSET_NAME;
        let url = match self {
            Self::GitLab { .. } => (release["assets"]["links"].as_array())
                .and_then(|l| l.iter().find(named))
                .and_then(|a| a["direct_asset_url"].as_str().or(a["url"].as_str())),
            _ => (release["assets"].as_array())
                .and_then(|l| l.iter().find(named))
                .and_then(|a| a["browser_download_url"].as_str()),
        };
        match url {
            Some(u) if u.starts_with("https://") => Ok(u.to_string()),
            Some(_) => Err("the index isn't served over https".into()),
            None => Err("the newest release has no tools.json".into()),
        }
    }
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Index {
    pub format: u32,
    pub name: String,
    pub namespace: String,
    pub tools: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub rev: u32,
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    pub zip: String,
    pub sha256: String,
    pub bytes: u64,
    #[serde(default)]
    pub requires: Requires,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub released: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Requires {
    #[serde(default)]
    pub package: Option<u32>,
    #[serde(default)]
    pub app: Option<String>,
}

impl Index {
    pub fn parse(json: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Raw {
            format: u32,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            namespace: Option<String>,
            #[serde(default)]
            tools: Vec<serde_json::Value>,
        }
        let raw: Raw =
            serde_json::from_slice(json).map_err(|e| format!("tools.json can't be read: {e}"))?;
        let namespace = raw.namespace.unwrap_or_default();
        let name = raw.name.unwrap_or_default();
        if raw.format != INDEX_FORMAT {
            return Ok(Self {
                format: raw.format,
                name,
                namespace,
                tools: Vec::new(),
            });
        }
        if !is_namespace(&namespace) {
            return Err(format!("tools.json has an invalid namespace `{namespace}`"));
        }
        let prefix = format!("{namespace}.");
        let tools = (raw.tools.into_iter())
            .filter_map(|v| serde_json::from_value::<Entry>(v).ok())
            .filter(|e| {
                e.id.strip_prefix(&prefix)
                    .is_some_and(|rest| !rest.is_empty())
                    && is_name(&e.id)
                    && e.zip.starts_with("https://")
                    && is_sha256(&e.sha256)
            })
            .collect();
        Ok(Self {
            format: raw.format,
            name,
            namespace,
            tools,
        })
    }

    pub fn readable(&self) -> bool {
        self.format == INDEX_FORMAT
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.tools.iter().find(|e| e.id == id)
    }
}

impl Entry {
    pub fn runs_here(&self) -> bool {
        self.unfit().is_none()
    }

    pub fn unfit(&self) -> Option<PackageAge> {
        let app_fits =
            (self.requires.app.as_deref()).is_none_or(|v| version_at_least(APP_VERSION, v));
        age_of_package_format(self.requires.package.map(i64::from))
            .or((!app_fits).then_some(PackageAge::NeedsNewerApp))
    }
}

pub fn is_namespace(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn released_after_the_bundled_tools(release: &str) -> bool {
    version_at_least(release, BUNDLED_RELEASE) && !version_at_least(BUNDLED_RELEASE, release)
}

pub fn version_at_least(have: &str, want: &str) -> bool {
    fn parts(v: &str) -> Option<Vec<u64>> {
        let core = v.trim().split(['+', '-']).next()?;
        core.split('.').map(|p| p.parse().ok()).collect()
    }
    match (parts(have), parts(want)) {
        (Some(mut h), Some(mut w)) => {
            let n = h.len().max(w.len());
            h.resize(n, 0);
            w.resize(n, 0);
            h >= w
        }
        _ => false,
    }
}

pub fn namespace_conflict(
    namespace: &str,
    is_default_source: bool,
    taken: &[&str],
) -> Option<String> {
    if namespace == BUILTIN_NAMESPACE && !is_default_source {
        return Some("Only Prism's own source may publish built-in tools".into());
    }
    if namespace == RETIRED_BUILTIN_NAMESPACE {
        return Some("These are old copies of Prism's built-in tools".into());
    }
    taken
        .contains(&namespace)
        .then(|| format!("Another source already publishes the `{namespace}` tools"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core::package::PACKAGE_FORMAT;

    fn addr(s: &str) -> Address {
        Address::parse(s).unwrap()
    }

    #[test]
    fn github_addresses_ask_for_the_newest_release_prereleases_included() {
        for s in [
            "bitmvk/prism-tools",
            "github.com/bitmvk/prism-tools",
            "https://github.com/bitmvk/prism-tools/",
            "bitmvk/prism-tools.git",
        ] {
            let a = addr(s);
            assert_eq!(a.text(), "bitmvk/prism-tools", "{s}");
            assert!(a.is_default());
            assert_eq!(
                a.releases_url().unwrap(),
                "https://api.github.com/repos/bitmvk/prism-tools/releases?per_page=1"
            );
        }
    }

    #[test]
    fn gitlab_codeberg_and_index_addresses_build_their_urls() {
        let g = addr("gitlab.com/group/sub/tools");
        assert_eq!(g.text(), "gitlab.com/group/sub/tools");
        assert_eq!(
            g.releases_url().unwrap(),
            "https://gitlab.com/api/v4/projects/group%2Fsub%2Ftools/releases?per_page=1"
        );
        let c = addr("https://Codeberg.org/ann/looks");
        assert_eq!(c.text(), "codeberg.org/ann/looks");
        assert_eq!(
            c.releases_url().unwrap(),
            "https://codeberg.org/api/v1/repos/ann/looks/releases?limit=1"
        );
        let f = addr("git.example.net/ann/looks");
        assert!(matches!(f, Address::Gitea { .. }));
        let i = addr("https://example.net/prism/tools.json");
        assert_eq!(i.releases_url(), None);
        assert_eq!(
            i.index_url(None).unwrap(),
            "https://example.net/prism/tools.json"
        );
        assert!(!i.is_default());
    }

    #[test]
    fn bad_addresses_are_refused() {
        for s in [
            "",
            "http://example.net/tools.json",
            "https://tools.json",
            "prism",
            "a/../b",
            "a b/c",
            "a/b/c",
        ] {
            assert!(Address::parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn the_index_url_is_the_newest_releases_tools_json_asset() {
        let gh = br#"[{"tag_name":"v1","assets":[
            {"name":"a.zip","browser_download_url":"https://x/a.zip"},
            {"name":"tools.json","browser_download_url":"https://x/tools.json"}]}]"#;
        assert_eq!(
            addr("a/b").index_url(Some(gh)).unwrap(),
            "https://x/tools.json"
        );
        assert_eq!(
            addr("codeberg.org/a/b").index_url(Some(gh)).unwrap(),
            "https://x/tools.json"
        );
        let gl = br#"[{"assets":{"links":[{"name":"tools.json","url":"https://x/l","direct_asset_url":"https://x/d"}]}}]"#;
        assert_eq!(
            addr("gitlab.com/a/b").index_url(Some(gl)).unwrap(),
            "https://x/d"
        );
        assert!(
            addr("a/b")
                .index_url(Some(b"[]"))
                .unwrap_err()
                .contains("no releases")
        );
        assert!(
            addr("a/b")
                .index_url(Some(br#"[{"assets":[]}]"#))
                .unwrap_err()
                .contains("no tools.json")
        );
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn entry_json(id: &str, requires: &str) -> String {
        format!(
            r#"{{"id":"{id}","rev":7,"name":"Grain","category":"effects","zip":"https://x/{id}.zip",
               "sha256":"{SHA}","bytes":18234,"requires":{requires},"notes":"Finer."}}"#
        )
    }

    #[test]
    fn an_index_keeps_entries_in_its_namespace() {
        let req = &format!(r#"{{"package":{PACKAGE_FORMAT},"luau":null,"app":"0.10.0"}}"#);
        let json = format!(
            r#"{{"format":1,"name":"Prism Tools","namespace":"bitmvk","tools":[{},{},{},{}]}}"#,
            entry_json("bitmvk.grain", req),
            entry_json("other.grain", req),
            entry_json("bitmvk.", req),
            entry_json("bitmvk.a/b", req),
        );
        let ix = Index::parse(json.as_bytes()).unwrap();
        assert!(ix.readable());
        assert_eq!(ix.name, "Prism Tools");
        assert_eq!(ix.tools.len(), 1);
        let e = ix.entry("bitmvk.grain").unwrap();
        assert_eq!(
            (e.rev, e.bytes, e.notes.as_deref()),
            (7, 18234, Some("Finer."))
        );
        assert_eq!(e.requires.app.as_deref(), Some("0.10.0"));
        assert!(e.runs_here());
    }

    #[test]
    fn entries_this_app_cant_run_are_kept_but_marked() {
        let parse = |req: &str| {
            let json = format!(
                r#"{{"format":1,"name":"N","namespace":"ann","tools":[{}]}}"#,
                entry_json("ann.x", req)
            );
            Index::parse(json.as_bytes()).unwrap().tools[0].runs_here()
        };
        assert!(parse(&format!(r#"{{"package":{PACKAGE_FORMAT}}}"#)));
        assert!(
            !parse(&format!(r#"{{"package":{}}}"#, PACKAGE_FORMAT - 1)),
            "every older format is too old"
        );
        assert!(!parse(r#"{"package":2}"#));
        assert!(!parse(&format!(r#"{{"package":{}}}"#, PACKAGE_FORMAT + 1)));
        assert!(
            parse(&format!(r#"{{"package":{PACKAGE_FORMAT},"luau":1}}"#)),
            "an index from before the Luau API number left still reads"
        );
        assert!(!parse(&format!(
            r#"{{"package":{PACKAGE_FORMAT},"app":"999.0.0"}}"#
        )));
    }

    #[test]
    fn an_entry_that_states_no_package_format_is_kept_as_made_for_an_older_prism() {
        for entry in [
            entry_json("ann.x", "{}"),
            entry_json("ann.x", r#"{"app":"0.10.0"}"#)
                .replace(r#","requires":{"app":"0.10.0"}"#, ""),
        ] {
            let json = format!(r#"{{"format":1,"name":"N","namespace":"ann","tools":[{entry}]}}"#);
            let tools = Index::parse(json.as_bytes()).unwrap().tools;
            assert_eq!(tools.len(), 1, "the entry is listed: {entry}");
            assert_eq!(
                tools[0].unfit(),
                Some(PackageAge::MadeForOlderApp),
                "{entry}"
            );
        }
    }

    #[test]
    fn an_index_of_another_format_lists_nothing() {
        let ix =
            Index::parse(br#"{"format":2,"name":"Future","namespace":"ann","tools":[{"x":1}]}"#)
                .unwrap();
        assert!(!ix.readable());
        assert!(ix.tools.is_empty());
        assert_eq!(ix.name, "Future");
        assert!(
            Index::parse(br#"{"format":1,"name":"N","namespace":"Bad.NS","tools":[]}"#).is_err()
        );
        assert!(Index::parse(b"not json").is_err());
    }

    #[test]
    fn versions_compare_by_number_ignoring_build_tags() {
        assert!(version_at_least("0.10.143+modnet", "0.10.143"));
        assert!(version_at_least("0.10.143", "0.10.99"));
        assert!(!version_at_least("0.10.143", "0.10.150"));
        assert!(!version_at_least("0.10.143", "1"));
        assert!(version_at_least("1.0", "0.99.999"));
        assert!(!version_at_least("0.10.143", "soon"));
    }

    #[test]
    fn namespaces_are_never_shared_and_builtin_is_the_defaults() {
        assert!(namespace_conflict("bitmvk", true, &[]).is_none());
        assert!(namespace_conflict("bitmvk", false, &[]).is_some());
        assert!(namespace_conflict(RETIRED_BUILTIN_NAMESPACE, false, &[]).is_some());
        assert!(namespace_conflict("ann", false, &["bitmvk", "ann"]).is_some());
        assert!(namespace_conflict("bob", false, &["bitmvk", "ann"]).is_none());
    }
}
