/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

/// An integer greater than zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PositiveInteger(u64);

impl PositiveInteger {
    pub(crate) fn new(value: i64) -> Option<Self> {
        u64::try_from(value)
            .ok()
            .filter(|&value| value > 0)
            .map(Self)
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_and_negative_integers() {
        assert_eq!(PositiveInteger::new(i64::MIN), None);
        assert_eq!(PositiveInteger::new(-1), None);
        assert_eq!(PositiveInteger::new(0), None);
        assert_eq!(PositiveInteger::new(1).map(PositiveInteger::get), Some(1));
        assert_eq!(
            PositiveInteger::new(i64::MAX).map(PositiveInteger::get),
            Some(i64::MAX as u64)
        );
    }
}
