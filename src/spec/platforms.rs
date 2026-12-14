//! Validate the local platform inventory and show exactly what each receipt covers.
//! Network verification of provider records belongs to the specification publisher.

use super::{Fatal, Problem, SpecResult};
use crate::storage::{Budget, Root};
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::{borrow::Cow, collections::HashSet, fmt::Write, path::Path};

const FILE: &str = "platforms.json";

fn invalid(err: anyhow::Error) -> Fatal {
    Fatal::one(Problem::new(
        FILE,
        1,
        err.to_string(),
        "correct the capability or its evidence",
    ))
}

fn read(root: &Path) -> SpecResult<Value> {
    let text = Root::open(root)
        .and_then(|dir| dir.read(FILE))
        .and_then(|text| text.context("missing platforms.json"))
        .map_err(invalid)?;
    crate::json::parse(&text).map_err(invalid)
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

// An inventory field must not introduce a new status column, line, or
// terminal control sequence.
fn inline(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(|c| c.is_control() || matches!(
        c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    ))
}

fn cell_text(value: &str) -> bool {
    inline(value) && !value.contains('|')
}

fn id(value: &str) -> bool {
    value.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn digest(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// Retain decimal integer IDs exactly, including those above 2^53.
fn positive(value: &Value) -> bool {
    value.as_number().is_some_and(|n| {
        let s = n.as_str();
        s != "0" && s.bytes().all(|b| b.is_ascii_digit())
    })
}

fn members(items: &Value, allowed: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
    let mut seen = HashSet::new();
    items
        .as_array()?
        .iter()
        .map(|item| {
            let s = item.as_str()?;
            (allowed(s) && seen.insert(s)).then_some(s)
        })
        .collect()
}

fn job(proof: &Value, field: &str, name: &str) -> Result<()> {
    ensure!(
        positive(&proof["job"])
            && positive(&proof["run"])
            && [field, "runner"]
                .iter()
                .all(|k| !text(proof, k).trim().is_empty())
            && digest(text(proof, "sha"), 40),
        "expected a pinned hosted job and runner in {name}"
    );
    ensure!(
        proof["steps"]
            .as_array()
            .is_some_and(|steps| !steps.is_empty()
                && steps
                    .iter()
                    .all(|s| s.as_str().is_some_and(|x| !x.trim().is_empty()))),
        "name each successful qualification step in {name}"
    );
    Ok(())
}

fn apple_archive(proof: &Value, name: &str, targets: &[&str]) -> Result<()> {
    let archive = &proof["archive"];
    ensure!(
        proof["assets"]
            .as_array()
            .is_some_and(|items| items.contains(&archive["name"]))
            && digest(text(archive, "sha256"), 64)
            && text(archive, "info").ends_with(".xcframework/Info.plist"),
        "published Apple SDK evidence needs the exact archive and digest in {name}"
    );
    let slices = &archive["slices"];
    ensure!(slices.is_object(), "missing SDK slices in {name}");
    for &target in targets {
        let (platform, required): (_, &[&str]) = match target {
            "mac" => ("macos", &["arm64"]),
            "mac-intel" => ("macos", &["x86_64"]),
            "ios" => ("ios", &["arm64"]),
            "ios-sim" => ("ios-simulator", &["arm64", "x86_64"]),
            _ => bail!("no Apple SDK slice covers {target}"),
        };
        let archs = members(&slices[platform], |s| matches!(s, "arm64" | "x86_64"));
        ensure!(
            archs.is_some_and(|items| required.iter().all(|a| items.contains(a))),
            "missing SDK architecture for {target}"
        );
    }
    job(archive, "name_of_job", name)
}

fn testflight(proof: &Value, name: &str, features: &[&str], targets: &[&str]) -> Result<()> {
    let product = &proof["product"];
    let version = text(product, "tag").strip_prefix('v').unwrap_or_default();
    ensure!(
        version.split('.').count() == 3
            && version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            && digest(text(product, "sha"), 40)
            && positive(&product["build"]),
        "internal TestFlight delivery requires the checked-out product tag, SHA and build in {name}"
    );
    // The workflow SHA and the revision of the app it built can differ.
    let observed = &proof["observed"];
    let serial = text(observed, "signer_serial");
    let bundles = if features.contains(&"share") {
        json!(["town.vapor.ios", "town.vapor.ios.share"])
    } else {
        json!(["town.vapor.ios"])
    };
    let row = format!("{} ({})", version, product["build"]);
    ensure!(
        (2..=40).contains(&serial.len())
            && serial
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
            && observed["signed_bundles"] == bundles
            && observed["processing"] == "VALID"
            && matches!(text(observed, "team_assignment"), "all-builds" | "added")
            && observed["team_build_row"] == json!([row, "Testing"]),
        "missing observed signed targets or processed internal Team build row in {name}"
    );
    ensure!(
        targets == ["ios"]
            && proof["repo"] == "vapor-mac"
            && positive(&proof["upload_job"])
            && proof["upload_job"] != proof["job"]
            && proof["steps"].as_array().is_some_and(|steps| steps
                .iter()
                .any(|s| s == "Wait, then add the build to the internal group")),
        "internal TestFlight delivery requires upload and group processing receipts in {name}"
    );
    Ok(())
}

// These runner labels describe the OS and CPU of the hosted job, not a cross-compile target.
fn hosted(runner: &str, target: &str) -> bool {
    matches!(
        (runner, target),
        ("macos-26" | "macos-15" | "macos-latest", "mac")
            | (
                "ubuntu-latest" | "ubuntu-24.04" | "ubuntu-22.04",
                "linux-gnu" | "linux-musl"
            )
            | ("ubuntu-24.04-arm", "linux-arm")
            | ("windows-2025", "windows-x64")
            | ("windows-11-arm", "windows-arm")
    )
}

fn qualify(
    proof: &Value,
    name: &str,
    kind: &str,
    features: &[&str],
    targets: &[&str],
) -> Result<()> {
    job(proof, "name", name)?;
    if kind == "testflight" {
        testflight(proof, name, features, targets)?;
    }
    let runner = text(proof, "runner");
    for &target in targets {
        match kind {
            "runtime" => ensure!(
                hosted(runner, target),
                "hosted runner architecture and platform disagree in {name}"
            ),
            "device" => ensure!(
                matches!(target, "ios" | "android") && runner == "self-hosted",
                "a hosted job or simulator cannot establish physical-device evidence in {name}"
            ),
            "simulator" => ensure!(
                target == "ios-sim",
                "simulator evidence cannot cover {target}"
            ),
            "emulator" => ensure!(
                target == "android-emu",
                "emulator evidence cannot cover {target}"
            ),
            _ => {}
        }
        if matches!(target, "ios" | "android") {
            ensure!(
                matches!(kind, "device" | "testflight"),
                "a build or hosted run cannot establish device execution in {name}"
            );
        }
    }
    Ok(())
}

fn vendor_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https")
        || !cell_text(rest)
        || rest.contains(['\\', '<', '>'])
        || rest.chars().any(char::is_whitespace)
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let rest = if let Some(ip) = authority.strip_prefix('[') {
        let Some((addr, suffix)) = ip.split_once(']') else {
            return false;
        };
        if addr.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        suffix
    } else {
        let host = authority.split(':').next().unwrap_or_default();
        if host.is_empty() || host.contains(['[', ']']) {
            return false;
        }
        &authority[host.len()..]
    };
    rest.is_empty()
        || rest.strip_prefix(':').is_some_and(|port| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
        })
}

fn link(
    proof: &Value,
    name: &str,
    kind: &str,
    features: &[&str],
    targets: &[&str],
) -> Result<String> {
    if kind == "vendor" {
        let url = text(proof, "url");
        ensure!(
            vendor_url(url),
            "vendor evidence needs an HTTPS documentation URL in {name}"
        );
        return Ok(url.to_owned());
    }
    let repo = text(proof, "repo");
    ensure!(id(repo), "invalid Vapor repository in {name}");
    let base = format!("https://github.com/vaportown/{repo}");
    if kind == "release" {
        let tag = text(proof, "tag");
        ensure!(
            tag.strip_prefix('v').is_some_and(|tail| tail
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)))
                && proof["assets"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty()
                        && items
                            .iter()
                            .all(|a| a.as_str().is_some_and(|s| !s.is_empty()
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_{}.-".contains(&b))))),
            "released availability needs a tag and named assets in {name}"
        );
        if features.contains(&"sdk")
            && targets
                .iter()
                .any(|t| matches!(*t, "mac" | "mac-intel" | "ios" | "ios-sim"))
        {
            apple_archive(proof, name, targets)?;
        }
        return Ok(format!("{base}/releases/tag/{tag}"));
    }
    let sha = text(proof, "sha");
    ensure!(digest(sha, 40), "missing exact commit in {name}");
    if kind == "source" {
        let path = text(proof, "path");
        ensure!(
            cell_text(path) && crate::storage::validate_path(path).is_ok(),
            "missing source path in {name}"
        );
        ensure!(
            !text(proof, "symbol").trim().is_empty(),
            "missing source symbol in {name}"
        );
        // This is a repository path, not a URL. A literal '%' belongs to
        // the file name even when followed by two hexadecimal digits.
        let mut url = format!("{base}/blob/{sha}/");
        for byte in path.bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
                url.push(char::from(byte));
            } else {
                write!(url, "%{byte:02X}")?;
            }
        }
        return Ok(url);
    }
    qualify(proof, name, kind, features, targets)?;
    Ok(format!(
        "{base}/actions/runs/{}/job/{}",
        proof["run"], proof["job"]
    ))
}

// A vendor URL may already contain escapes or literal parentheses. Quote
// those destinations in Markdown without changing the URL in the JSON view.
fn destination(url: &str) -> Cow<'_, str> {
    let escaped = if url.contains('&') {
        Cow::Owned(url.replace('&', "&amp;"))
    } else {
        Cow::Borrowed(url)
    };
    if url.contains(['(', ')']) {
        Cow::Owned(format!("<{escaped}>"))
    } else {
        escaped
    }
}

// Link labels and HTML from the inventory are text, including bare URLs
// that a Markdown renderer could turn into extra evidence links.
fn push_text(out: &mut String, value: &str, in_cell: bool) {
    for (i, c) in value.char_indices() {
        if matches!(c, '\\' | '[' | ']' | '<' | '>' | '&' | '@' | '*' | '~')
            || in_cell && matches!(c, '`' | '_')
            || c == ':' && value[i..].starts_with("://")
            || c == '.'
                && value.as_bytes()[..i]
                    .last_chunk::<3>()
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www"))
        {
            out.push('\\');
        }
        out.push(c);
    }
}

// Max takes the best tier. Vendor and source links explain scope but cannot
// turn a compile, a TestFlight delivery, or a hosted run into a release.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Unverified,
    Requested,
    Unqualified,
    Compile,
    Beta,
    Tested,
    Released,
}

impl Tier {
    fn label(self) -> &'static str {
        match self {
            Self::Unverified => "Unverified",
            Self::Requested => "Requested",
            Self::Unqualified => "Unqualified",
            Self::Compile => "Seam kept",
            Self::Beta => "Beta delivered",
            Self::Tested => "Built and tested",
            Self::Released => "Released",
        }
    }
}

struct Feature<'a> {
    name: &'a str,
    requested: HashSet<&'a str>,
}

struct Evidence<'a> {
    id: &'a str,
    kind: &'a str,
    label: &'static str,
    tier: Tier,
    detail: &'a str,
    url: String,
    features: Vec<&'a str>,
    targets: Vec<&'a str>,
}

struct Inventory<'a> {
    features: IndexMap<&'a str, Feature<'a>>,
    platforms: IndexMap<&'a str, &'a str>,
    evidence: Vec<Evidence<'a>>,
    counts: [usize; 3],
}

struct Cell<'a> {
    feature: &'a str,
    platform: &'a str,
    tier: Tier,
    evidence: Vec<&'a Evidence<'a>>,
}

impl<'a> Inventory<'a> {
    fn validate(data: &'a Value) -> Result<Self> {
        ensure!(
            data["format"].as_u64() == Some(1),
            "unknown platform matrix format"
        );
        let items = data["platforms"]
            .as_object()
            .filter(|m| !m.is_empty() && m.keys().all(|key| id(key)))
            .context("invalid platforms")?;
        let specs = data["features"]
            .as_object()
            .filter(|m| !m.is_empty() && m.keys().all(|key| id(key)))
            .context("invalid features")?;
        let mut platforms = IndexMap::new();
        for (key, title) in items {
            let title = title
                .as_str()
                .filter(|s| cell_text(s))
                .context("missing platform name")?;
            platforms.insert(key.as_str(), title);
        }
        let mut features = IndexMap::new();
        for (key, spec) in specs {
            let name = text(spec, "name");
            let requested = members(&spec["requested"], |s| platforms.contains_key(s))
                .filter(|_| cell_text(name))
                .with_context(|| format!("invalid feature {key}"))?;
            features.insert(
                key.as_str(),
                Feature {
                    name,
                    requested: requested.into_iter().collect(),
                },
            );
        }
        let proofs = data["evidence"]
            .as_array()
            .context("missing evidence list")?;
        let mut evidence = Vec::new();
        let mut seen = HashSet::new();
        for proof in proofs {
            ensure!(proof.is_object(), "invalid evidence");
            let name = text(proof, "id");
            ensure!(
                id(name) && seen.insert(name),
                "invalid or duplicate evidence id: {name}"
            );
            let kind = text(proof, "kind");
            let (label, tier) = match kind {
                "vendor" => ("Vendor documentation", Tier::Unqualified),
                "source" => ("In source", Tier::Unqualified),
                "compile" => ("Build checked", Tier::Compile),
                "simulator" => ("Simulator run", Tier::Tested),
                "emulator" => ("Emulator run", Tier::Tested),
                "runtime" => ("Hosted run", Tier::Tested),
                "device" => ("Device run", Tier::Tested),
                "testflight" => ("Internal TestFlight", Tier::Beta),
                "release" => ("Published", Tier::Released),
                "deployment" => ("Deployed", Tier::Released),
                _ => bail!("unknown evidence kind in {name}"),
            };
            let scope = || format!("unknown or duplicate feature/platform in {name}");
            let feature_ids = members(&proof["features"], |s| features.contains_key(s))
                .filter(|v| !v.is_empty())
                .with_context(scope)?;
            let targets = members(&proof["platforms"], |s| platforms.contains_key(s))
                .filter(|v| !v.is_empty())
                .with_context(scope)?;
            let detail = text(proof, "detail");
            ensure!(inline(detail), "missing qualification scope in {name}");
            let url = link(proof, name, kind, &feature_ids, &targets)?;
            evidence.push(Evidence {
                id: name,
                kind,
                label,
                tier,
                detail,
                url,
                features: feature_ids,
                targets,
            });
        }
        let counts = [features.len(), platforms.len(), evidence.len()];
        Ok(Self {
            features,
            platforms,
            evidence,
            counts,
        })
    }

    // A filter changes presentation only. Validate every receipt first and keep
    // the counts for the entire inventory, including an empty evidence list.
    fn select(data: &'a Value, feature: Option<&str>, platform: Option<&str>) -> SpecResult<Self> {
        let mut view = Self::validate(data).map_err(invalid)?;
        if let Some(id) = feature.filter(|s| !s.is_empty()) {
            view.features.retain(|&k, _| k == id);
            if view.features.is_empty() {
                return Err(Fatal::usage(
                    format!("unknown features: {id}"),
                    "select an id in platforms.json",
                ));
            }
        }
        if let Some(id) = platform.filter(|s| !s.is_empty()) {
            view.platforms.retain(|&k, _| k == id);
            if view.platforms.is_empty() {
                return Err(Fatal::usage(
                    format!("unknown platforms: {id}"),
                    "select an id in platforms.json",
                ));
            }
        }
        Ok(view)
    }

    fn cells(&self) -> Result<Vec<Cell<'_>>> {
        // Names, links, and IDs repeat across a rectangular view. Bound both
        // products before reserving or copying their expanded output.
        let mut budget = Budget::new(16 << 20);
        let mut cells = Vec::new();
        for (&fid, feature) in &self.features {
            for &pid in self.platforms.keys() {
                budget.charge(512 + fid.len() + pid.len(), "platform table")?;
                let tier = if feature.requested.contains(pid) {
                    Tier::Requested
                } else {
                    Tier::Unverified
                };
                cells.push(Cell {
                    feature: fid,
                    platform: pid,
                    tier,
                    evidence: Vec::new(),
                });
            }
        }
        for receipt in &self.evidence {
            let link_len = receipt.url.len() + 4 * receipt.url.matches('&').count();
            let columns: Vec<_> = receipt
                .targets
                .iter()
                .filter_map(|&id| self.platforms.get_index_of(id))
                .collect();
            if columns.is_empty() {
                continue;
            }
            for &feature in &receipt.features {
                let Some(row) = self.features.get_index_of(feature) else {
                    continue;
                };
                for &column in &columns {
                    budget.charge(256 + link_len + receipt.id.len(), "platform evidence")?;
                    let cell = &mut cells[row * self.platforms.len() + column];
                    cell.tier = cell.tier.max(receipt.tier);
                    cell.evidence.push(receipt);
                }
            }
        }
        Ok(cells)
    }

    fn markdown(&self) -> Result<String> {
        let mut table = String::from("| Feature |");
        for name in self.platforms.values() {
            table.push(' ');
            push_text(&mut table, name, true);
            table.push_str(" |");
        }
        table.push_str("\n| --- |");
        for _ in self.platforms.keys() {
            table.push_str(" --- |");
        }
        table.push('\n');
        let mut used = IndexMap::new();
        let cells = self.cells()?;
        for (feature, row) in self
            .features
            .values()
            .zip(cells.chunks_exact(self.platforms.len()))
        {
            table.push_str("| ");
            push_text(&mut table, feature.name, true);
            table.push_str(" |");
            for cell in row {
                write!(table, " {}", cell.tier.label())?;
                for (i, receipt) in cell.evidence.iter().enumerate() {
                    used.insert(receipt.id, *receipt);
                    table.push_str(if i == 0 { " (" } else { ", " });
                    write!(table, "[{}]({})", receipt.label, destination(&receipt.url))?;
                }
                if !cell.evidence.is_empty() {
                    table.push(')');
                }
                table.push_str(" |");
            }
            table.push('\n');
        }
        if !used.is_empty() {
            table.push_str("\nEvidence scope\n\n");
            for (id, receipt) in used {
                write!(table, "- [{id}]({}) ", destination(&receipt.url))?;
                push_text(&mut table, receipt.detail, false);
                table.push('\n');
            }
        }
        Ok(table)
    }
}

/// Render the canonical Markdown table or the unfiltered validation counts.
pub fn render(
    root: &Path,
    feature: Option<&str>,
    platform: Option<&str>,
    check: bool,
) -> SpecResult<String> {
    let data = read(root)?;
    let view = Inventory::select(&data, feature, platform)?;
    if check {
        let [features, platforms, evidence] = view.counts;
        return Ok(format!(
            "Checked {features} features, {platforms} platforms and {evidence} evidence records.\n"
        ));
    }
    view.markdown().map_err(invalid)
}

/// Export the selected cells, preserving feature, platform and evidence order.
pub fn report(root: &Path, feature: Option<&str>, platform: Option<&str>) -> SpecResult<Value> {
    let data = read(root)?;
    let view = Inventory::select(&data, feature, platform)?;
    let [features, platforms, evidence] = view.counts;
    let mut result = json!({
        "version": 1,
        "counts": { "features": features, "platforms": platforms, "evidence": evidence },
    });
    let mut cells = Vec::new();
    for cell in view.cells().map_err(invalid)? {
        let mut row = json!({
            "feature": cell.feature,
            "platform": cell.platform,
            "state": cell.tier.label(),
        });
        let links = cell
            .evidence
            .iter()
            .map(|proof| json!({ "kind": proof.kind, "url": proof.url }))
            .collect();
        row["evidence"] = Value::Array(links);
        cells.push(row);
    }
    result["cells"] = Value::Array(cells);
    Ok(result)
}
