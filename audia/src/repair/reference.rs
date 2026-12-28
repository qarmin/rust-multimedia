use crate::{
    containers::{
        self,
        mp4::{Remains, in_plain_form, writer::Description},
    },
    control::Control,
    error::{Error, Result},
    input::Input,
    media::Track,
    source::Source,
};

/// How the sound of a good MP4 is coded, for damaged ones that the same device or program wrote with the same settings.
#[derive(Debug, Clone)]
pub struct Reference {
    pub(super) track: Track,
    pub(super) description: Description,
    /// Ticks in front of the first sample that is played.
    pub(super) start: i64,
}

impl Reference {
    /// Reads the description of the first track of sound.
    pub fn read(source: impl Source, control: &Control) -> Result<Self> {
        let mut input = Input::new(Box::new(source), control.clone());
        let start = containers::start_of(&mut input)?;
        let mut input = in_plain_form(input, start)?;
        let sound = Remains::read(&mut input, start)?.sounds.into_iter().next();
        let sound = sound.ok_or_else(|| Error::unsupported("a reference without a described track of sound"))?;
        let place = sound.entry_place.clone();
        let entry = input.exactly(
            place.start,
            (place.end - place.start) as usize,
            "the description of a codec",
        )?;
        let entry = entry.to_vec();
        let start = sound.edit.start;
        let track = sound.describe();
        Ok(Self {
            description: Description {
                entry,
                time_rate: track.time_base.denominator(),
            },
            track,
            start,
        })
    }
}
