//! What makes the packets of a track smaller in the file.

use alloc::{borrow::Cow, vec::Vec};

#[cfg(feature = "wavpack")]
use crate::codecs::wavpack::stripped;
use crate::{control::Cancel, error::Result, inflate};

#[derive(Debug, Clone, Default)]
pub(crate) enum Packing {
    #[default]
    Plain,
    /// Bytes that all packets begin with are left out.
    LeftOut(Vec<u8>),
    Zlib,
    /// Blocks of `WavPack` of this version without their headers.
    #[cfg(feature = "wavpack")]
    WavPack(u16),
}

impl Packing {
    /// The bytes that are left out in front of every packet.
    pub(super) fn prefix(&self) -> &[u8] {
        match self {
            Self::LeftOut(prefix) => prefix,
            _ => &[],
        }
    }

    /// The packet that was packed, `None` when it is damaged. No packet is longer than `limit`.
    pub(crate) fn unpack<'d>(&self, data: &'d [u8], limit: usize, cancel: &Cancel) -> Result<Option<Cow<'d, [u8]>>> {
        match self {
            Self::Plain => Ok(Some(Cow::Borrowed(data))),
            Self::LeftOut(prefix) => Ok(Some(Cow::Owned([prefix, data].concat()))),
            Self::Zlib => match inflate::unpack(data, limit, cancel) {
                Ok(data) => Ok(Some(Cow::Owned(data))),
                // Something as small as this grows beyond the limit only when it was damaged.
                Err(error) if error.is_damage() || error.kind() == crate::ErrorKind::LimitExceeded => Ok(None),
                Err(error) => Err(error),
            },
            #[cfg(feature = "wavpack")]
            Self::WavPack(version) => {
                let whole = stripped::unpack(data, *version).filter(|whole| whole.len() <= limit);
                Ok(whole.map(Cow::Owned))
            }
        }
    }

    /// What is left when everything is undone that does not belong to the codec.
    #[cfg(feature = "cut")]
    pub(crate) fn of_codec(&self) -> Self {
        match self {
            #[cfg(feature = "wavpack")]
            Self::WavPack(version) => Self::WavPack(*version),
            Self::Plain | Self::LeftOut(_) | Self::Zlib => Self::Plain,
        }
    }

    /// Packs a new packet like the others, `None` when that would change it.
    #[cfg(feature = "repair")]
    pub(crate) fn pack(&self, data: Vec<u8>) -> Option<Vec<u8>> {
        match self {
            Self::Plain => Some(data),
            Self::LeftOut(prefix) => data.strip_prefix(&prefix[..]).map(<[u8]>::to_vec),
            Self::Zlib => Some(inflate::pack(&data)),
            #[cfg(feature = "wavpack")]
            Self::WavPack(_) => stripped::pack(&data),
        }
    }
}
