//! What the bindings of every interface are made of.

/// # Safety
///
/// Every value of which all bytes are zero has to be valid.
pub(crate) unsafe trait Plain: Copy {
    /// With all fields unset, as the interfaces ask for.
    fn zeroed() -> Self {
        // SAFETY: the trait promises that zeros are valid.
        unsafe { std::mem::zeroed() }
    }
}

/// Where a field lies in a number that holds the bit fields of a structure of C.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Bits {
    start: u32,
    width: u32,
}

impl Bits {
    pub(crate) const fn new(start: u32, width: u32) -> Self {
        Self { start, width }
    }

    /// The value of the field in such a number.
    pub(crate) const fn read(self, number: u32) -> u32 {
        (number >> self.start) & (u32::MAX >> (u32::BITS - self.width))
    }

    /// The number with this field alone; bits that do not fit are lost, as in C.
    pub(crate) fn of(self, value: impl Into<u32>) -> u32 {
        (value.into() & (u32::MAX >> (u32::BITS - self.width))) << self.start
    }
}

#[cfg(test)]
mod tests {
    use super::Bits;

    #[test]
    fn fields_stay_in_their_place() {
        assert_eq!(Bits::new(0, 2).of(3_u8), 0b11);
        assert_eq!(Bits::new(4, 1).of(true), 0b1_0000);
        assert_eq!(Bits::new(8, 4).of(0x1F_u32), 0xF00);
        assert_eq!(Bits::new(0, 32).of(u32::MAX), u32::MAX);
        assert_eq!(Bits::new(8, 4).read(0xABCD), 0xB);
    }
}
