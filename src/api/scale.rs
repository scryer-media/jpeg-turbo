//! Decoding at a part of the size.

/// The size a picture is decoded at, for
/// [`Still::with_scale`](crate::Still::with_scale). A width or height that
/// does not divide is rounded up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scale {
    /// The size of the file.
    #[default]
    Full,
    /// Half the width and half the height.
    Half,
    /// A quarter of the width and of the height.
    Quarter,
    /// An eighth of the width and of the height.
    Eighth,
}

impl Scale {
    /// What the width and the height are divided by.
    pub(super) fn divisor(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Half => 2,
            Self::Quarter => 4,
            Self::Eighth => 8,
        }
    }

    pub(super) fn of_side(self, side: u32) -> u32 {
        side.div_ceil(self.divisor())
    }
}
