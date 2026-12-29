//! Finding the first cut of an environment in which something is wrong.
//!
//! The cuts are in the order they were taken. Whatever went wrong is taken to have stayed wrong,
//! so somewhere in the row the good ones end and the bad ones begin, and halving the row finds
//! the place in a few forks however many cuts there are.

/// What is known of a row of cuts so far: up to where they are good, from where they are bad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Search {
    good: usize,
    bad: usize,
}

impl Search {
    /// A row whose first cut was found good and whose last was found bad. `None` when the row is
    /// too short to have both.
    pub fn of(len: usize) -> Option<Self> {
        (len >= 2).then(|| Self {
            good: 0,
            bad: len - 1,
        })
    }

    /// The cut to look at next, or `None` when the last good one and the first bad one are
    /// neighbours.
    pub fn next(&self) -> Option<usize> {
        (self.bad - self.good > 1).then(|| self.good + (self.bad - self.good) / 2)
    }

    /// Takes in what looking at a cut found.
    pub fn found(&mut self, nth: usize, is_good: bool) {
        debug_assert!(self.good < nth && nth < self.bad);
        if is_good {
            self.good = nth
        } else {
            self.bad = nth
        }
    }

    pub fn last_good(&self) -> usize {
        self.good
    }

    pub fn first_bad(&self) -> usize {
        self.bad
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_in_every_row_is_found_and_in_few_looks() {
        for len in 2..200usize {
            for first_bad in 1..len {
                let mut search = Search::of(len).unwrap();
                let mut looks = 0;
                while let Some(nth) = search.next() {
                    search.found(nth, nth < first_bad);
                    looks += 1;
                }
                assert_eq!(search.first_bad(), first_bad);
                assert_eq!(search.last_good(), first_bad - 1);
                assert!(
                    looks <= (len - 1).ilog2() + 1,
                    "{looks} looks at {len} cuts"
                );
            }
        }
    }

    #[test]
    fn a_row_of_one_has_no_place_to_find() {
        assert_eq!(Search::of(0), None);
        assert_eq!(Search::of(1), None);
    }
}
