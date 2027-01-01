//! The Mzizi registry client: fetch a component document, then resolve its transitive
//! `registryDependencies` closure. Port of `registry.ts`.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::target::{REGISTRY_ORIGIN, REGISTRY_PREFIX, Target, declared_types, registry_item_url};
use crate::Env;

/// An HTTP answer.
#[derive(Debug, Clone)]
pub struct Response {
    /// The status code.
    pub status: u16,
    /// The body, as text.
    pub body: String,
}

/// The one door to the network, so tests and the parity harness never touch it.
pub trait Fetch: Sync {
    /// GET `url`. `Err` is a transport failure (DNS, TLS, timeout), not an HTTP status.
    fn get(&self, url: &str, user_agent: &str, timeout: Duration) -> Result<Response, String>;
}

/// The real transport: blocking reqwest with rustls.
///
/// `MZ_REGISTRY_BASE` and `MZ_CRATES_BASE` (for example `http://127.0.0.1:8080`) replace the
/// scheme and host of requests to `https://api.mzizi.dev` and `https://crates.io`. They exist
/// so a fixture server can stand in for the network; URL validation still sees the real URL.
pub struct HttpFetch {
    client: reqwest::blocking::Client,
    registry_base: Option<String>,
    crates_base: Option<String>,
    /// Set when an override variable is not acceptable; surfaced by the first request.
    base_error: Option<String>,
}

/// An override base must be https, or http to a loopback host (a fixture server).
fn check_override_base(var: &str, base: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(base).map_err(|_| format!("{var} is not a URL: {base}"))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(format!("{var} must not carry credentials"));
    }
    let loopback = match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    };
    match u.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        _ => Err(format!(
            "{var} must be https (http is allowed only for a loopback host): {base}"
        )),
    }
}

impl HttpFetch {
    /// Build the transport, reading the two override variables from `env`.
    pub fn new(env: &Env) -> Self {
        let base = |k: &str| {
            env.get_trimmed(k)
                .map(|v| v.trim_end_matches('/').to_string())
        };
        let (registry_base, crates_base) = (base("MZ_REGISTRY_BASE"), base("MZ_CRATES_BASE"));
        let base_error = [
            ("MZ_REGISTRY_BASE", &registry_base),
            ("MZ_CRATES_BASE", &crates_base),
        ]
        .into_iter()
        .find_map(|(k, v)| v.as_deref().and_then(|b| check_override_base(k, b).err()));
        // A redirect may only stay on the origin it started from: a registry document must not
        // be able to bounce the CLI to another host, scheme or port.
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            let same = attempt.previous().last().is_some_and(|prev| {
                prev.scheme() == attempt.url().scheme()
                    && prev.host_str() == attempt.url().host_str()
                    && prev.port_or_known_default() == attempt.url().port_or_known_default()
            });
            if same && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        HttpFetch {
            client: reqwest::blocking::Client::builder()
                .redirect(policy)
                .build()
                .expect("http client"),
            registry_base,
            crates_base,
            base_error,
        }
    }

    fn rewrite(&self, url: &str) -> String {
        for (origin, base) in [
            (REGISTRY_ORIGIN, &self.registry_base),
            ("https://crates.io", &self.crates_base),
        ] {
            if let (Some(rest), Some(b)) = (url.strip_prefix(origin), base) {
                return format!("{b}{rest}");
            }
        }
        url.to_string()
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str, user_agent: &str, timeout: Duration) -> Result<Response, String> {
        if let Some(e) = &self.base_error {
            return Err(e.clone());
        }
        let res = self
            .client
            .get(self.rewrite(url))
            .header("accept", "application/json")
            .header("user-agent", user_agent)
            .timeout(timeout)
            .send()
            .map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let body = res.text().map_err(|e| e.to_string())?;
        Ok(Response { status, body })
    }
}

/// A file inside a registry document. `target` is where it lands in a project.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct RegistryFile {
    /// The registry-internal path (the fallback destination).
    #[serde(default, deserialize_with = "lenient_string")]
    pub path: String,
    /// shadcn's discriminator plus Mzizi's `registry:rust`.
    #[serde(default, rename = "type", deserialize_with = "lenient_string")]
    pub kind: String,
    /// Where it lands in a project.
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub target: Option<String>,
    /// The file body; `None` when the document carries none (or a non-string).
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub content: Option<String>,
    /// `base64` on a binary asset.
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub encoding: Option<String>,
}

/// A crates.io dependency, declared by `registry:rust` documents.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct RegistryCrate {
    /// The crate name.
    #[serde(default, deserialize_with = "lenient_string")]
    pub name: String,
    /// The registry it lives on.
    #[serde(default, deserialize_with = "lenient_string")]
    pub registry: String,
    /// A version requirement, when declared.
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub version: Option<String>,
}

/// One registry document, in shadcn's `registry-item.json` shape.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct RegistryItem {
    /// The component name.
    #[serde(default, deserialize_with = "lenient_string")]
    pub name: String,
    /// The document type.
    #[serde(default, rename = "type", deserialize_with = "lenient_string")]
    pub kind: String,
    /// The build target the document names (read only for `astro` and a retired `dioxus`).
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub target: Option<String>,
    /// What it is filed under; a set says `sets`.
    #[serde(default, deserialize_with = "lenient_strings")]
    pub categories: Vec<String>,
    /// npm package dependencies.
    #[serde(default, deserialize_with = "lenient_strings")]
    pub dependencies: Vec<String>,
    /// Absolute URLs of other registry items.
    #[serde(
        default,
        rename = "registryDependencies",
        deserialize_with = "lenient_strings"
    )]
    pub registry_dependencies: Vec<String>,
    /// The crate, on `registry:rust` documents.
    #[serde(default, rename = "crate", deserialize_with = "lenient_crate")]
    pub krate: Option<RegistryCrate>,
    /// The files.
    #[serde(default, deserialize_with = "lenient_files")]
    pub files: Vec<RegistryFile>,
}

impl RegistryItem {
    /// True for a set (`mz add profile`): no file of its own, only parts.
    pub fn is_set(&self) -> bool {
        self.files.is_empty() && self.categories.iter().any(|c| c == "sets")
    }
    /// The names of the parts, in the set's own order.
    pub fn parts(&self) -> Vec<String> {
        self.registry_dependencies
            .iter()
            .filter_map(|u| u.rsplit('/').next())
            .map(str::to_string)
            .collect()
    }
}

/// The document at `url`, or `None` when the registry has none. Any other failure is an error.
pub fn find_item(fetch: &dyn Fetch, url: &str) -> Result<Option<RegistryItem>, String> {
    let res = fetch.get(url, UA, Duration::from_secs(30))?;
    if res.status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&res.status) {
        return Err(format!("HTTP {} from {url}", res.status));
    }
    serde_json::from_str(&res.body)
        .map(Some)
        .map_err(|e| format!("{url} returned invalid JSON: {e}"))
}

/// Which of `names` have a build for `target`, asked side by side, in the order given.
pub fn having(fetch: &dyn Fetch, names: &[String], target: Target) -> Result<Vec<bool>, String> {
    let mut found = Vec::with_capacity(names.len());
    for group in names.chunks(8) {
        let answers: Vec<Result<bool, String>> = std::thread::scope(|s| {
            let asked: Vec<_> = group
                .iter()
                .map(|n| {
                    s.spawn(move || {
                        find_item(fetch, &registry_item_url(n, target)).map(|i| i.is_some())
                    })
                })
                .collect();
            asked
                .into_iter()
                .map(|h| h.join().expect("probe thread"))
                .collect()
        });
        for a in answers {
            found.push(a?);
        }
    }
    Ok(found)
}

// The TypeScript client never validated a document beyond `name`; a field of the wrong type
// was simply absent. These keep that: a wrong type reads as missing instead of failing.
fn lenient_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        _ => String::new(),
    })
}
fn lenient_opt_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        _ => None,
    })
}
fn lenient_strings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => a
            .into_iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        _ => Vec::new(),
    })
}
fn lenient_crate<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<RegistryCrate>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(if v.is_object() {
        serde_json::from_value(v).ok()
    } else {
        None
    })
}
fn lenient_files<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<RegistryFile>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => a
            .into_iter()
            .filter(Value::is_object)
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect(),
        _ => Vec::new(),
    })
}

/// A resolved item plus the URL it came from, so errors can name the source.
#[derive(Debug, Clone)]
pub struct ResolvedItem {
    /// Where it came from.
    pub url: String,
    /// The document.
    pub item: RegistryItem,
    /// URLs of the items that pulled this one in. Empty for the root request.
    pub required_by: Vec<String>,
}

const UA: &str = "mzizi-cli";

/// Reject anything that is not an absolute https URL. A bare name resolves against shadcn's
/// own registry, installs a different component and reports success.
fn assert_fetchable_url(raw: &str, required_by: &[String]) -> Result<String, String> {
    let parsed = reqwest::Url::parse(raw).map_err(|_| {
        let by = required_by.last().map(|l| format!(" (required by {l})")).unwrap_or_default();
        format!(
            "registryDependencies entry \"{raw}\" is not an absolute URL{by}.\nA bare name resolves against shadcn's own registry, not Mzizi's — it would install a different component and report success. Write the full URL: {REGISTRY_ORIGIN}{REGISTRY_PREFIX}/ui/{raw}"
        )
    })?;
    if parsed.scheme() != "https" {
        return Err(format!("refusing to fetch {raw}: not https"));
    }
    // Registry documents are untrusted input: a document must not point the CLI at another
    // origin (SSRF), so only the registry's own origin and /v1 prefix are fetched.
    let origin = reqwest::Url::parse(REGISTRY_ORIGIN).map_err(|e| e.to_string())?;
    let refuse = |why: &str| format!("refusing to fetch {raw}: {why}");
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(refuse("the URL carries credentials"));
    }
    if !matches!(parsed.host(), Some(url::Host::Domain(_))) {
        return Err(refuse("an IP address is not the registry"));
    }
    if parsed.host_str() != origin.host_str() {
        return Err(refuse(&format!(
            "the host is not {}",
            origin.host_str().unwrap_or("")
        )));
    }
    if parsed.port().is_some() {
        return Err(refuse("an explicit port is not allowed"));
    }
    let under_prefix = parsed.path() == REGISTRY_PREFIX
        || parsed.path().starts_with(&format!("{REGISTRY_PREFIX}/"));
    if !under_prefix {
        return Err(refuse(&format!("the path is not under {REGISTRY_PREFIX}")));
    }
    Ok(parsed.to_string())
}

/// Fetch one registry document.
pub fn fetch_item(fetch: &dyn Fetch, url: &str) -> Result<RegistryItem, String> {
    let res = fetch.get(url, UA, Duration::from_secs(30))?;
    if !(200..300).contains(&res.status) {
        return Err(format!("HTTP {} from {url}", res.status));
    }
    let body: Value =
        serde_json::from_str(&res.body).map_err(|e| format!("{url} returned invalid JSON: {e}"))?;
    if !body.is_object() {
        return Err(format!("{url} did not return a registry document"));
    }
    match body.get("name") {
        Some(Value::String(s)) if !s.is_empty() => {}
        _ => return Err(format!("{url} returned a document with no name")),
    }
    serde_json::from_value(body).map_err(|e| format!("{url} is not a registry document: {e}"))
}

/// Resolve an item and everything it depends on, breadth-first, dependencies BEFORE the items
/// that need them. Keyed on the resolved URL; a visited set makes a diamond fetch once and a
/// cycle terminate.
pub fn resolve_closure(
    fetch: &dyn Fetch,
    root_url: &str,
    max_items: usize,
) -> Result<Vec<ResolvedItem>, String> {
    resolve_closures(fetch, &[root_url.to_string()], max_items)
}

/// [`resolve_closure`] over several roots at once: what two of them share is fetched once.
pub fn resolve_closures(
    fetch: &dyn Fetch,
    roots: &[String],
    max_items: usize,
) -> Result<Vec<ResolvedItem>, String> {
    let root_url = roots.first().map_or("", String::as_str);
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut order: Vec<ResolvedItem> = Vec::new();
    let mut queue: VecDeque<(String, Vec<String>)> = VecDeque::new();
    queue.extend(roots.iter().map(|r| (r.clone(), Vec::new())));

    while let Some((raw, required_by)) = queue.pop_front() {
        let url = assert_fetchable_url(&raw, &required_by)?;
        if let Some(&i) = seen.get(&url) {
            for r in required_by {
                if !order[i].required_by.contains(&r) {
                    order[i].required_by.push(r);
                }
            }
            continue;
        }
        if seen.len() >= max_items {
            return Err(format!(
                "dependency closure exceeded {max_items} items starting from {root_url}. That is almost certainly a cycle the visited set could not collapse, or a registry document pointing at an unrelated registry."
            ));
        }
        let item = fetch_item(fetch, &url).map_err(|reason| {
            let chain = if required_by.is_empty() {
                String::new()
            } else {
                format!("\n  required by: {}", required_by.join("\n  required by: "))
            };
            format!("could not resolve {url}: {reason}{chain}")
        })?;
        seen.insert(url.clone(), order.len());
        for dep in &item.registry_dependencies {
            let mut by = required_by.clone();
            by.push(url.clone());
            queue.push_back((dep.clone(), by));
        }
        order.push(ResolvedItem {
            url,
            item,
            required_by,
        });
    }
    order.reverse();
    Ok(order)
}

/// Which types does the registry have for `name`? Probes `/ui/` (its files say whether it is
/// TypeScript, Swift or Kotlin), `/rs/` and `/astro/`. A 404 means "not that type"; any other
/// failure is an error, never read as "absent".
/// The `/ui/` document it read on the way comes too: a set is named there.
pub fn look_up(
    fetch: &dyn Fetch,
    name: &str,
) -> Result<(Vec<Target>, Option<RegistryItem>), String> {
    let probe = |target: Target| find_item(fetch, &registry_item_url(name, target));
    let [ui, rs, astro] = std::thread::scope(|s| {
        let hs = [Target::Tsx, Target::Mzizi, Target::Astro].map(|t| s.spawn(move || probe(t)));
        hs.map(|h| h.join().expect("probe thread"))
    });
    let (ui, rs, astro) = (ui?, rs?, astro?);
    let mut found: Vec<Target> = Vec::new();
    // A part that is only in Rust lists its `.rs` here too; its build is the crate.
    let only_rust =
        |i: &RegistryItem| rs.is_some() && i.files.iter().all(|f| f.path.ends_with(".rs"));
    if let Some(ui) = ui.as_ref().filter(|i| !only_rust(i)) {
        let paths: Vec<&str> = ui.files.iter().map(|f| f.path.as_str()).collect();
        found.extend(declared_types(&paths));
    }
    if rs.is_some() {
        found.push(Target::Mzizi);
    }
    if astro.is_some() {
        found.push(Target::Astro);
    }
    let types = super::target::TARGETS
        .into_iter()
        .filter(|t| found.contains(t))
        .collect();
    Ok((types, ui))
}

/// The URL for a named component on a type, for the root request.
pub fn item_url_for(name: &str, target: Target) -> String {
    registry_item_url(name, target)
}

/// What crates.io says about a crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrateLookup {
    /// crates.io answered 404: the crate was never published.
    Missing,
    /// crates.io could not be reached: unknown is not missing.
    Unknown,
    /// It is there.
    Found(CrateInfo),
}

/// The parts of a crates.io crate worth telling someone who is about to add it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrateInfo {
    /// The newest stable version, when the answer carries one.
    pub version: Option<String>,
    /// Its features, `default` left out.
    pub features: Vec<String>,
    /// What it brings in: `dioxus ^0.7`. `None` when crates.io did not say.
    pub dependencies: Option<Vec<String>>,
}

const CRATES_UA: &str = "mzizi-cli (+https://mzizi.dev; support@bundu.org)";

/// Ask crates.io about a crate. Asked live, never hard-coded.
pub fn crate_lookup(fetch: &dyn Fetch, name: &str) -> CrateLookup {
    let base = format!(
        "https://crates.io/api/v1/crates/{}",
        super::target::encode_uri_component(name)
    );
    let get = |url: &str| fetch.get(url, CRATES_UA, Duration::from_secs(15));
    let body = match get(&base) {
        Ok(r) if r.status == 404 => return CrateLookup::Missing,
        Ok(r) if (200..300).contains(&r.status) => r.body,
        _ => return CrateLookup::Unknown,
    };
    let doc: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    let text = |v: &serde_json::Value| v.as_str().map(str::to_string);
    let version =
        text(&doc["crate"]["max_stable_version"]).or_else(|| text(&doc["crate"]["max_version"]));
    let Some(v) = version.clone() else {
        return CrateLookup::Found(CrateInfo::default());
    };
    let features = doc["versions"]
        .as_array()
        .and_then(|vs| vs.iter().find(|x| x["num"].as_str() == Some(&v)))
        .and_then(|x| x["features"].as_object())
        .map(|f| f.keys().filter(|k| *k != "default").cloned().collect())
        .unwrap_or_default();
    let dependencies = match get(&format!(
        "{base}/{}/dependencies",
        super::target::encode_uri_component(&v)
    )) {
        Ok(r) if (200..300).contains(&r.status) => {
            serde_json::from_str::<serde_json::Value>(&r.body)
                .ok()
                .and_then(|d| {
                    let mut names: Vec<String> = d["dependencies"]
                        .as_array()?
                        .iter()
                        .filter(|x| x["kind"].as_str() == Some("normal") && x["optional"] != true)
                        .filter_map(|x| {
                            Some(format!(
                                "{} {}",
                                x["crate_id"].as_str()?,
                                x["req"].as_str()?
                            ))
                        })
                        .collect();
                    names.sort();
                    names.dedup();
                    Some(names)
                })
        }
        _ => None,
    };
    CrateLookup::Found(CrateInfo {
        version,
        features,
        dependencies,
    })
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// An in-memory registry. Any URL not in `docs` answers 404.
    #[derive(Default)]
    pub struct FakeFetch {
        pub docs: HashMap<String, (u16, String)>,
        pub calls: Mutex<Vec<String>>,
    }
    impl FakeFetch {
        pub fn with(mut self, url: &str, body: Value) -> Self {
            self.docs.insert(url.to_string(), (200, body.to_string()));
            self
        }
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }
    impl Fetch for FakeFetch {
        fn get(&self, url: &str, _ua: &str, _t: Duration) -> Result<Response, String> {
            self.calls.lock().unwrap().push(url.to_string());
            Ok(match self.docs.get(url) {
                Some((s, b)) => Response {
                    status: *s,
                    body: b.clone(),
                },
                None => Response {
                    status: 404,
                    body: "not found".into(),
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::FakeFetch;
    use super::*;
    use serde_json::json;

    const ORIGIN: &str = "https://api.mzizi.dev";
    fn ui(n: &str) -> String {
        format!("{ORIGIN}/v1/ui/{n}")
    }
    fn leaf(name: &str) -> Value {
        json!({"name": name, "type": "registry:ui", "files": []})
    }
    fn with_deps(name: &str, deps: &[String]) -> Value {
        json!({"name": name, "type": "registry:ui", "files": [], "registryDependencies": deps})
    }
    fn names(v: &[ResolvedItem]) -> Vec<String> {
        v.iter().map(|r| r.item.name.clone()).collect()
    }

    // registry.test.ts > fetchItem
    #[test]
    fn fetch_item_returns_the_document_at_the_canonical_v1_address() {
        let f = FakeFetch::default().with(&ui("input"), leaf("input"));
        assert_eq!(fetch_item(&f, &ui("input")).unwrap().name, "input");
        assert_eq!(f.calls(), vec![ui("input")]);
    }
    #[test]
    fn fetch_item_propagates_a_404() {
        let f = FakeFetch::default();
        assert!(fetch_item(&f, &ui("nope")).unwrap_err().contains("404"));
    }
    #[test]
    fn fetch_item_rejects_a_200_that_is_not_a_registry_document() {
        let mut f = FakeFetch::default();
        f.docs.insert(ui("x"), (200, "[]".into()));
        assert!(
            fetch_item(&f, &ui("x"))
                .unwrap_err()
                .contains("registry document")
        );
    }

    // registry.test.ts > resolveClosure
    #[test]
    fn returns_dependencies_before_the_items_that_need_them() {
        let f = FakeFetch::default()
            .with(
                &ui("address-input"),
                with_deps("address-input", &[ui("input")]),
            )
            .with(&ui("input"), leaf("input"));
        let c = resolve_closure(&f, &ui("address-input"), 200).unwrap();
        assert_eq!(names(&c), ["input", "address-input"]);
    }
    #[test]
    fn fetches_a_diamond_dependency_exactly_once() {
        let f = FakeFetch::default()
            .with(&ui("page"), with_deps("page", &[ui("card"), ui("form")]))
            .with(&ui("card"), with_deps("card", &[ui("button")]))
            .with(&ui("form"), with_deps("form", &[ui("button")]))
            .with(&ui("button"), leaf("button"));
        let c = resolve_closure(&f, &ui("page"), 200).unwrap();
        assert_eq!(f.calls().iter().filter(|u| **u == ui("button")).count(), 1);
        let mut n = names(&c);
        n.sort();
        assert_eq!(n, ["button", "card", "form", "page"]);
    }
    #[test]
    fn terminates_on_a_dependency_cycle() {
        let f = FakeFetch::default()
            .with(&ui("a"), with_deps("a", &[ui("b")]))
            .with(&ui("b"), with_deps("b", &[ui("a")]));
        let mut n = names(&resolve_closure(&f, &ui("a"), 200).unwrap());
        n.sort();
        assert_eq!(n, ["a", "b"]);
    }
    #[test]
    fn refuses_a_bare_dependency_name_and_says_what_it_would_have_installed() {
        let f = FakeFetch::default().with(&ui("thing"), with_deps("thing", &["input".into()]));
        let e = resolve_closure(&f, &ui("thing"), 200).unwrap_err();
        assert!(
            e.contains("not an absolute URL") && e.contains("shadcn's own registry"),
            "{e}"
        );
    }
    #[test]
    fn refuses_hostile_registry_urls() {
        for bad in [
            "https://evil.example/v1/ui/x",
            "http://api.mzizi.dev/v1/ui/x",
            "https://user:pw@api.mzizi.dev/v1/ui/x",
            "https://api.mzizi.dev:8443/v1/ui/x",
            "https://localhost/v1/ui/x",
            "https://127.0.0.1/v1/ui/x",
            "https://[::1]/v1/ui/x",
            "https://api.mzizi.dev/other/x",
            "https://api.mzizi.dev/v1/../admin",
            "https://api.mzizi.dev/v1/%2e%2e/admin",
            "https://api.mzizi.dev.evil.example/v1/ui/x",
        ] {
            assert!(assert_fetchable_url(bad, &[]).is_err(), "{bad}");
        }
        assert!(assert_fetchable_url("https://api.mzizi.dev/v1/ui/button", &[]).is_ok());
    }

    #[test]
    fn a_redirect_to_another_origin_is_not_followed() {
        use std::io::{Read, Write};
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (hit2, other2) = (hit.clone(), other.try_clone().unwrap());
        std::thread::spawn(move || {
            if other2.accept().is_ok() {
                hit2.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let location = format!(
            "http://127.0.0.1:{}/v1/ui/x",
            other.local_addr().unwrap().port()
        );
        let base = format!("http://127.0.0.1:{}", srv.local_addr().unwrap().port());
        std::thread::spawn(move || {
            let (mut s, _) = srv.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
            );
        });
        let env = Env([("MZ_REGISTRY_BASE".to_string(), base)]
            .into_iter()
            .collect());
        let res = HttpFetch::new(&env)
            .get("https://api.mzizi.dev/v1/ui/x", "t", Duration::from_secs(5))
            .unwrap();
        assert_eq!(res.status, 302);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!hit.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn an_override_base_is_https_or_loopback_http_only() {
        assert!(check_override_base("V", "https://example.test").is_ok());
        assert!(check_override_base("V", "http://127.0.0.1:8080").is_ok());
        assert!(check_override_base("V", "http://localhost:1").is_ok());
        assert!(check_override_base("V", "http://example.test").is_err());
        assert!(check_override_base("V", "https://u:p@example.test").is_err());
    }

    #[test]
    fn refuses_a_non_https_dependency_url() {
        let f = FakeFetch::default().with(
            &ui("thing"),
            with_deps("thing", &["http://api.mzizi.dev/v1/ui/x".into()]),
        );
        assert!(
            resolve_closure(&f, &ui("thing"), 200)
                .unwrap_err()
                .contains("not https")
        );
    }
    #[test]
    fn names_the_component_that_pulled_in_a_dependency_that_failed() {
        let f = FakeFetch::default().with(&ui("thing"), with_deps("thing", &[ui("gone")]));
        let e = resolve_closure(&f, &ui("thing"), 200).unwrap_err();
        assert!(e.contains("required by") && e.contains("thing"), "{e}");
    }
    #[test]
    fn stops_when_the_closure_explodes() {
        struct Chain;
        impl Fetch for Chain {
            fn get(&self, url: &str, _: &str, _: Duration) -> Result<Response, String> {
                let n: u64 = url.rsplit('/').next().unwrap().parse().unwrap();
                let body = json!({"name": format!("c{n}"), "type": "registry:ui", "registryDependencies": [ui(&(n + 1).to_string())]});
                Ok(Response {
                    status: 200,
                    body: body.to_string(),
                })
            }
        }
        let e = resolve_closure(&Chain, &ui("0"), 12).unwrap_err();
        assert!(e.contains("exceeded 12 items"), "{e}");
    }

    // Beyond the vitest suite: availableTypes and crateExists were untested in TS.
    #[test]
    fn look_up_reads_the_three_routes_in_order() {
        let f = FakeFetch::default()
            .with(
                &ui("button"),
                json!({"name":"button","files":[{"path":"b.tsx"}]}),
            )
            .with(&format!("{ORIGIN}/v1/rs/button"), leaf("button"))
            .with(&format!("{ORIGIN}/v1/astro/button"), leaf("button"));
        assert_eq!(
            look_up(&f, "button").unwrap().0,
            vec![Target::Mzizi, Target::Tsx, Target::Astro]
        );
    }
    #[test]
    fn a_part_that_is_only_in_rust_is_not_offered_to_a_react_project() {
        let rust = json!({"name": "docs-shell", "files": [{"path": "n7-shell/docs-shell.rs"}]});
        let f = FakeFetch::default()
            .with(&ui("docs-shell"), rust.clone())
            .with(&format!("{ORIGIN}/v1/rs/docs-shell"), rust);
        assert_eq!(look_up(&f, "docs-shell").unwrap().0, [Target::Mzizi]);
    }

    #[test]
    fn look_up_treats_a_non_404_failure_as_an_error_not_absence() {
        let mut f = FakeFetch::default();
        f.docs.insert(ui("button"), (500, "boom".into()));
        assert!(look_up(&f, "button").unwrap_err().contains("HTTP 500"));
    }
    #[test]
    fn crate_lookup_distinguishes_missing_from_unknown() {
        let mut f = FakeFetch::default();
        f.docs.insert(
            "https://crates.io/api/v1/crates/there".into(),
            (200, "{}".into()),
        );
        f.docs.insert(
            "https://crates.io/api/v1/crates/flaky".into(),
            (503, "".into()),
        );
        assert_eq!(
            crate_lookup(&f, "there"),
            CrateLookup::Found(CrateInfo::default())
        );
        assert_eq!(crate_lookup(&f, "gone"), CrateLookup::Missing);
        assert_eq!(crate_lookup(&f, "flaky"), CrateLookup::Unknown);
    }
    #[test]
    fn crate_lookup_reads_the_newest_stable_version() {
        let mut f = FakeFetch::default();
        f.docs.insert(
            "https://crates.io/api/v1/crates/a".into(),
            (
                200,
                r#"{"crate":{"max_version":"2.0.0-rc.1","max_stable_version":"1.4.0"},
                    "versions":[{"num":"2.0.0-rc.1","features":{"next":[]}},
                                {"num":"1.4.0","features":{"default":["ui"],"ui":[]}}]}"#
                    .into(),
            ),
        );
        f.docs.insert(
            "https://crates.io/api/v1/crates/a/1.4.0/dependencies".into(),
            (
                200,
                r#"{"dependencies":[
                    {"crate_id":"url","req":"^2","kind":"normal","optional":false},
                    {"crate_id":"serde_json","req":"^1","kind":"dev","optional":false},
                    {"crate_id":"b","req":"^3","kind":"normal","optional":true}]}"#
                    .into(),
            ),
        );
        let CrateLookup::Found(i) = crate_lookup(&f, "a") else {
            panic!("not found")
        };
        assert_eq!(i.version.as_deref(), Some("1.4.0"));
        assert_eq!(i.features, ["ui"]);
        assert_eq!(i.dependencies, Some(vec!["url ^2".to_string()]));
    }
}
