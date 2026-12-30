//! Reading the elements of a cluster.

use super::{
    Cluster, FrameAt, MkvDemuxer,
    block::Block,
    element::{Children, Element, id, is_top_level, unsigned},
};
use crate::error::{Error, Result};

impl MkvDemuxer<'_> {
    /// One step inside a cluster.
    pub(super) fn step_cluster(&mut self, cluster: Cluster) -> Result<()> {
        let offset = self.cursor.position;
        if cluster.end.is_some_and(|end| offset >= end) {
            self.cursor.cluster = None;
            if self.goes_on(offset) {
                return self.correct_size(cluster, offset).map_or(Ok(()), Err);
            }
            return Ok(());
        }
        let element = match self.element_in_cluster(offset) {
            Ok(element) => element,
            Err(error) => {
                self.skip_damage(cluster, offset);
                return Err(error);
            }
        };
        if cluster.end.is_none() && is_top_level(element.id) {
            self.cursor.cluster = None;
            return Ok(());
        }
        if let Some(error) = self.truncated(&element) {
            if let Some(error) = self.correct_size(cluster, offset) {
                return Err(error);
            }
            self.skip_damage(cluster, offset);
            return Err(error);
        }
        let end = element
            .end
            .filter(|&end| cluster.end.is_none_or(|limit| end <= limit) && self.belongs_to_cluster(&element, end));
        let Some(end) = end else {
            if let Some(error) = self.correct_size(cluster, offset) {
                return Err(error);
            }
            self.skip_damage(cluster, offset);
            return Err(Error::Malformed {
                what: "Matroska cluster: not an element that belongs here",
                offset: offset as u64,
            });
        };
        self.cursor.position = end;
        if let Some(block) = self.as_written(&element, cluster) {
            self.cursor.position = block.end.unwrap_or(end);
            self.read_blocks(&block, cluster)?;
            return Err(Error::Malformed {
                what: "header of a Matroska block",
                offset: offset as u64,
            });
        }
        match element.id {
            id::TIMESTAMP => {
                let time = unsigned(&self.payload_in_cluster(&element)).and_then(|time| i64::try_from(time).ok());
                self.cursor.cluster = Some(Cluster {
                    time: time.unwrap_or(0),
                    ..cluster
                });
                Ok(())
            }
            _ => self.read_blocks(&element, cluster),
        }
    }

    /// Goes on in the cluster when it can be read behind the damage, else with the next one.
    fn skip_damage(&mut self, cluster: Cluster, offset: usize) {
        if !self.step_over(cluster, offset) {
            self.resynchronize(offset + 1);
        }
    }

    pub(super) fn read_blocks(&mut self, element: &Element, cluster: Cluster) -> Result<()> {
        match element.id {
            id::SIMPLE_BLOCK => self.queue_block(element, cluster.time, None, None),
            id::BLOCK_GROUP => {
                let payload = self.payload_in_cluster(element);
                let child = |id| Children::of(&payload).flatten().find(|child| child.id == id);
                let key = child(id::REFERENCE_BLOCK).is_none();
                let block = child(id::BLOCK).ok_or(Error::Malformed {
                    what: "Matroska block group without a block",
                    offset: element.offset as u64,
                })?;
                self.queue_block(&block.moved(element.start), cluster.time, Some(key), Some(*element))
            }
            _ => Ok(()),
        }
    }

    /// Unknown elements have to be skipped, but in a damaged cluster nothing sensible follows them.
    fn belongs_to_cluster(&self, element: &Element, end: usize) -> bool {
        const SILENT_TRACKS: u32 = 0x5854;
        let is_known = |id| {
            matches!(
                id,
                id::TIMESTAMP
                    | id::SIMPLE_BLOCK
                    | id::BLOCK_GROUP
                    | id::POSITION
                    | id::PREVIOUS_SIZE
                    | id::VOID
                    | id::CRC32
                    | SILENT_TRACKS
            )
        };
        is_known(element.id)
            || end == self.data.len()
            || self
                .element_in_cluster(end)
                .is_ok_and(|next| is_known(next.id) || is_top_level(next.id))
    }

    fn queue_block(
        &mut self,
        element: &Element,
        cluster_time: i64,
        key: Option<bool>,
        #[cfg_attr(
            not(feature = "rewrite"),
            expect(unused_variables, reason = "only a new file copies it")
        )]
        group: Option<Element>,
    ) -> Result<()> {
        let malformed = |what| Error::Malformed {
            what,
            offset: element.offset as u64,
        };
        let mut payload = self.payload_in_cluster(element);
        let was_damaged = self.correct_block(&mut payload);
        let block = Block::parse(&payload).ok_or_else(|| malformed("Matroska block"))?;
        let index = self
            .tracks
            .iter()
            .position(|track| u64::from(track.info.id) == block.track);
        let Some((index, track)) = index.and_then(|index| Some((index, self.tracks.get(index)?))) else {
            // a track whose description was refused has been reported already
            return if self.errors.is_empty() {
                Err(malformed("Matroska block of an unknown track"))
            } else {
                Ok(())
            };
        };
        if self.selected.is_some_and(|selected| selected != index) {
            return Ok(());
        }
        let ticks_per_frame = track
            .info
            .nominal_frame_rate
            .map_or(0.0, |rate| 1.0 / (rate * track.info.time_base.seconds(1)));
        let first = cluster_time
            .saturating_add(i64::from(block.time))
            .saturating_sub(track.delay)
            .saturating_add(self.moved_by);
        #[cfg(feature = "rewrite")]
        let group = group.filter(|_| block.frames.len() == 1);
        for (number, (start, end)) in block.frames.into_iter().enumerate() {
            self.cursor.frames.push_back(FrameAt {
                track: index,
                start: element.start + start,
                end: element.start + end,
                pts: first.saturating_add((number as f64 * ticks_per_frame) as i64),
                key: key.unwrap_or(block.key),
                #[cfg(feature = "rewrite")]
                group,
            });
        }
        if was_damaged {
            return Err(malformed("first bytes of a Matroska block"));
        }
        Ok(())
    }
}
