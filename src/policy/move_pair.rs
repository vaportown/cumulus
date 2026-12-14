//! A Git object may be shared by many files. Infer an exact move only
//! when its deletion and addition are both unique across the staged diff.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Pair<T> {
    #[default]
    Empty,
    Removed(T),
    Added(T),
    Matched(T, T),
    Ambiguous,
}

impl<T: Copy> Pair<T> {
    pub fn observe(&mut self, removed: bool, file: T) {
        *self = match (*self, removed) {
            (Self::Empty, true) => Self::Removed(file),
            (Self::Empty, false) => Self::Added(file),
            (Self::Removed(from), false) => Self::Matched(from, file),
            (Self::Added(to), true) => Self::Matched(file, to),
            _ => Self::Ambiguous,
        };
    }
}

#[cfg(kani)]
mod proofs {
    use super::Pair;

    #[kani::proof]
    fn one_addition_and_one_deletion_determine_the_same_move_in_either_order() {
        let (a, b): (usize, usize) = kani::any();
        let (left, right): (bool, bool) = kani::any();
        let mut forward = Pair::Empty;
        forward.observe(left, a);
        forward.observe(right, b);
        let mut reverse = Pair::Empty;
        reverse.observe(right, b);
        reverse.observe(left, a);
        assert!(forward == reverse);
        match forward {
            Pair::Matched(old, new) => {
                assert!(left != right);
                assert!((old, new) == if left { (a, b) } else { (b, a) });
            }
            Pair::Ambiguous => {
                assert!(left == right);
            }
            _ => {
                assert!(false);
            }
        }
    }

    #[kani::proof]
    fn a_third_path_precludes_a_unique_move_and_ambiguity_persists() {
        let mut pair = Pair::<usize>::Empty;
        pair.observe(kani::any(), kani::any());
        pair.observe(kani::any(), kani::any());
        pair.observe(kani::any(), kani::any());
        assert!(pair == Pair::Ambiguous);
        pair.observe(kani::any(), kani::any());
        assert!(pair == Pair::Ambiguous);
    }
}
