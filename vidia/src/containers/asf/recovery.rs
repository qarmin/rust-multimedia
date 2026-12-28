//! Finding the header of an ASF file whose beginning is lost.

use super::{AsfDemuxer, header::Header};
use crate::{Cancel, Limits};

impl<'a> AsfDemuxer<'a> {
    /// Searches the whole file for the objects of the header and for the packets.
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        Some(Self::with_header(
            data,
            limits,
            cancel,
            Header::recover(data, limits, cancel)?,
        ))
    }
}
