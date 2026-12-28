//! Libraries of drivers, opened at run time.

/// Declares `Functions`, the functions in use of one or more libraries, and how to load them. The libraries stay open as long
/// as the process runs. The signatures have to be those of the headers.
macro_rules! functions {
    (
        $($library:ident = $file:expr;)+
        { $($origin:ident $field:ident = $name:literal ($($argument:ty),*) -> $result:ty;)* }
    ) => {
        pub(super) struct Functions {
            $(pub(super) $field: unsafe extern "system" fn($($argument),*) -> $result,)*
            _libraries: Vec<libloading::Library>,
        }

        impl Functions {
            fn load() -> Result<Self, String> {
                $(let $library = $crate::hw::loading::open($file)?;)+
                Ok(Self {
                    $($field: {
                        // SAFETY: the headers declare the function with this signature.
                        let found = unsafe {
                            $origin.get::<unsafe extern "system" fn($($argument),*) -> $result>($name)
                        };
                        *found.map_err(|error| $crate::hw::loading::cannot_load($name, &error))?
                    },)*
                    _libraries: vec![$($library),+],
                })
            }
        }

        /// Loaded when they are needed for the first time.
        pub(super) fn functions() -> crate::decoders::common::error::Result<&'static Functions> {
            static FUNCTIONS: std::sync::OnceLock<Result<Functions, String>> = std::sync::OnceLock::new();
            FUNCTIONS
                .get_or_init(Functions::load)
                .as_ref()
                .map_err($crate::hw::decoder::refused)
        }
    };
}

pub(crate) use functions;

pub(crate) fn open(name: &str) -> Result<libloading::Library, String> {
    // SAFETY: what the libraries of drivers do when they are loaded asks for nothing.
    unsafe { libloading::Library::new(name) }.map_err(|error| cannot_load(name, &error))
}

/// The messages of the system often begin with the name.
pub(crate) fn cannot_load(name: &str, error: &dyn std::fmt::Display) -> String {
    let error = error.to_string();
    if error.starts_with(name) {
        format!("cannot load {error}")
    } else {
        format!("cannot load {name}: {error}")
    }
}

#[cfg(test)]
mod tests {
    use super::cannot_load;

    #[test]
    fn a_missing_library_is_named_once() {
        assert_eq!(
            cannot_load("a.so", &"a.so: no such file"),
            "cannot load a.so: no such file"
        );
        assert_eq!(cannot_load("a.so", &"not found"), "cannot load a.so: not found");
    }
}
