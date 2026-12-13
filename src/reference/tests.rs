use super::*;
use serde_json::json;

#[test]
fn trace_matches_transitive_closure_on_every_five_node_dag_and_seed_set() {
    // Number vertices in topological order. Each of the ten possible
    // child-to-parent edges can be present or absent independently.
    const N: usize = 5;
    const EDGES: usize = N * (N - 1) / 2;
    let ids: [_; N] = std::array::from_fn(|i| format!("c{i}"));
    for edges in 0..1u16 << EDGES {
        let mut claims = json!({});
        let mut paths = [[false; N]; N];
        for child in (0..N).rev() {
            let mut parents = Vec::new();
            for (parent, id) in ids[..child].iter().enumerate() {
                let bit = child * (child - 1) / 2 + parent;
                if edges & (1 << bit) != 0 {
                    paths[child][parent] = true;
                    parents.push(id);
                }
            }
            claims[&ids[child]] = json!({
                "statement":"Version", "review":"Compare", "dependsOn":parents,
                "sources":[{"path":"release", "url":ids[child]}]
            });
        }
        let registry = Registry::parse(
            &json!({
                "version":1, "documents":[], "claims":claims
            })
            .to_string(),
        )
        .unwrap();
        let immediate = paths;
        // Warshall's algorithm, independent of registry order and trace().
        for k in 0..N {
            for i in 0..N {
                for j in 0..N {
                    paths[i][j] |= paths[i][k] && paths[k][j];
                }
            }
        }
        for seeds in 0..1u8 << N {
            let direct = |i: usize| seeds & (1 << i) != 0;
            let index = |id: &str| ids.iter().position(|s| s == id).unwrap();
            let rows = trace(&registry, |url| direct(index(url)));
            let expected =
                paths.map(|p| p.into_iter().enumerate().any(|(i, yes)| yes && direct(i)));
            let mut seen = [false; N];
            for row in rows {
                let i = index(&row.id);
                assert!(!seen[i]);
                assert_eq!(row.direct.len(), usize::from(direct(i)));
                let parents: Vec<_> = (0..N)
                    .filter(|&j| immediate[i][j] && (direct(j) || expected[j]))
                    .map(|j| {
                        assert!(seen[j]);
                        &ids[j]
                    })
                    .collect();
                assert!(row.via.iter().eq(parents));
                seen[i] = true;
            }
            for i in 0..N {
                assert_eq!(
                    seen[i],
                    direct(i) || expected[i],
                    "edges={edges} seeds={seeds} child={i}"
                );
            }
        }
    }
}
