//! The first object of ASF, which holds all descriptions up to the sound.

use std::{ops::Range, time::Duration};

use super::{super::plan::Splice, outer::keep, read_tag};
use crate::{
    containers::asf::{
        DATA_FIELDS_BYTES,
        objects::{
            DESCRIPTION, EXTENDED_DESCRIPTION, EXTENSION, EXTENSION_BYTES, EXTENSION_MARK, FILE_PROPERTIES, Guid,
            HEADER, HEADER_BYTES, INDEX, LIBRARY, MARKERS, MEDIA_OBJECT_INDEX, METADATA, PADDING, SIGNATURE,
            TIMECODE_INDEX, TOP_BYTES, split_header,
        },
    },
    control::Cancel,
    error::{Error, Result},
    input::Input,
    problem::Problems,
    tags::{
        TagEdit,
        asf::{AsfTag, Home},
        data::{MAX_ITEMS, Parts, Shared},
        store::apply,
    },
};

/// Room for later changes in a file that is written anew.
const NEW_ROOM: usize = 1024;
/// Behind the number of objects in the first one.
const TOP_END: [u8; 2] = [1, 2];
/// Behind the mark of the object with extended ones.
const EXTENSION_NUMBER: u16 = 6;
/// Place of the size of the file in the object that describes it.
const FILE_SIZE: Range<usize> = 40..48;
/// Place of the milliseconds that times are ahead, in the same object.
const PREROLL: usize = 80;

#[derive(Debug)]
struct Object {
    name: Guid,
    /// With its header.
    data: Shared,
}

pub(super) struct AsfFile {
    place: Range<u64>,
    /// All but free room. Those with tags only keep their places.
    objects: Vec<Object>,
    extended_objects: Vec<Object>,
    pub(super) tag: AsfTag,
}

impl AsfFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        const WHAT: &str = "the description of ASF";
        let top = input.exactly(start, TOP_BYTES, WHAT)?;
        let broken = || Error::damaged("the description of ASF has a wrong length", start);
        let (_, bytes) = split_header(top).ok_or_else(broken)?;
        let place = start..start.checked_add(bytes).ok_or_else(broken)?;
        let whole = read_tag(input, &place, WHAT)?;
        let mut file = Self {
            place,
            objects: Vec::new(),
            extended_objects: Vec::new(),
            tag: AsfTag::default(),
        };
        let content = whole.part(whole.bytes().get(TOP_BYTES..).ok_or_else(broken)?);
        file.add_objects(input, &content, start + TOP_BYTES as u64, false, problems)?;
        Ok(file)
    }

    fn add_objects(
        &mut self,
        input: &Input<'_>,
        content: &Shared,
        mut offset: u64,
        is_extension: bool,
        problems: &mut Problems,
    ) -> Result<()> {
        let cancel = &input.control().cancel;
        let mut rest = content.bytes();
        while let Some((name, bytes)) = split_header(rest) {
            cancel.check()?;
            let broken = || Error::damaged("an object of ASF has a wrong length", offset);
            let bytes = usize::try_from(bytes).ok().filter(|&bytes| bytes >= HEADER_BYTES);
            let (object, behind) = bytes
                .and_then(|bytes| rest.split_at_checked(bytes))
                .ok_or_else(broken)?;
            let body = content.part(object.get(HEADER_BYTES..).unwrap_or_default());
            let place = offset + HEADER_BYTES as u64;
            let list = match name {
                EXTENDED_DESCRIPTION => Some(Home::Extended),
                METADATA => Some(Home::Metadata),
                LIBRARY => Some(Home::Library),
                _ => None,
            };
            if let Some(home) = list {
                keep(self.tag.add_attributes(home, &body, place, cancel), problems)?;
            } else if name == DESCRIPTION {
                keep(self.tag.add_descriptions(&body, place), problems)?;
            } else if name == MARKERS {
                self.tag.markers = body;
            } else if name == FILE_PROPERTIES {
                let preroll = object.get(PREROLL..).and_then(<[u8]>::first_chunk);
                self.tag.preroll = Duration::from_millis(preroll.map_or(0, |&preroll| u64::from_le_bytes(preroll)));
            } else if name == EXTENSION && !is_extension {
                let inner = content.part(object.get(EXTENSION_BYTES..).ok_or_else(broken)?);
                self.add_objects(input, &inner, offset + EXTENSION_BYTES as u64, true, problems)?;
            }
            if name != PADDING {
                let objects = if is_extension {
                    &mut self.extended_objects
                } else {
                    &mut self.objects
                };
                if objects.len() >= MAX_ITEMS {
                    return Err(Error::limit("the number of objects of ASF", MAX_ITEMS).at_offset(offset));
                }
                let data = content.part(object);
                objects.push(Object { name, data });
            }
            offset += object.len() as u64;
            rest = behind;
        }
        Ok(())
    }

    /// Puts changed marks into an object of their own. They name the place of the first packet, which moves with the end of this description.
    fn renew_markers(&mut self, end: u64, cancel: &Cancel) -> Result<()> {
        let first_packet = end + HEADER_BYTES as u64 + DATA_FIELDS_BYTES;
        let Some(body) = self.tag.render_chapters(first_packet, cancel)? else {
            return Ok(());
        };
        for objects in [&mut self.objects, &mut self.extended_objects] {
            objects.retain(|object| object.name != MARKERS);
        }
        if !body.is_empty() {
            let mut data = MARKERS.to_vec();
            data.extend(((HEADER_BYTES + body.len()) as u64).to_le_bytes());
            data.extend(body);
            self.objects.push(Object {
                name: MARKERS,
                data: data.into(),
            });
        }
        Ok(())
    }

    /// All objects but the free room, and their number.
    fn render(&self) -> Result<(Parts, u32)> {
        let extended_tags = [
            (METADATA, self.tag.render_attributes(Home::Metadata)?),
            (LIBRARY, self.tag.render_attributes(Home::Library)?),
        ];
        let (extended, _) = render_objects(&self.extended_objects, extended_tags);
        let extended_bytes = u32::try_from(extended.len())
            .map_err(|_| Error::limit("the size of the description of ASF", u32::MAX as usize))?;
        let mut extension = Parts::from(EXTENSION_MARK.to_vec());
        extension.push(&EXTENSION_NUMBER.to_le_bytes());
        extension.push(&extended_bytes.to_le_bytes());
        extension.append(&extended);
        let tags = [
            // Every file has to have it, even when it is empty.
            (EXTENSION, Some(extension)),
            (DESCRIPTION, self.tag.render_descriptions()),
            (EXTENDED_DESCRIPTION, self.tag.render_attributes(Home::Extended)?),
        ];
        Ok(render_objects(&self.objects, tags))
    }

    pub(super) fn edit(mut self, input: &mut Input<'_>, edit: &TagEdit) -> Result<Splice> {
        if self.objects.iter().any(|object| object.name == SIGNATURE) {
            return Err(Error::unsupported("changing ASF with a signature"));
        }
        apply(&mut self.tag, edit, &input.control().cancel)?;
        self.renew_markers(self.place.end, &input.control().cancel)?;
        let (objects, count) = self.render()?;
        let used = (TOP_BYTES + objects.len()) as u64;
        let room = self.place.end - self.place.start;
        if let Some(left) = room.checked_sub(used)
            && (left == 0 || left >= HEADER_BYTES as u64)
        {
            let mut data = top(room, count + u32::from(left > 0));
            data.append(&objects);
            let mut place = self.place;
            if left > 0 {
                // What stands in free room means nothing, so only its header is written.
                data.push(&PADDING);
                data.push(&left.to_le_bytes());
                place.end = place.start + data.len() as u64;
            }
            return Ok(Splice::new(place, data));
        }
        if self.has_places_behind(input)? {
            return Err(Error::unsupported("longer tags in ASF with an index of places"));
        }
        let new_room = used + (HEADER_BYTES + NEW_ROOM) as u64;
        self.tell_file_size(input.size() - self.place.end + new_room, &input.control().cancel)?;
        self.renew_markers(self.place.start + new_room, &input.control().cancel)?;
        let (objects, count) = self.render()?;
        let mut data = top(new_room, count + 1);
        data.append(&objects);
        let mut free = Parts::default();
        free.push_zeros(NEW_ROOM);
        push_object(&mut data, &PADDING, &free);
        Ok(Splice::new(self.place, data))
    }

    fn tell_file_size(&mut self, size: u64, cancel: &Cancel) -> Result<()> {
        let mut objects = self.objects.iter_mut();
        if let Some(object) = objects.find(|object| object.name == FILE_PROPERTIES) {
            let mut data = cancel.copy_of(object.data.bytes())?;
            if let Some(field) = data.get_mut(FILE_SIZE) {
                field.copy_from_slice(&size.to_le_bytes());
            }
            object.data = data.into();
        }
        Ok(())
    }

    /// Whether an index stands behind the sound that may count from the start of the file.
    fn has_places_behind(&self, input: &mut Input<'_>) -> Result<bool> {
        let mut offset = self.place.end;
        while let Some((name, bytes)) = split_header(input.up_to(offset, HEADER_BYTES)?) {
            if matches!(name, INDEX | MEDIA_OBJECT_INDEX | TIMECODE_INDEX) {
                return Ok(true);
            }
            if bytes < HEADER_BYTES as u64 {
                break;
            }
            offset = offset.saturating_add(bytes);
        }
        Ok(false)
    }
}

/// Puts new tags to the places of the old ones, because programs take the first or the last of equal names, and new kinds to the end.
fn render_objects<const N: usize>(objects: &[Object], mut tags: [(Guid, Option<Parts>); N]) -> (Parts, u32) {
    let mut out = Parts::default();
    let mut count = 0;
    for object in objects {
        if let Some((name, body)) = tags.iter_mut().find(|(name, _)| *name == object.name) {
            if let Some(body) = body.take() {
                push_object(&mut out, name, &body);
                count += 1;
            }
        } else {
            out.push_shared(&object.data);
            count += 1;
        }
    }
    for (name, body) in tags {
        if let Some(body) = body {
            push_object(&mut out, &name, &body);
            count += 1;
        }
    }
    (out, count)
}

fn top(bytes: u64, count: u32) -> Parts {
    let mut data = Parts::from(HEADER.to_vec());
    data.push(&bytes.to_le_bytes());
    data.push(&count.to_le_bytes());
    data.push(&TOP_END);
    data
}

fn push_object(out: &mut Parts, name: &Guid, body: &Parts) {
    out.push(name);
    out.push(&((HEADER_BYTES + body.len()) as u64).to_le_bytes());
    out.append(body);
}
