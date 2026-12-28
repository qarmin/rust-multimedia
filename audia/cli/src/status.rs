use std::{error::Error, path::Path, process::ExitCode};

use audia::{ErrorKind, Problem};

/// How a command ended. The order is that of the exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Status {
    Good = 0,
    Damaged = 1,
    Unsupported = 2,
    Failed = 3,
    /// As a shell says it of a program that Ctrl+C has ended.
    Cancelled = 130,
}

impl Status {
    /// The status for both of two files: the lowest one that is not good.
    pub(crate) fn and(self, other: Self) -> Self {
        if self == Self::Good || other == Self::Good {
            self.max(other)
        } else {
            self.min(other)
        }
    }
}

impl From<Status> for ExitCode {
    fn from(status: Status) -> Self {
        Self::from(status as u8)
    }
}

pub(crate) fn of_error(error: &(dyn Error + 'static)) -> Status {
    match error.downcast_ref::<audia::Error>().map(audia::Error::kind) {
        Some(ErrorKind::Damaged | ErrorKind::Truncated) => Status::Damaged,
        Some(ErrorKind::Unsupported | ErrorKind::UnknownFormat | ErrorKind::LimitExceeded) => Status::Unsupported,
        Some(ErrorKind::Cancelled) => Status::Cancelled,
        _ => Status::Failed,
    }
}

/// An error with everything that caused it.
pub(crate) fn describe(error: &dyn Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message = format!("{message}: {cause}");
        source = cause.source();
    }
    message
}

#[expect(clippy::print_stderr, reason = "the place where an error is shown to the user")]
pub(crate) fn report(error: &dyn Error) {
    eprintln!("error: {}", describe(error));
}

#[expect(clippy::print_stderr, reason = "the results of the file are already on stdout")]
pub(crate) fn report_file(path: &Path, error: &dyn Error) {
    eprintln!("error: {}: {}", path.display(), describe(error));
}

#[expect(clippy::print_stderr, reason = "decoding goes on after damage, which is shown here")]
pub(crate) fn warn(problem: &Problem) {
    eprintln!("warning: {problem}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_failure_wins() {
        assert_eq!(Status::Good.and(Status::Failed), Status::Failed);
        assert_eq!(Status::Unsupported.and(Status::Damaged), Status::Damaged);
        assert_eq!(Status::Good.and(Status::Good), Status::Good);
    }

    #[test]
    fn unsupported_is_not_damage() {
        assert_eq!(of_error(&audia::Error::unsupported("x")), Status::Unsupported);
        assert_eq!(of_error(&audia::Error::damaged("x", 0)), Status::Damaged);
    }
}
