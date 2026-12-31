//! What a track holds: its handler, where its data is and which codec it has.

use super::{
    super::{
        boxes::{Boxes, FourCc, HEADER, be32, kind},
        sample_entry::{HANDLER_SOUND, HANDLER_VIDEO, is_known_sound, is_known_video},
    },
    Content, Damage, Node, distance, give_names, is_likely_from,
    names::{DINF, DREF, Level, SMHD, UNUSED, VMHD, legal},
    split::{split, tiles},
};

/// Kinds of tracks that are neither pictures nor sound.
const OTHER_HANDLERS: [FourCc; 18] = [
    *b"text", *b"sbtl", *b"subt", *b"subp", *b"clcp", *b"tmcd", *b"meta", *b"mdir", *b"hint", *b"pict", *b"auxv",
    *b"odsm", *b"sdsm", *b"ocsm", *b"url ", *b"camm", *b"musi", *b"data",
];
/// Behind the version and the count.
const DESCRIPTIONS: usize = 8;
const HANDLER_AT: usize = 8;
/// Bytes of a description of video in front of its boxes.
const VIDEO_FIELDS: usize = 78;

pub(super) fn mend_track(track: &mut Node<'_>, damage: &mut Damage) {
    let is_video = kind_of(track) == Some(HANDLER_VIDEO);
    let is_sound = kind_of(track) == Some(HANDLER_SOUND);
    if (is_video || is_sound)
        && let Some(stsd) = track.at_mut(&[kind::MDIA, kind::MINF, kind::STBL, kind::STSD])
        && let Some(new) = mend_descriptions(stsd.bytes(), is_video, damage)
    {
        stsd.content = Content::Bytes(new.into());
    }
    if let Some(handler) = kind_of(track) {
        mend_handler(track, handler, damage);
        mend_places(track, handler, damage);
    }
}

/// The handler of pictures or sound, as told by whatever is not damaged.
fn kind_of(track: &Node<'_>) -> Option<FourCc> {
    let minf = track.at(&[kind::MDIA, kind::MINF])?;
    if minf.child(VMHD).is_some() {
        return Some(HANDLER_VIDEO);
    }
    if minf.child(SMHD).is_some() {
        return Some(HANDLER_SOUND);
    }
    let handler = track.at(&[kind::MDIA, kind::HDLR]).and_then(handler_in);
    if let Some(handler) = handler.filter(|&handler| is_handler(handler)) {
        return [HANDLER_VIDEO, HANDLER_SOUND].contains(&handler).then_some(handler);
    }
    let stsd = minf.at(&[kind::STBL, kind::STSD])?;
    let name: FourCc = *stsd.bytes().get(DESCRIPTIONS + 4..)?.first_chunk()?;
    if is_known_video(name) {
        Some(HANDLER_VIDEO)
    } else {
        is_known_sound(name).then_some(HANDLER_SOUND)
    }
}

fn is_handler(name: FourCc) -> bool {
    [HANDLER_VIDEO, HANDLER_SOUND].contains(&name) || OTHER_HANDLERS.contains(&name)
}

fn handler_in(hdlr: &Node<'_>) -> Option<FourCc> {
    hdlr.bytes().get(HANDLER_AT..)?.first_chunk().copied()
}

fn mend_handler(track: &mut Node<'_>, handler: FourCc, damage: &mut Damage) {
    const EMPTY: usize = 25;
    const WHAT: &str = "hdlr box: no known kind of track";
    let Some(mdia) = track.child_mut(kind::MDIA) else {
        return;
    };
    let Some(hdlr) = mdia.child_mut(kind::HDLR) else {
        let mut hdlr = Node::leaf(kind::HDLR, vec![0; EMPTY]);
        hdlr.set(HANDLER_AT, &handler);
        mdia.put_in_front(hdlr);
        damage.note(WHAT);
        return;
    };
    let told = handler_in(hdlr);
    if told.is_some_and(|told| !is_handler(told) && is_likely_from(told, handler)) {
        hdlr.set(HANDLER_AT, &handler);
        damage.note(WHAT);
    }
}

/// Lets the data be in the file itself where the box that tells it makes no sense.
fn mend_places(track: &mut Node<'_>, handler: FourCc, damage: &mut Damage) {
    const KINDS: [FourCc; 6] = [*b"url ", *b"urn ", *b"alis", *b"rsrc", *b"cios", *b"imdt"];
    const HERE: &[u8] = b"\0\0\0\0\0\0\0\x01\0\0\0\x0Curl \0\0\0\x01";
    let Some(minf) = track.at_mut(&[kind::MDIA, kind::MINF]) else {
        return;
    };
    if minf.child(VMHD).is_none() && minf.child(SMHD).is_none() {
        // where the damage took both, only a player misses it
        let header = if handler == HANDLER_VIDEO {
            Node::leaf(VMHD, vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])
        } else {
            Node::leaf(SMHD, vec![0; 8])
        };
        if minf
            .children()
            .iter()
            .all(|child| legal(Level::Information).contains(&child.kind))
        {
            return;
        }
        minf.put_in_front(header);
    }
    let Some(dref) = minf.at_mut(&[DINF, DREF]) else {
        if minf.child(DINF).is_some() || !damage.0.is_empty() {
            let places = Node {
                kind: DINF,
                content: Content::Boxes(vec![Node::leaf(DREF, HERE)]),
            };
            if let Content::Boxes(children) = &mut minf.content {
                children.retain(|child| child.kind != DINF);
            }
            minf.put_in_front(places);
        }
        return;
    };
    let is_right = |bytes: &[u8]| {
        let entries = bytes.get(DESCRIPTIONS..).unwrap_or_default();
        let count = count_of(entries, |name| KINDS.contains(&name));
        count.is_some() && be32(bytes, 4) == count
    };
    if !is_right(dref.bytes()) {
        dref.content = Content::Bytes(HERE.into());
        damage.note("dref box: a damaged place of the data");
    }
}

/// Number of boxes that fill the region, unless one has a wrong name.
fn count_of(region: &[u8], is_right: impl Fn(FourCc) -> bool) -> Option<u32> {
    if !tiles(region) {
        return None;
    }
    let mut found = Boxes::new(region, 0).map_while(Result::ok);
    found.try_fold(0_u32, |count, entry| is_right(entry.kind).then_some(count + 1))
}

/// Corrects the tags and lengths of the nested descriptors of `esds`, ISO/IEC 14496-1 section 7.2.6, where they do not fill each other.
fn mend_stream(config: &mut Node<'_>) -> bool {
    /// Tags of the stream, the decoder, its settings and the last one.
    const TAGS: [u8; 4] = [3, 4, 5, 6];
    /// Bytes between one descriptor and the next inside of it.
    const FIELDS: [usize; 2] = [3, 13];
    const START: usize = 4;
    const MOST_CHANGES: usize = 2;
    let old = config.bytes();
    let written = |length_bytes: usize| {
        let header = 1 + length_bytes;
        let places = [
            START,
            START + header + FIELDS[0],
            START + 2 * header + FIELDS[0] + FIELDS[1],
            old.len().checked_sub(header + 1)?,
        ];
        let ends = [old.len(), places[3], places[3], old.len()];
        let mut new = old.to_vec();
        for ((tag, place), end) in TAGS.into_iter().zip(places).zip(ends) {
            let length = u8::try_from(end.checked_sub(place + header)?)
                .ok()
                .filter(|length| length >> 7 == 0)?;
            let field = new.get_mut(place..place + header)?;
            field.fill(0x80);
            *field.first_mut()? = tag;
            *field.last_mut()? = length;
        }
        Some(new)
    };
    let changes = |new: &Vec<u8>| new.iter().zip(old).filter(|(a, b)| a != b).count();
    let forms = [4, 1].into_iter().filter_map(written);
    let Some(new) = forms
        .min_by_key(changes)
        .filter(|new| (1..=MOST_CHANGES).contains(&changes(new)))
    else {
        return false;
    };
    config.content = Content::Bytes(new.into());
    true
}

/// Place of the number of lists in `hvcC`.
const LISTS_AT: usize = 22;

/// Corrects the numbers and kinds of the lists of parameter sets, ISO/IEC 14496-15 section 8.3.3. Every set tells its kind itself.
fn mend_sets(config: &mut Node<'_>) -> bool {
    let old = config.bytes().to_vec();
    // nearly always one of each kind, so a wrong number is known as well
    let Some(lists) = lists_of(&old, None).or_else(|| lists_of(&old, Some(1))) else {
        return false;
    };
    config.set(LISTS_AT, &[lists.len() as u8]);
    for (first, [kind, count]) in lists {
        config.set(first, &[kind, 0, count]);
    }
    config.bytes() != old
}

/// Where each list is, with its right kind and the number of its sets, when they fill the configuration.
fn lists_of(config: &[u8], sets: Option<u16>) -> Option<Vec<(usize, [u8; 2])>> {
    const KIND: u8 = 0x3F;
    let mut lists = Vec::new();
    let mut at = LISTS_AT + 1;
    while at < config.len() {
        let first = at;
        let &[kind, high, low] = config.get(at..)?.first_chunk()?;
        let count = sets.unwrap_or(u16::from_be_bytes([high, low]));
        at += 3;
        for _ in 0..count {
            at += 2 + usize::from(u16::from_be_bytes(*config.get(at..)?.first_chunk()?));
        }
        let told = config.get(first + 5)? >> 1 & KIND;
        lists.push((first, [kind & !KIND | told, u8::try_from(count).ok()?]));
    }
    (at == config.len() && !lists.is_empty()).then_some(lists)
}

/// Writes the list of descriptions again, `None` when nothing is wrong with it.
fn mend_descriptions(stsd: &[u8], is_video: bool, damage: &mut Damage) -> Option<Vec<u8>> {
    const WHAT: &str = "stsd box: a damaged description of the codec";
    let region = stsd.get(DESCRIPTIONS..)?;
    let count = be32(stsd, 4)?;
    let mut entries: Vec<(FourCc, &[u8])> = Vec::new();
    let mut is_changed = false;
    if tiles(region) {
        let found = Boxes::new(region, 0).map_while(Result::ok);
        entries.extend(found.map(|entry| (entry.kind, entry.payload)));
        entries.retain(|(name, _)| !UNUSED.contains(name));
        is_changed |= entries.len() != count as usize;
    } else {
        // only one can take all of the room
        entries.push((*region.get(4..)?.first_chunk()?, region.get(HEADER..)?));
        is_changed = true;
    }
    let mut new = stsd.get(..4)?.to_vec();
    new.extend((entries.len() as u32).to_be_bytes());
    for (name, payload) in entries {
        let level = if is_video { Level::VideoEntry } else { Level::SoundEntry };
        let entry = mend_entry(level, name, payload);
        is_changed |= entry.is_some();
        let old = || Node::leaf(name, payload);
        entry.unwrap_or_else(old).write(&mut new);
    }
    is_changed.then(|| {
        damage.note(WHAT);
        new
    })
}

/// Names of descriptions that have the box, the usual one first.
const fn entries_with(config: FourCc) -> &'static [FourCc] {
    match &config {
        b"avcC" => const { &[*b"avc1", *b"avc3", *b"avc2", *b"avc4"] },
        b"hvcC" => const { &[*b"hvc1", *b"hev1"] },
        b"av1C" => const { &[*b"av01"] },
        b"vpcC" => const { &[*b"vp09", *b"vp08"] },
        b"dOps" => const { &[*b"Opus"] },
        b"dfLa" => const { &[*b"fLaC"] },
        b"dac3" => const { &[*b"ac-3"] },
        b"dec3" => const { &[*b"ec-3"] },
        b"alac" => const { &[*b"alac"] },
        _ => &[],
    }
}

/// Bytes in front of the boxes of a description.
fn fields_of(level: Level, payload: &[u8]) -> usize {
    const VERSION_AT: usize = 8;
    match (level, payload.get(VERSION_AT..VERSION_AT + 2)) {
        (Level::VideoEntry, _) => VIDEO_FIELDS,
        (_, Some([0, 1])) => 44,
        (_, Some([0, 2])) => 64,
        _ => 28,
    }
}

fn mend_entry(level: Level, name: FourCc, payload: &[u8]) -> Option<Node<'_>> {
    let fields = fields_of(level, payload);
    let boxes = payload.get(fields..)?;
    let is_known = if level == Level::VideoEntry {
        is_known_video(name)
    } else {
        is_known_sound(name)
    };
    // the boxes of other codecs may be anything
    let has_config = [
        *b"avcC", *b"hvcC", *b"av1C", *b"vpcC", *b"dOps", *b"dfLa", *b"dac3", *b"dec3",
    ]
    .iter()
    .any(|&config| entries_with(config).contains(&name));
    if is_known && !has_config && &name != b"mp4v" && &name != b"mp4a" {
        return None;
    }
    let mut inner = Damage::default();
    let mut found = split(level, boxes, &mut inner);
    give_names(level, &mut found, &mut inner);
    let right = if is_known {
        name
    } else {
        let implied = found.iter().flat_map(|&(config, _)| entries_with(config));
        let implied = implied.copied().filter(|&right| is_likely_from(name, right));
        implied.min_by_key(|&right| distance(name, right))?
    };
    let mut is_changed = right != name || !inner.0.is_empty();
    let mut content = payload.get(..fields)?.to_vec();
    for (kind, payload) in found {
        let mut child = Node::leaf(kind, payload);
        is_changed |= mend_config(&mut child);
        child.write(&mut content);
    }
    is_changed.then(|| Node::leaf(right, content))
}

/// Corrects the fields of a configuration that have only one right value.
fn mend_config(config: &mut Node<'_>) -> bool {
    const LENGTH_SIZE_AT: usize = 4;
    const LENGTH_OF_THREE_BYTES: u8 = 2;
    const LENGTH_OF_FOUR_BYTES: u8 = 0xFF;
    let first = config.bytes().first().copied();
    let mut is_changed = &config.kind == b"hvcC" && mend_sets(config);
    let right = match &config.kind {
        b"avcC" => 1,
        b"av1C" => 0x81,
        b"hvcC" => first.unwrap_or(0).min(1),
        b"esds" => return mend_stream(config),
        _ => return false,
    };
    if first != Some(right) {
        config.set(0, &[right]);
        is_changed = true;
    }
    let length_size = config.bytes().get(LENGTH_SIZE_AT).map(|byte| byte & 3);
    if &config.kind == b"avcC" && length_size == Some(LENGTH_OF_THREE_BYTES) {
        config.set(LENGTH_SIZE_AT, &[LENGTH_OF_FOUR_BYTES]);
        is_changed = true;
    }
    is_changed
}
