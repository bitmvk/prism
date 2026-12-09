//! Tool sources: where downloadable tool packages come from.
//!
//! A source publishes a `tools.json` index ([`Index`]) and one zip per tool, usually as
//! release assets. The user names a source by an address ([`Address`]): `owner/repo` (GitHub),
//! `gitlab.com/owner/repo`, a Codeberg, Forgejo or Gitea `host/owner/repo`, or the full
//! `https://…/tools.json` URL. A forge address takes two fetches: its releases API
//! ([`Address::releases_url`]), whose newest release names the index's URL
//! ([`Address::index_url`]), then the index itself. Nothing here touches the network: the
//! app fetches, and this module builds the URLs and reads the answers.
//!
//! The default source, [`DEFAULT_SOURCE`], publishes the built-in tools; only it may use the
//! `builtin` namespace ([`BUILTIN_NAMESPACE`]).

use prism_core::package::{LUAU_API, PACKAGE_VERSION};
use serde::{Deserialize, Serialize};

/// The default source: Prism's own releases, which carry the built-in tools.
pub const DEFAULT_SOURCE: &str = "bitmvk/prism";

/// The namespace of the built-in tools, which only [`DEFAULT_SOURCE`] may publish.
pub const BUILTIN_NAMESPACE: &str = "builtin";

/// The `tools.json` format this build reads.
pub const INDEX_FORMAT: u32 = 1;

/// This app's version, which an entry's `requires.app` is compared with.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The index's file name among a release's assets.
const INDEX_ASSET: &str = "tools.json";

/// Where a source's index is, as the user typed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// `owner/repo` or `github.com/owner/repo`: the newest GitHub release, prereleases
    /// included.
    GitHub { owner: String, repo: String },
    /// `gitlab.com/group/…/repo`: the newest GitLab release. `project` is the path after the
    /// host.
    GitLab { project: String },
    /// `host/owner/repo` on any other host: Codeberg, Forgejo and Gitea share one API.
    Gitea {
        host: String,
        owner: String,
        repo: String,
    },
    /// A full `https://…/tools.json` URL, read as is.
    Index { url: String },
}

impl Address {
    /// Reads a typed address. A URL must be HTTPS; forge addresses may carry `https://`, a
    /// trailing `/` or `.git`.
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

    /// The address as the app shows and keeps it: `owner/repo` for GitHub, `host/…` for
    /// the other forges, the URL for an index.
    pub fn text(&self) -> String {
        match self {
            Self::GitHub { owner, repo } => format!("{owner}/{repo}"),
            Self::GitLab { project } => format!("gitlab.com/{project}"),
            Self::Gitea { host, owner, repo } => format!("{host}/{owner}/{repo}"),
            Self::Index { url } => url.clone(),
        }
    }

    /// Whether this is [`DEFAULT_SOURCE`].
    pub fn is_default(&self) -> bool {
        self.text().eq_ignore_ascii_case(DEFAULT_SOURCE)
    }

    /// The releases API call that names the newest release's assets, or `None` for an index
    /// URL (read as is).
    pub fn releases_url(&self) -> Option<String> {
        match self {
            // Prereleases included: `releases/latest` would miss them.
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

    /// The index's URL: an index address's own, else read from the answer to
    /// [`Self::releases_url`] (`releases`): the newest release's `tools.json` asset.
    pub fn index_url(&self, releases: Option<&[u8]>) -> Result<String, String> {
        if let Self::Index { url } = self {
            return Ok(url.clone());
        }
        let json: serde_json::Value = serde_json::from_slice(releases.unwrap_or_default())
            .map_err(|e| format!("the releases list can't be read: {e}"))?;
        let release = (json.as_array().and_then(|a| a.first()))
            .ok_or("the source has no releases")?;
        let named = |a: &&serde_json::Value| a["name"] == INDEX_ASSET;
        let url = match self {
            // GitLab lists release links; a direct asset URL is the stable one.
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

/// A path segment of a forge address: letters, digits, `.`, `-`, `_`.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// A source's `tools.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Index {
    /// The index format. One this build doesn't read ([`Self::readable`]) keeps only its
    /// name and namespace, and lists no tools.
    pub format: u32,
    pub name: String,
    /// Every tool id starts with `<namespace>.`.
    pub namespace: String,
    pub tools: Vec<Entry>,
}

/// One downloadable tool of an [`Index`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// The package's release counter, compared to offer updates. Separate from `tool.toml`'s
    /// `version`, the params schema version.
    pub rev: u32,
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    /// Where its zip is (https).
    pub zip: String,
    /// Hex sha256 of the zip; a download that doesn't match is thrown away.
    pub sha256: String,
    /// The zip's size, shown before downloading.
    pub bytes: u64,
    pub requires: Requires,
    /// What changed, shown under a tool that has an update.
    #[serde(default)]
    pub notes: Option<String>,
}

/// What an [`Entry`] needs of the app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Requires {
    /// The package format version ([`PACKAGE_VERSION`]).
    pub package: u32,
    /// The Luau hook API its `tool.luau` uses; `None` without one.
    #[serde(default)]
    pub luau: Option<u32>,
    /// A least app version, for what the other two can't say (a package that needs app
    /// features an older app with the same Luau API lacks). Optional, set by hand.
    #[serde(default)]
    pub app: Option<String>,
}

impl Index {
    /// Reads a `tools.json`. An index of another format is kept with no tools (the app shows
    /// "Needs a newer Prism"). Entries that break its rules are left out: an id outside the
    /// namespace or not a plain name, a zip not on https, a malformed sha256.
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
                e.id.strip_prefix(&prefix).is_some_and(|rest| !rest.is_empty())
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

    /// Whether this build reads the index's format.
    pub fn readable(&self) -> bool {
        self.format == INDEX_FORMAT
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.tools.iter().find(|e| e.id == id)
    }
}

impl Entry {
    /// Whether this app can run the package: its package format, its Luau hook API
    /// ([`LUAU_API`]) and its least app version. One it can't is listed as "Needs a newer
    /// Prism".
    pub fn runs_here(&self) -> bool {
        self.requires.package <= PACKAGE_VERSION
            && self.requires.luau.is_none_or(|v| LUAU_API.contains(&v))
            && (self.requires.app.as_deref()).is_none_or(|v| version_at_least(APP_VERSION, v))
    }
}

/// A namespace: lowercase letters, digits, `_` and `-`.
pub fn is_namespace(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether app version `have` is `want` or later, comparing their dot-separated numbers;
/// what follows a `+` or `-` (build and prerelease tags) is ignored. A `want` that isn't a
/// version is never met.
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

/// Why a source can't be added next to the others: `namespace` is the new index's, `taken`
/// the namespaces of the sources already added, `default` whether the new source is
/// [`DEFAULT_SOURCE`].
pub fn namespace_conflict(namespace: &str, default: bool, taken: &[&str]) -> Option<String> {
    if namespace == BUILTIN_NAMESPACE && !default {
        return Some("Only Prism's own source may publish built-in tools".into());
    }
    taken
        .contains(&namespace)
        .then(|| format!("Another source already publishes the `{namespace}` tools"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> Address {
        Address::parse(s).unwrap()
    }

    #[test]
    fn github_addresses_ask_for_the_newest_release_prereleases_included() {
        for s in ["bitmvk/prism", "github.com/bitmvk/prism", "https://github.com/bitmvk/prism/", "bitmvk/prism.git"] {
            let a = addr(s);
            assert_eq!(a.text(), "bitmvk/prism", "{s}");
            assert!(a.is_default());
            assert_eq!(
                a.releases_url().unwrap(),
                "https://api.github.com/repos/bitmvk/prism/releases?per_page=1"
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
        assert_eq!(i.index_url(None).unwrap(), "https://example.net/prism/tools.json");
        assert!(!i.is_default());
    }

    #[test]
    fn bad_addresses_are_refused() {
        for s in ["", "http://example.net/tools.json", "https://tools.json", "prism", "a/../b", "a b/c", "a/b/c"] {
            assert!(Address::parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn the_index_url_is_the_newest_releases_tools_json_asset() {
        let gh = br#"[{"tag_name":"v1","assets":[
            {"name":"a.zip","browser_download_url":"https://x/a.zip"},
            {"name":"tools.json","browser_download_url":"https://x/tools.json"}]}]"#;
        assert_eq!(addr("a/b").index_url(Some(gh)).unwrap(), "https://x/tools.json");
        assert_eq!(addr("codeberg.org/a/b").index_url(Some(gh)).unwrap(), "https://x/tools.json");
        let gl = br#"[{"assets":{"links":[{"name":"tools.json","url":"https://x/l","direct_asset_url":"https://x/d"}]}}]"#;
        assert_eq!(addr("gitlab.com/a/b").index_url(Some(gl)).unwrap(), "https://x/d");
        assert!(addr("a/b").index_url(Some(b"[]")).unwrap_err().contains("no releases"));
        assert!(addr("a/b").index_url(Some(br#"[{"assets":[]}]"#)).unwrap_err().contains("no tools.json"));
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
        let req = r#"{"package":1,"luau":null,"app":"0.10.0"}"#;
        let json = format!(
            r#"{{"format":1,"name":"Prism built-ins","namespace":"builtin","tools":[{},{},{},{}]}}"#,
            entry_json("builtin.grain", req),
            entry_json("other.grain", req),
            entry_json("builtin.", req),
            entry_json("builtin.a/b", req),
        );
        let ix = Index::parse(json.as_bytes()).unwrap();
        assert!(ix.readable());
        assert_eq!(ix.name, "Prism built-ins");
        assert_eq!(ix.tools.len(), 1);
        let e = ix.entry("builtin.grain").unwrap();
        assert_eq!((e.rev, e.bytes, e.notes.as_deref()), (7, 18234, Some("Finer.")));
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
        assert!(parse(r#"{"package":1}"#));
        assert!(!parse(&format!(r#"{{"package":{}}}"#, PACKAGE_VERSION + 1)));
        assert!(parse(r#"{"package":2,"luau":1}"#));
        assert!(!parse(&format!(r#"{{"package":2,"luau":{}}}"#, LUAU_API.end() + 1)));
        assert!(!parse(r#"{"package":1,"app":"999.0.0"}"#));
    }

    #[test]
    fn an_index_of_another_format_lists_nothing() {
        let ix = Index::parse(br#"{"format":2,"name":"Future","namespace":"ann","tools":[{"x":1}]}"#).unwrap();
        assert!(!ix.readable());
        assert!(ix.tools.is_empty());
        assert_eq!(ix.name, "Future");
        assert!(Index::parse(br#"{"format":1,"name":"N","namespace":"Bad.NS","tools":[]}"#).is_err());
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
        assert!(namespace_conflict("builtin", true, &[]).is_none());
        assert!(namespace_conflict("builtin", false, &[]).is_some());
        assert!(namespace_conflict("ann", false, &["builtin", "ann"]).is_some());
        assert!(namespace_conflict("bob", false, &["builtin", "ann"]).is_none());
    }
}
