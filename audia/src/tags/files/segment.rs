//! The elements of a segment of Matroska beside its clusters.

use crate::{
    containers::matroska::{
        ebml::Element,
        ids::{CLUSTER, CUES, SEEK_HEAD, is_harmless, is_top},
    },
    error::Result,
    input::Input,
};

/// Elements beside the clusters; others are not looked at.
const MAX_ELEMENTS: usize = 1 << 12;

/// Everything in front of the clusters and what the table there leads to, so that a long file need not be walked through. `None` when the table is missing, wrong or was written before the file was finished.
pub(super) fn listed(input: &mut Input<'_>, segment: Element) -> Result<Option<Vec<Element>>> {
    let end = segment.end().unwrap_or(input.size()).min(input.size());
    let mut elements = Vec::new();
    let mut position = segment.body;
    let clusters = loop {
        input.control().cancel.check()?;
        let element = match Element::read(input, position..end) {
            Ok(Some(element)) => element,
            Err(error) if !error.is_damage() => return Err(error),
            _ => return Ok(None),
        };
        if element.id == CLUSTER {
            break element.start;
        }
        let Some(next) = element.end().filter(|&next| is_harmless(element.id) && next <= end) else {
            return Ok(None);
        };
        if elements.len() == MAX_ELEMENTS {
            return Ok(None);
        }
        elements.push(element);
        position = next;
    };
    let mut is_finished = elements.iter().any(|element| element.id == CUES);
    let tables: Vec<_> = elements
        .iter()
        .filter(|element| element.id == SEEK_HEAD)
        .copied()
        .collect();
    let mut places = Vec::new();
    for table in tables {
        places.extend(table.places(input, segment.body, clusters)?);
    }
    places.sort_unstable();
    places.dedup();
    for place in places.into_iter().filter(|&place| place > clusters) {
        // Another table may be there, whose places would be missing.
        let element = match Element::read(input, place..end) {
            Ok(Some(element)) if is_top(element.id) && element.id != SEEK_HEAD => element,
            Err(error) if !error.is_damage() => return Err(error),
            _ => return Ok(None),
        };
        if element.end().is_none_or(|element| element > end) || elements.len() == MAX_ELEMENTS {
            return Ok(None);
        }
        is_finished |= element.id == CUES;
        elements.push(element);
    }
    Ok(is_finished.then_some(elements))
}

/// Everything beside the clusters, and the end when it was reached.
pub(super) fn walk(input: &mut Input<'_>, segment: Element) -> Result<(Vec<Element>, Option<u64>)> {
    let size = input.size();
    let limit = segment.end().unwrap_or(size);
    let mut elements = Vec::new();
    let mut position = segment.body;
    while position < limit.min(size) {
        input.control().cancel.check()?;
        let element = match Element::read(input, position..size) {
            Ok(Some(element)) => element,
            Err(error) if !error.is_damage() => return Err(error),
            _ => return Ok((elements, None)),
        };
        let is_known = element.id == CLUSTER || is_harmless(element.id);
        let Some(end) = element.end().filter(|&end| is_known && end <= limit.min(size)) else {
            return Ok((elements, None));
        };
        if element.id != CLUSTER {
            if elements.len() == MAX_ELEMENTS {
                return Ok((elements, None));
            }
            elements.push(element);
        }
        position = end;
    }
    Ok((elements, Some(position).filter(|&position| position == limit)))
}
