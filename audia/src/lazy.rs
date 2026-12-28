//! Tables that are computed when they are needed for the first time.

#[cfg(feature = "std")]
pub(crate) use std::sync::LazyLock;

#[cfg(not(feature = "std"))]
pub(crate) use self::without_std::LazyLock;

#[cfg(not(feature = "std"))]
mod without_std {
    use alloc::boxed::Box;
    use core::ops::Deref;

    use once_cell::race::OnceBox;

    /// Without the help of a system threads cannot wait for each other, so two of them may compute the table at the same time; one result is kept.
    pub(crate) struct LazyLock<T> {
        value: OnceBox<T>,
        make: fn() -> T,
    }

    impl<T> LazyLock<T> {
        pub(crate) const fn new(make: fn() -> T) -> Self {
            Self {
                value: OnceBox::new(),
                make,
            }
        }
    }

    impl<T> Deref for LazyLock<T> {
        type Target = T;

        fn deref(&self) -> &T {
            self.value.get_or_init(|| Box::new((self.make)()))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_table_is_computed_once() {
            static TABLE: LazyLock<[f32; 2]> = LazyLock::new(|| [1.0, 2.0]);
            assert!(core::ptr::eq(&raw const *TABLE, &raw const *TABLE));
            assert_eq!(*TABLE, [1.0, 2.0]);
        }
    }
}
