//! A component takes the strongest valid evidence from its repositories.
//! A statement needs evidence in every applicable component for full coverage.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
#[cfg_attr(not(kani), derive(serde::Serialize))]
#[cfg_attr(not(kani), serde(rename_all = "lowercase"))]
pub(crate) enum Coverage {
    Unpinned,
    Missing,
    Implemented,
    Verified,
}

impl Coverage {
    /// Only implementation and verification markers reach this function.
    pub fn marker(version: u64, target: u64, verify: bool, pointers_ok: bool) -> Self {
        match (version == target, verify, pointers_ok) {
            (true, true, true) => Self::Verified,
            (true, false, _) => Self::Implemented,
            _ => Self::Missing,
        }
    }

    #[cfg(not(kani))]
    pub fn label(self) -> &'static str {
        match self {
            Self::Unpinned => "unpinned",
            Self::Missing => "missing",
            Self::Implemented => "implemented",
            Self::Verified => "verified",
        }
    }
}

/// Fold one result per component, keeping the declared-component gate separate
/// from coverage of the whole statement. Repeating an observation is harmless.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub(crate) struct Scope {
    has_evidence: bool,
    unpinned: bool,
    declared_gap: bool,
}

impl Scope {
    pub fn observe(&mut self, component: Coverage) {
        self.has_evidence |= component >= Coverage::Implemented;
        self.unpinned |= component == Coverage::Unpinned;
        self.declared_gap |= matches!(component, Coverage::Missing | Coverage::Implemented);
    }

    pub fn declared_verified(self) -> bool {
        !self.declared_gap
    }

    pub fn overall(self) -> Coverage {
        if !self.has_evidence {
            Coverage::Missing
        } else if self.unpinned || self.declared_gap {
            Coverage::Implemented
        } else {
            Coverage::Verified
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn verification_requires_exact_revision_and_resolved_pointers() {
        let marker: u64 = kani::any();
        let target: u64 = kani::any();
        let verify: bool = kani::any();
        let pointers_ok: bool = kani::any();
        let level = Coverage::marker(marker, target, verify, pointers_ok);
        assert!((level == Coverage::Verified) == (marker == target && verify && pointers_ok));
        assert!((level == Coverage::Implemented) == (marker == target && !verify));
        assert!(level != Coverage::Unpinned);
    }

    #[kani::proof]
    fn merging_repositories_cannot_manufacture_verification() {
        let a: Coverage = kani::any();
        let b: Coverage = kani::any();
        let c: Coverage = kani::any();
        assert!(
            (a.max(b) == Coverage::Verified)
                == (a == Coverage::Verified || b == Coverage::Verified)
        );
        assert!(a.max(b).max(c) == c.max(b.max(a)));
    }

    #[kani::proof]
    fn declared_gaps_persist_under_every_extension() {
        let before: Scope = kani::any();
        let next: Coverage = kani::any();
        let mut after = before;
        after.observe(next);
        let in_scope = next != Coverage::Unpinned;
        assert!(
            after.declared_verified()
                == (before.declared_verified() && (!in_scope || next == Coverage::Verified))
        );
        if next != Coverage::Verified || !before.declared_verified() {
            assert!(after.overall() != Coverage::Verified);
        }
        if next == Coverage::Verified {
            assert!(
                (after.overall() == Coverage::Verified)
                    == (!before.unpinned && !before.declared_gap)
            );
        }
        let mut repeated = after;
        repeated.observe(next);
        assert!(repeated == after);
        let other: Coverage = kani::any();
        let mut reversed = before;
        reversed.observe(other);
        reversed.observe(next);
        after.observe(other);
        assert!(after == reversed);
    }
}
