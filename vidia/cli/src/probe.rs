use std::{
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde_json::{Value, json};
use vidia::{
    Cancel, Control, Limits, MappedFile, VideoReader,
    media::{PixelAspect, Track, TrackKind},
    probe::{Probe, scanning},
};

use crate::with_causes;

pub(crate) fn run(files: &[PathBuf], as_json: bool) -> Result<ExitCode, Box<dyn Error>> {
    let mut status = ExitCode::SUCCESS;
    let mut out = io::stdout().lock();
    for path in files {
        let description = describe(path).unwrap_or_else(|error| {
            status = ExitCode::FAILURE;
            json!({ "path": path, "error": with_causes(&error) })
        });
        if as_json {
            writeln!(out, "{description}")?;
        } else {
            write_text(&mut out, path, &description)?;
        }
    }
    Ok(status)
}

fn describe(path: &Path) -> vidia::Result<Value> {
    let data = MappedFile::open(path)?;
    let probe = Probe::measure(&data, Limits::default(), &Control::default())?;
    let mut tracks: Vec<_> = probe.tracks.iter().map(|track| describe_track(track, &data)).collect();
    let place = probe.tracks.iter().position(|track| track.video().is_some());
    if let Some(video) = place.and_then(|place| tracks.get_mut(place)) {
        let scanning = scanning(&data, Limits::default(), &Control::default()).ok().flatten();
        video["scanning"] = scanning.map(|scanning| scanning.to_string()).into();
    }
    Ok(json!({
        "path": path,
        "container": probe.format.short_name(),
        "duration": probe.duration.map(|duration| duration.as_secs_f64()),
        "bitrate": probe.bitrate(),
        "tracks": tracks,
    }))
}

/// What the container says, or else the first picture.
fn pixel_aspect(track: &Track, data: &[u8]) -> Option<PixelAspect> {
    let video = track.video()?;
    video.pixel_aspect.or_else(|| {
        let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).ok()?;
        let is_same = reader.track().id == track.id;
        let (_, frame) = is_same.then(|| reader.next_frame().ok().flatten())??;
        frame.pixel_aspect
    })
}

fn describe_track(track: &Track, data: &[u8]) -> Value {
    let pixel_aspect = pixel_aspect(track, data);
    let mut description = json!({
        "id": track.id,
        "duration": track.duration.map(|duration| duration.as_secs_f64()),
        "packets": track.packet_count,
    });
    let details = match &track.kind {
        TrackKind::Video(video) => json!({
            "type": "video",
            "codec": video.codec.short_name(),
            "width": video.width,
            "height": video.height,
            "fps": track.frame_rate(),
            "bitrate": track.bitrate(),
            "rotation": video.orientation.rotation.degrees(),
            "mirrored": video.orientation.mirrored,
            "pixel_aspect": pixel_aspect.map(|aspect| format!("{}:{}", aspect.width(), aspect.height())),
        }),
        TrackKind::Audio {
            codec,
            sample_rate,
            channels,
        } => json!({
            "codec": codec.to_string(),
            "type": "audio",
            "sample_rate": sample_rate,
            "channels": channels,
        }),
        TrackKind::Other => json!({ "type": "other" }),
    };
    if let (Value::Object(description), Value::Object(details)) = (&mut description, details) {
        description.extend(details);
    }
    description
}

fn write_text(out: &mut impl Write, path: &Path, description: &Value) -> io::Result<()> {
    writeln!(out, "{}", path.display())?;
    let Value::Object(fields) = description else {
        return Ok(());
    };
    for (name, value) in fields {
        match value {
            Value::Array(tracks) => {
                for track in tracks {
                    writeln!(out, "  track: {}", one_line(track))?;
                }
            }
            _ if name == "path" => {}
            value => writeln!(out, "  {name}: {}", plain(value))?,
        }
    }
    Ok(())
}

fn one_line(track: &Value) -> String {
    let fields = track.as_object().into_iter().flatten();
    let parts: Vec<_> = fields
        .filter(|(_, value)| !value.is_null())
        .map(|(name, value)| format!("{name} {}", plain(value)))
        .collect();
    parts.join(", ")
}

fn plain(value: &Value) -> String {
    match value {
        Value::Null => "unknown".to_owned(),
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}
