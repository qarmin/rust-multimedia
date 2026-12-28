//! Ctrl+C stops the work like every other user of the library would stop it, so nothing half written stays behind.

use std::{process, sync::LazyLock};

use aldio::{Cancel, Control, ErrorKind};

use crate::status::Status;

static CANCEL: LazyLock<Cancel> = LazyLock::new(Cancel::default);

/// For every operation of the program.
pub(crate) fn control() -> Control {
    Control {
        cancel: CANCEL.clone(),
        ..Control::default()
    }
}

pub(crate) fn check() -> aldio::Result<()> {
    CANCEL.check()
}

pub(crate) fn is_requested() -> bool {
    CANCEL.is_cancelled()
}

pub(crate) fn is_cancelled(error: &aldio::Error) -> bool {
    error.kind() == ErrorKind::Cancelled
}

/// The first Ctrl+C asks, the second one does not wait for a disk that does not answer.
pub(crate) fn listen() -> Result<(), ctrlc::Error> {
    ctrlc::set_handler(|| {
        if is_requested() {
            process::exit(Status::Cancelled as i32);
        }
        CANCEL.cancel();
    })
}
