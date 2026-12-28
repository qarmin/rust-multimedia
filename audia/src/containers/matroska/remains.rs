//! What a repair needs to know of a file.

use alloc::vec::Vec;

use super::{
    Frame, Head, MatroskaDemuxer, Stream,
    ebml::Element,
    ids::{CHAPTERS, is_top},
    timing::Timing,
};
use crate::{containers::Demuxer, error::Result, input::Input, media::Track};

/// Everything in front of the clusters.
#[derive(Debug, Clone)]
pub(crate) struct Description {
    pub(crate) is_webm: bool,
    pub(crate) elements: Vec<Element>,
    /// Numbers of the tracks with pictures.
    pub(crate) videos: Vec<u64>,
    /// In ticks, 0 when it is not known.
    pub(crate) duration: f64,
    /// Nanoseconds of a tick.
    pub(crate) scale: u64,
}

impl<'a> MatroskaDemuxer<'a> {
    pub(crate) fn description(&self) -> Description {
        let Head {
            is_webm,
            elements,
            videos,
            duration,
            ..
        } = &self.head;
        Description {
            is_webm: *is_webm,
            elements: elements.clone(),
            videos: videos.clone(),
            duration: *duration,
            scale: self.scale,
        }
    }

    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    /// Takes blocks of these tracks for good ones, although the description leaves them out.
    pub(crate) fn pass_over(&mut self, tracks: Vec<u64>) {
        self.undescribed = tracks;
    }

    /// Whether the file describes no track of another kind.
    pub(crate) const fn is_only_sound(&self) -> bool {
        self.is_only_sound
    }

    /// Whether the file has nothing but one track of sound.
    pub(crate) fn is_alone(&self) -> bool {
        self.is_only_sound && self.tracks().len() == 1
    }

    /// The tracks of sound with what is needed to follow them.
    pub(crate) fn streams(&self) -> impl Iterator<Item = (&Track, &Stream, &Timing)> {
        let clocks = self.walk.clocks.iter().map(|clock| &clock.timing);
        let streams = self.tracks.iter().zip(&self.streams);
        streams
            .zip(clocks)
            .map(|((track, stream), timing)| (track, stream, timing))
    }

    /// The packets of the last block.
    pub(crate) fn take_frames(&mut self) -> Vec<Frame> {
        self.walk.frames.drain(..).collect()
    }

    /// The elements behind the clusters, such as tags. Clusters whose size is not known end the search.
    #[cfg(feature = "cut")]
    pub(crate) fn tops_behind(&mut self) -> Result<Vec<Element>> {
        let mut found = Vec::new();
        let mut position = self.walk.cluster_end.unwrap_or(self.walk.position);
        loop {
            let element = match Element::read(&mut self.input, position..self.end) {
                Ok(Some(element)) => element,
                Ok(None) => break,
                Err(error) if error.is_damage() => break,
                Err(error) => return Err(error),
            };
            let Some(end) = element.end() else { break };
            if is_top(element.id) && element.id != CHAPTERS {
                found.push(element);
            }
            position = end;
        }
        Ok(found)
    }

    /// Where the next element is.
    pub(crate) const fn position(&self) -> u64 {
        self.walk.position
    }

    /// Whether bytes are missing where the last damage was, so that the block in front of it may hold foreign ones.
    pub(crate) const fn has_lost_bytes(&self) -> bool {
        self.has_lost_bytes
    }

    /// The time of the cluster in nanoseconds.
    pub(crate) fn cluster_time(&self) -> i128 {
        i128::from(self.walk.cluster_time) * i128::from(self.scale)
    }
}
