//! Compare raw product markers with one target revision. A locally verified
//! statement can have a different version in another repository's index.

use super::{
    Fatal, Problem, RepoKind, SpecResult,
    check::{
        INDEX_REL, LEDGER_REL, LOCK_REL, LockData, ProductState, REPO_REL, committed_index,
        is_product_repository, load_locked_product,
    },
    find_root,
    index::{
        IndexData, build_index, is_spec_repository, load_index_file, load_spec, render_index,
        sanitized_git,
    },
    parse::parse_marker_id,
    prefix12, sha256_hex,
};
use crate::policy::coverage::{Coverage, Scope};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Component, Path, PathBuf},
};

#[derive(Default, Debug, Serialize)]
pub struct Filters {
    pub accepted: bool,
    pub critical: bool,
    pub component: Option<String>,
}

#[derive(Serialize)]
pub struct Report {
    pub ok: bool,
    components: BTreeMap<String, ComponentSummary>,
    filters: Filters,
    pin_alignment: Alignment,
    repositories: Vec<Product>,
    statements: Vec<Statement>,
    totals: Totals,
    unverified_critical: Vec<String>,
    #[serde(skip)]
    require_verified: bool,
}

#[derive(Default, Serialize)]
struct Totals {
    declared_unverified: usize,
    implemented: usize,
    missing: usize,
    total: usize,
    unverified_critical: usize,
    verified: usize,
}

#[derive(Default, Serialize)]
struct ComponentSummary {
    declared: bool,
    implemented: usize,
    missing: usize,
    repositories: Vec<String>,
    total: usize,
    unpinned: usize,
    verified: usize,
}

#[derive(Serialize)]
struct Statement {
    components: BTreeMap<String, Coverage>,
    critical: bool,
    declared_verified: bool,
    id: String,
    state: Coverage,
    status: String,
    verify: Vec<String>,
    version: u64,
}

#[derive(Serialize)]
struct Alignment {
    aligned: bool,
    commits: BTreeSet<String>,
    spec_commit: Option<String>,
    spec_sha256: String,
}

#[derive(Serialize)]
struct Product {
    #[serde(flatten)]
    lock: LockData,
    components: Vec<String>,
    name: String,
    path: String,
    pin_drift: Vec<String>,
    #[serde(skip)]
    evidence: BTreeMap<String, Evidence>,
}

struct Evidence {
    state: Coverage,
    locations: Vec<String>,
}

struct Target {
    index: IndexData,
    commit: Option<String>,
    digest: String,
}

fn matching_head(root: &Path, index: &[u8]) -> Option<String> {
    let head = sanitized_git(root)
        .args(["rev-parse", "--verify", "HEAD^{commit}"])
        .output()
        .ok()?;
    if !head.status.success() {
        return None;
    }
    let commit = std::str::from_utf8(&head.stdout).ok()?.trim();
    (committed_index(root, commit)? == index).then(|| commit.to_owned())
}

impl Target {
    fn build(root: &Path) -> SpecResult<Self> {
        let spec = load_spec(root)?;
        let malformed: Vec<_> = spec
            .problems
            .iter()
            .filter(|p| p.malformed)
            .cloned()
            .collect();
        if !malformed.is_empty() {
            return Err(Fatal::many(malformed));
        }
        let disk = root.join("index.json");
        let recorded = disk
            .is_file()
            .then(|| load_index_file(&disk, "index.json"))
            .transpose()?;
        let baseline = recorded.as_ref().map(|(_, index)| index);
        let (index, problems) = build_index(&spec, baseline, false, baseline);
        if !problems.is_empty() {
            return Err(Fatal::many(problems));
        }
        let raw = render_index(&index);
        Ok(Self {
            index,
            digest: sha256_hex(raw.as_bytes()),
            commit: matching_head(root, raw.as_bytes()),
        })
    }

    fn select(cwd: &Path, explicit: Option<&Path>) -> SpecResult<Option<Self>> {
        if let Some(arg) = explicit {
            let root = cwd.join(arg);
            if !is_spec_repository(&root) {
                return Err(Fatal::usage(
                    format!("\"{}\" is not a vapor-spec repository", arg.display()),
                    "pass a directory containing glossary.md and components.json",
                ));
            }
            return Self::build(&root).map(Some);
        }
        match find_root(cwd) {
            Some((root, RepoKind::Spec)) => Self::build(&root).map(Some),
            _ => Ok(None),
        }
    }
}

// Keep the caller's spelling in output and use canonical paths for identity.
struct Input {
    root: PathBuf,
    display: String,
    name: String,
}

fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for item in path.components() {
        match item {
            Component::CurDir => {}
            Component::ParentDir if result.file_name().is_some() => {
                result.pop();
            }
            Component::ParentDir if result.has_root() => {}
            _ => result.push(item.as_os_str()),
        }
    }
    if result.as_os_str().is_empty() {
        result.push(".");
    }
    result
}

fn relative(path: &Path, cwd: &Path) -> String {
    let common = path
        .components()
        .zip(cwd.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut result = PathBuf::new();
    for _ in cwd.components().skip(common) {
        result.push("..");
    }
    result.extend(path.components().skip(common));
    normalized(&result).display().to_string()
}

fn inputs(cwd: &Path, paths: &[PathBuf]) -> SpecResult<Vec<Input>> {
    if paths.is_empty() {
        return Err(Fatal::usage(
            "rollup needs at least one product repository",
            "pass one or more product repository directories",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut counts = BTreeMap::<String, usize>::new();
    let mut result = Vec::new();
    for path in paths {
        let root = cwd.join(path);
        let display = normalized(path).display().to_string();
        if !is_product_repository(&root) {
            return Err(Fatal::one(Problem::new(
                &display,
                1,
                format!("\"{display}\" has no .spec directory"),
                "pass a product repository after cumulus spec sync",
            )));
        }
        let real = root.canonicalize().map_err(|e| {
            Fatal::one(Problem::new(
                &display,
                1,
                e.to_string(),
                "pass a readable product repository",
            ))
        })?;
        if !seen.insert(real) {
            return Err(Fatal::usage(
                format!("repository \"{}\" is listed more than once", path.display()),
                "list each product repository once",
            ));
        }
        let name = normalized(&root)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| display.clone());
        *counts.entry(name.clone()).or_default() += 1;
        result.push(Input {
            root,
            display,
            name,
        });
    }
    for entry in &mut result {
        if counts[&entry.name] > 1 {
            entry.name = relative(&normalized(&entry.root), cwd);
        }
    }
    Ok(result)
}

fn read_product(root: &Path) -> SpecResult<(LockData, ProductState)> {
    if root.join(".spec").is_symlink() {
        return Err(Fatal::one(Problem::new(
            ".spec",
            1,
            "the spec directory is a symlink",
            "use a local copy of the pinned specification",
        )));
    }
    for rel in [LOCK_REL, INDEX_REL, REPO_REL, LEDGER_REL] {
        if let Ok(meta) = root.join(rel).symlink_metadata()
            && (!meta.is_file() || meta.len() > crate::storage::MAX_FILE)
        {
            return Err(Fatal::one(Problem::new(
                rel,
                1,
                "expected a regular file up to 8 MiB",
                "check the pinned specification inputs",
            )));
        }
    }
    load_locked_product(root)
}

/// A product's local status is relative to its own pin. Re-evaluate each
/// marker against the target before merging evidence from peer repositories.
fn product(input: Input, target: &mut Option<Target>) -> SpecResult<Product> {
    let (lock, state) = read_product(&input.root).map_err(|mut error| {
        for problem in &mut error.problems {
            if !problem.file.starts_with('<') {
                problem.file = format!("{}/{}", input.display, problem.file);
            }
        }
        error
    })?;
    let target = target.get_or_insert_with(|| Target {
        index: state.index,
        commit: Some(lock.commit.clone()),
        digest: lock.sha256.clone(),
    });
    let mut evidence = BTreeMap::<String, Evidence>::new();
    for marker in state.scan.markers {
        let verify = match marker.verb.as_str() {
            "verify" => true,
            "impl" => false,
            _ => continue,
        };
        let Ok((id, version)) = parse_marker_id(&marker.inner) else {
            continue;
        };
        let Some(statement) = target.index.statements.get(id) else {
            continue;
        };
        let valid = state.pointer_failures.get(id).is_none_or(Vec::is_empty);
        let level = Coverage::marker(version, statement.version, verify, valid);
        if level == Coverage::Missing {
            continue;
        }
        let proof = evidence.entry(id.to_owned()).or_insert_with(|| Evidence {
            state: level,
            locations: Vec::new(),
        });
        proof.state = proof.state.max(level);
        if level == Coverage::Verified {
            proof
                .locations
                .push(format!("{}:{}:{}", input.name, marker.path, marker.line));
        }
    }
    Ok(Product {
        lock,
        components: state.cfg.components,
        name: input.name,
        path: input.display,
        pin_drift: Vec::new(),
        evidence,
    })
}

fn alignment(target: Target, products: &mut [Product]) -> (IndexData, Alignment) {
    let commits: BTreeSet<_> = products.iter().map(|p| p.lock.commit.clone()).collect();
    let mut aligned = true;
    for product in products {
        let pin = &product.lock;
        let reason = if let Some(commit) = &target.commit
            && pin.commit != *commit
        {
            format!(
                "pins commit {} while target spec is {}",
                prefix12(&pin.commit),
                prefix12(commit)
            )
        } else if pin.sha256 != target.digest {
            format!(
                "pins index sha256 {} while target spec is {}",
                prefix12(&pin.sha256),
                prefix12(&target.digest)
            )
        } else if commits.len() > 1 {
            let others = commits
                .iter()
                .filter(|s| *s != &pin.commit)
                .map(|s| prefix12(s))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "pins commit {} while peer repositories pin {others}",
                prefix12(&pin.commit)
            )
        } else {
            continue;
        };
        aligned = false;
        product.pin_drift.push(reason);
    }
    (
        target.index,
        Alignment {
            aligned,
            commits,
            spec_commit: target.commit,
            spec_sha256: target.digest,
        },
    )
}

/// Compare repositories in the supplied order. An explicit specification wins
/// over one enclosing `cwd`. Outside a specification, the first pin is the target.
pub fn compute(
    cwd: &Path,
    spec_root: Option<&Path>,
    repos: &[PathBuf],
    filters: Filters,
    require_verified: bool,
) -> SpecResult<Report> {
    let inputs = inputs(cwd, repos)?;
    let mut target = Target::select(cwd, spec_root)?;
    let mut products = inputs
        .into_iter()
        .map(|entry| product(entry, &mut target))
        .collect::<SpecResult<Vec<_>>>()?;
    let target = target.ok_or_else(|| {
        Fatal::usage(
            "no target specification",
            "pass at least one product repository",
        )
    })?;
    let (index, pin_alignment) = alignment(target, &mut products);
    if let Some(component) = &filters.component
        && !index.components.contains_key(component)
    {
        let names = index
            .components
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Fatal::usage(
            format!("unknown component \"{component}\""),
            format!("choose one of: {names}"),
        ));
    }

    let selected = |name: &str| match filters.component.as_deref() {
        Some(single) => name == single,
        None => !matches!(name, "guides" | "spec"),
    };
    let mut holders = BTreeMap::<&str, Vec<&Product>>::new();
    let mut components = BTreeMap::new();
    for name in index.components.keys().filter(|name| selected(name)) {
        let group: Vec<_> = products
            .iter()
            .filter(|repo| repo.components.contains(name))
            .collect();
        components.insert(
            name.clone(),
            ComponentSummary {
                declared: !group.is_empty(),
                repositories: group.iter().map(|r| r.name.clone()).collect(),
                ..Default::default()
            },
        );
        holders.insert(name, group);
    }
    let mut totals = Totals::default();
    let mut statements = Vec::new();
    let mut unverified_critical = Vec::new();
    for (id, rule) in &index.statements {
        if rule.status == "retired"
            || (filters.critical && !rule.critical)
            || (filters.accepted && rule.status != "accepted")
        {
            continue;
        }
        let mut per_component = BTreeMap::new();
        let mut scope = Scope::default();
        let mut locations = Vec::new();
        let mut seen = BTreeSet::new();
        for name in &rule.applies {
            let Some(summary) = components.get_mut(name) else {
                continue;
            };
            if per_component.contains_key(name) {
                continue;
            }
            let mut best = Coverage::Unpinned;
            for repo in &holders[name.as_str()] {
                let proof = repo.evidence.get(id);
                best = best.max(proof.map_or(Coverage::Missing, |x| x.state));
                if let Some(proof) = proof {
                    for loc in &proof.locations {
                        if seen.insert(loc) {
                            locations.push(loc.clone());
                        }
                    }
                }
            }
            per_component.insert(name.clone(), best);
            scope.observe(best);
            summary.total += 1;
            match best {
                Coverage::Unpinned => summary.unpinned += 1,
                Coverage::Verified => summary.verified += 1,
                Coverage::Implemented => summary.implemented += 1,
                Coverage::Missing => summary.missing += 1,
            }
        }
        if per_component.is_empty() {
            continue;
        }
        if !scope.declared_verified() {
            totals.declared_unverified += 1;
        }
        let state = scope.overall();
        if rule.critical && state != Coverage::Verified {
            unverified_critical.push(id.clone());
        }
        match state {
            Coverage::Verified => totals.verified += 1,
            Coverage::Implemented => totals.implemented += 1,
            Coverage::Missing | Coverage::Unpinned => totals.missing += 1,
        }
        statements.push(Statement {
            components: per_component,
            critical: rule.critical,
            declared_verified: scope.declared_verified(),
            id: id.clone(),
            state,
            status: rule.status.clone(),
            verify: locations,
            version: rule.version,
        });
    }
    components.retain(|_, stats| stats.total > 0 || stats.declared || filters.component.is_some());
    totals.total = statements.len();
    totals.unverified_critical = unverified_critical.len();
    Ok(Report {
        ok: !require_verified || totals.declared_unverified == 0,
        components,
        filters,
        pin_alignment,
        repositories: products,
        statements,
        totals,
        unverified_critical,
        require_verified,
    })
}

impl fmt::Display for Report {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.repositories.len();
        let noun = if n == 1 { "repository" } else { "repositories" };
        if self.pin_alignment.aligned {
            let label = prefix12(
                self.pin_alignment
                    .commits
                    .first()
                    .unwrap_or(&self.pin_alignment.spec_sha256),
            );
            writeln!(out, "pins: aligned at {label} ({n} {noun})")?;
        } else {
            writeln!(out, "pins: drift across {n} {noun}")?;
            for repo in &self.repositories {
                for reason in &repo.pin_drift {
                    writeln!(out, "  {}: {reason}", repo.name)?;
                }
            }
        }
        let t = &self.totals;
        writeln!(
            out,
            "statements: {} total, {} verified, {} implemented, {} missing ({} unverified critical)",
            t.total, t.verified, t.implemented, t.missing, t.unverified_critical
        )?;
        if let Some(width) = self.components.keys().map(|c| c.chars().count()).max() {
            writeln!(out, "components:")?;
            for (name, c) in &self.components {
                if c.declared {
                    writeln!(
                        out,
                        "  {name:width$}  {}/{} verified, {} implemented, {} missing  ({})",
                        c.verified,
                        c.total,
                        c.implemented,
                        c.missing,
                        c.repositories.join(", ")
                    )?;
                } else {
                    writeln!(
                        out,
                        "  {name:width$}  0/{} verified, {} unpinned",
                        c.total, c.unpinned
                    )?;
                }
            }
        }
        if t.unverified_critical > 0 {
            let heading = if self.filters.critical {
                "unverified statements"
            } else {
                "unverified critical"
            };
            writeln!(out, "{heading} ({}):", t.unverified_critical)?;
            for s in self
                .statements
                .iter()
                .filter(|s| s.critical && s.state != Coverage::Verified)
            {
                write!(out, "  {}", s.id)?;
                if s.version != 1 {
                    write!(out, "+{}", s.version)?;
                }
                let summary = s
                    .components
                    .iter()
                    .map(|(key, level)| format!("{key}: {}", level.label()))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(out, "  {summary}")?;
            }
        }
        if self.require_verified {
            if self.ok {
                writeln!(out, "passed")?;
            } else {
                let count = t.declared_unverified;
                let noun = if count == 1 {
                    "statement is"
                } else {
                    "statements are"
                };
                writeln!(
                    out,
                    "failed: {count} {noun} unverified in declared components"
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::policy::coverage::{Coverage, Scope};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn component_matrix_agrees_with_set_queries(
            rows in prop::collection::vec(prop::collection::vec(0u8..4, 0..10), 0..32),
        ) {
            let mut total = Scope::default();
            for row in &rows {
                let state = row.iter().map(|n| match n {
                    1 => Coverage::Implemented,
                    2 => Coverage::Verified,
                    _ => Coverage::Missing,
                }).max().unwrap_or(Coverage::Unpinned);
                total.observe(state);
            }
            let all_verified = !rows.is_empty() && rows.iter().all(|r| r.contains(&2));
            let declared = rows.iter().filter(|r| !r.is_empty()).all(|r| r.contains(&2));
            let some = rows.iter().flatten().any(|n| [1, 2].contains(n));
            prop_assert_eq!(total.declared_verified(), declared);
            prop_assert_eq!(total.overall() == Coverage::Verified, all_verified);
            prop_assert_eq!(total.overall() == Coverage::Implemented, !all_verified && some);
            prop_assert_eq!(total.overall() == Coverage::Missing, !some);
        }
    }
}
