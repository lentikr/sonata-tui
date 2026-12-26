//! Map visible row numbers to backing indices without constructing an
//! identity vector or formatting offscreen entries in the common case.
pub struct Rows {
    total: usize,
    filtered: Option<Vec<usize>>,
}

impl Rows {
    pub fn new(total: usize, filtered: Option<Vec<usize>>) -> Self {
        Self {
            total: filtered.as_ref().map_or(total, Vec::len),
            filtered,
        }
    }

    pub fn len(&self) -> usize {
        self.total
    }

    pub fn window(
        &self,
        offset: usize,
        height: usize,
    ) -> impl Iterator<Item = (usize, usize)> + '_ {
        (offset..self.total)
            .take(height)
            .map(|i| (i, self.filtered.as_ref().map_or(i, |indices| indices[i])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_work_is_bounded_by_visible_rows() {
        for n in [100, 5_000, 1_000_000] {
            let rows = Rows::new(n, None);
            assert_eq!(rows.window(n - 30, 25).count(), 25);
            assert_eq!(rows.window(n - 1, 20).next(), Some((n - 1, n - 1)));
            assert_eq!(rows.window(0, 0).count(), 0);
            assert_eq!(rows.window(n + 1, 5).count(), 0);
        }
    }

    #[test]
    fn filtered_scrolling_keeps_both_absolute_indices() {
        let rows = Rows::new(10_000, Some(vec![14, 23, 780, 9752]));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows.window(2, 5).collect::<Vec<_>>(), [(2, 780), (3, 9752)]);
    }
}
