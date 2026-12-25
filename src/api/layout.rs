//! How a picture is stored.

/// The colours a file stores. Every form of output converts from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Color {
    /// Grey alone.
    Gray,
    /// Luma and two colour differences, as almost every colour file has.
    YCbCr,
    /// Red, green and blue as they are.
    Rgb,
    /// Cyan, magenta, yellow and black.
    Cmyk,
    /// Black, and the other three inks as luma and colour differences.
    Ycck,
}

/// How large the second and third component are beside the first. The black of
/// a four-component file has the size of the first.
///
/// The encoder writes `I420`, `I422` and `I444`, and grey.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Layout {
    /// One component.
    I400,
    /// Half as wide and half as high.
    I420,
    /// Half as wide.
    I422,
    /// Half as high.
    I440,
    /// The same size.
    I444,
    /// A quarter as wide.
    I411,
    /// Anything else, such as two chroma components of different sizes.
    Other,
}

impl Layout {
    /// The layout of components with these horizontal and vertical sampling
    /// factors, none of which is zero.
    pub(super) fn of(factors: &[(u8, u8)]) -> Self {
        let &[first, ref others @ ..] = factors else {
            return Self::Other;
        };
        let [second, third, black @ ..] = others else {
            return if others.is_empty() {
                Self::I400
            } else {
                Self::Other
            };
        };
        if second != third || black.iter().any(|&factor| factor != first) {
            return Self::Other;
        }
        let is = |across, down| second.0 * across == first.0 && second.1 * down == first.1;
        match () {
            () if is(1, 1) => Self::I444,
            () if is(2, 1) => Self::I422,
            () if is(1, 2) => Self::I440,
            () if is(2, 2) => Self::I420,
            () if is(4, 1) => Self::I411,
            () => Self::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;

    #[test]
    fn layouts_follow_the_ratios_of_the_factors() {
        let cases: [(&[(u8, u8)], Layout); 10] = [
            (&[(2, 2)], Layout::I400),
            (&[(1, 1), (1, 1)], Layout::Other),
            (&[(2, 2), (2, 2), (2, 2)], Layout::I444),
            (&[(2, 1), (1, 1), (1, 1)], Layout::I422),
            (&[(1, 2), (1, 1), (1, 1)], Layout::I440),
            (&[(2, 2), (1, 1), (1, 1)], Layout::I420),
            (&[(4, 1), (1, 1), (1, 1)], Layout::I411),
            (&[(2, 2), (1, 1), (1, 2)], Layout::Other),
            (&[(1, 1), (2, 2), (2, 2)], Layout::Other),
            (&[(2, 2), (1, 1), (1, 1), (2, 2)], Layout::I420),
        ];
        for (factors, layout) in cases {
            assert_eq!(Layout::of(factors), layout, "{factors:?}");
        }
    }
}
