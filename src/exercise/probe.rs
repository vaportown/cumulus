use super::{Case, CaseKind, EditProblem, Graph, Groups};
use crate::{
    Project,
    document::QuoteProblem,
    storage::{self, Budget, MAX_FILE},
};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::collections::BTreeSet;

/// Claims reached by a single literal edit. Each list contains sorted, unique IDs.
#[derive(Debug, Serialize)]
pub struct Probe {
    pub path: String,
    pub repository: Option<String>,
    /// Source changes and their dependents. None means the path has no source role.
    pub source: Option<Vec<String>>,
    /// Passage changes and their dependents. None means the path has no document role.
    pub document: Option<Vec<String>>,
    /// Claims whose own source selectors fail after the edit.
    pub broken: Vec<String>,
    /// Union of the source and document results.
    pub affected: Vec<String>,
}

impl Project {
    /// Try one edit in memory, using the same selectors as [Project::test_cases].
    /// Supply the exact spelling of a registered path and a unique literal match.
    /// An empty replacement deletes the match. Bound repositories supply sources only.
    /// Missing or ambiguous anchors stop the probe. It reads no case or review records.
    pub fn probe(
        &self,
        path: &str,
        before: &str,
        after: &str,
        repository: Option<&str>,
    ) -> Result<Probe> {
        ensure!(
            before.len() as u64 <= MAX_FILE && after.len() as u64 <= MAX_FILE,
            "each probe string must fit in 8 MiB"
        );
        let registry = self.registry()?;
        ensure!(
            path.len() <= 4096 && storage::validate_path(path).is_ok(),
            "unregistered path, use a repository-relative name"
        );
        let graph = Graph::new(&registry);
        let source = graph.selectors.contains_key(&(repository, path));
        let names = if repository.is_none() {
            self.probe_documents(&registry.documents, path)?
        } else {
            BTreeSet::new()
        };
        let document = names.contains(path);
        ensure!(
            source || document,
            "unregistered path in the selected repository"
        );

        let mut cases = Vec::new();
        for (kind, registered) in [(CaseKind::Source, source), (CaseKind::Document, document)] {
            if registered {
                let case = Case {
                    kind,
                    repository: repository.map(str::to_owned),
                    path: path.to_owned(),
                    before: before.to_owned(),
                    after: after.to_owned(),
                    expect: Vec::new(),
                    expect_broken: kind.is_source().then(Vec::new),
                }
                .normalize()?;
                cases.push(("probe".to_owned(), case));
            }
        }

        let mut probe = Probe {
            path: path.to_owned(),
            repository: repository.map(str::to_owned),
            source: None,
            document: None,
            broken: Vec::new(),
            affected: Vec::new(),
        };
        let groups = Groups::from([((probe.repository.clone(), probe.path.clone()), cases)]);
        // Keep the evaluation stage, but omit parser causes that can quote a
        // private marker ID or a duplicate JSON key from the proposed edit.
        let rows = self
            .evaluate_groups(&registry, &graph, groups, names)
            .map_err(|error| match error.downcast_ref::<EditProblem>() {
                Some(problem) => anyhow::anyhow!("{error}: {problem}"),
                None => match error.downcast_ref::<QuoteProblem>() {
                    Some(problem) => anyhow::anyhow!("{error}: {problem}"),
                    None => anyhow::anyhow!("{error}"),
                },
            })?;
        for row in rows {
            probe.affected.extend_from_slice(&row.affected);
            match row.kind {
                CaseKind::Source => {
                    probe.broken = row.broken.unwrap_or_default();
                    probe.source = Some(row.affected);
                }
                CaseKind::Document => probe.document = Some(row.affected),
            }
        }
        probe.affected.sort_unstable();
        probe.affected.dedup();
        Ok(probe)
    }

    // Skip Git for a source outside every document pattern. If a glob could
    // match, only the tracked names can establish whether the path has both roles.
    fn probe_documents(&self, patterns: &[String], path: &str) -> Result<BTreeSet<String>> {
        let mut work = Budget::new(1 << 30);
        for pattern in patterns {
            if pattern.contains('*') {
                work.charge(path.len() + 1, "document expansion")?;
                if !storage::glob(pattern)?.is_match(path) {
                    continue;
                }
            } else if pattern != path {
                continue;
            }
            return self.root.documents(patterns);
        }
        Ok(BTreeSet::new())
    }
}
