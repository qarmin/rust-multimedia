//! Repairs the sound of MPEG-TS like a bare file of its codec and puts it back between the packets of the other streams.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, framed::write_frames};
use crate::{
    containers::{
        Demuxer,
        mpeg_ts::{TsFile, TsWriter},
        pieces::{Kind, open_stream},
    },
    error::{Error, Result},
    input::Input,
    output::Output,
};

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let file = TsFile::read(&mut input, start)?;
    let codec = file.codec();
    if codec == Kind::Dts && file.has_others() {
        return Err(Error::unsupported(
            "repairing DTS next to other streams, because silence for it cannot be written",
        ));
    }
    let [mut input, old] = input.share();
    let mut options = options.clone();
    if file.has_others() {
        options = RepairOptions {
            damaged_sound: match options.damaged_sound {
                DamagedSound::Remove => DamagedSound::Silence,
                wanted => wanted,
            },
            trim_start: false,
            trim_end: false,
            ..options
        };
    }
    let first = first_frame(open_stream(codec, file.sound(input.lend()))?)?;
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    let place = file.places();
    let sound = file.sound(input);
    let mut writer = TsWriter::new(out, old, file, first);
    writer.copy_late_tables()?;
    let output = Output::new(&mut writer, options.control.cancel.clone());
    let mut of_sound = Changes::default();
    write_frames(codec, sound, output, &options, &mut of_sound)?;
    changes.append_moved(of_sound, place);
    writer.finish()
}

fn first_frame(mut demuxer: Box<dyn Demuxer + '_>) -> Result<u64> {
    match demuxer.next_packet() {
        Ok(packet) => Ok(packet.map_or(0, |packet| packet.offset)),
        Err(error) if error.is_damage() => Ok(error.offset().unwrap_or(0)),
        Err(error) => Err(error),
    }
}
