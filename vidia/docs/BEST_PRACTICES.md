# Best practices

How to use the library so that it does as little work as possible, stays responsive and never harms a file. The examples are compiled by `cargo test --doc`.

## Open a file once

`MappedFile` maps the file into memory; nothing is read before it is looked at, and all operations borrow from it. Reading a file into a `Vec` instead reads all of it, also when only the container is asked for. Opening a video costs a few pages of the file in every container with an index and at most a few megabytes in the others, so there is no reason to cache what `containers::open` tells, and none to open the same file once for each question.

Keep the map only while you work with the file: another process that shortens a mapped file stops yours with a signal. Do not map files that are still being written.

`probe::Probe` answers what programs ask `ffprobe` for: container, length, bit rate, and codec, size and frame rate of every track. Damaged and strange files may lack any of them; `Probe::measure` reads all packets of a video whose container does not tell its length. Of a recording of a stream that had run for hours `duration` counts from the start of that stream, as in ffprobe, while `shown` is the time in which there is something to see, which the bit rate goes by. `probe::scanning` tells whether the video is interlaced, which takes the headers of its first pictures.

## Ask for all pictures at once

The expensive part of one picture in the middle of a video is the way to it from the key picture before. `pictures` sorts the moments, goes that way once for all moments that share it, leaves out what nothing needs, and works on several places of the video at once. A hundred calls for one picture each, or a hundred processes, do all of this a hundred times.

```no_run
use vidia::pictures::{Accuracy, Moments, PictureOptions, PictureSize, pictures};
use vidia::{Control, MappedFile, Threads};

fn thumbnails(path: &std::path::Path, control: &Control, threads: &Threads) -> vidia::Result<()> {
    let file = MappedFile::open(path)?;
    let options = PictureOptions {
        // scaling down while converting costs less than converting everything and scaling afterwards
        size: PictureSize::Within { width: 320, height: 320 },
        // the nearest key pictures are enough for a preview, and many times faster
        accuracy: Accuracy::KeyPicture,
        control: control.clone(),
        threads: threads.clone(),
        ..PictureOptions::default()
    };
    // called as soon as a picture is ready, from several threads and in any order
    pictures(&file, &Moments::Spread(100), &options, |picture| {
        if let Ok(image) = picture.image {
            println!("{}: {}x{}", picture.index, image.width(), image.height());
        }
    })
}
# let _ = thumbnails;
```

For a grid of pictures on one image there is `contact_sheet`, for black bars `find_borders`, which stops as soon as there can be none. `VideoReader` is for playing: it hands out every frame in order.

## Show progress and stop at any moment

Every long operation takes a `Control`. Keep a clone: `progress()` can be asked at any time from any thread, for example each time a window is drawn, and `cancel()` makes the operation return `Error::Cancelled` within a fraction of a second. `Progress::fraction` covers the whole operation and never falls; stage and counters are there for a line of text below the bar.

One `Control` serves one operation. For many files give each an `item` of a common one, which then shows the progress of all and stops all:

```no_run
use vidia::check::{CheckOptions, Verdict, check};
use vidia::{Control, MappedFile, Threads};

fn find_broken(paths: &[std::path::PathBuf], all: &Control) {
    let share = 1.0 / paths.len().max(1) as f64;
    let threads = Threads::of_computer();
    threads.run(paths, |path| {
        let options = CheckOptions {
            threads: threads.clone(),
            // a verdict is enough: do not look for more problems than one
            stop_early: true,
            control: all.item(share),
            ..CheckOptions::default()
        };
        let Ok(file) = MappedFile::open(path) else { return };
        match check(&file, &options) {
            Ok(report) if report.verdict == Verdict::Damaged => println!("broken: {}", path.display()),
            // cancelled, or nothing wrong was found
            _ => {}
        }
    });
}
# let _ = find_broken;
```

Do not use `Control::with_listener` to draw: the callback runs on the thread that does the work. Send a message or wake the window from it and return at once.

## Take a verdict for what it says

`Verdict::Damaged` is the only one that means that something is wrong with the file. `Unsupported` says that the library cannot judge it, and `Report::unverified` names what was not looked at or only in part (sound of many codecs, for example). Show them as such and never offer to delete a file for them. An `Err` of `check` means that no verdict was reached at all.

`Depth::Structure` reads only the container. It notices cut files and lost pieces in a fraction of the time, but no damage inside of pictures.

## Share the threads

`Threads` is a number of places that clones share. Give clones of one `Threads` to operations that run side by side: the last ones get the places of those that are done, and there are never more threads at work than places. `repair`, `trim` and `transcode` take the places that are free when they begin to decode, the others look for more while they work. Only the low level (`VideoReader::set_threads`, `EncoderConfig::threads`) counts threads by itself.

Disks that turn (and network shares) read one file at a time much faster than several. The library cannot know this; run one file at a time with several threads there.

## Cut before you encode

`trim`, `split` and `join` copy packets and take about as long as copying the file. They also start in the middle of a long file without reading the front, as far as the container has an index. `TrimOptions::container` puts the packets into an MP4 or Matroska file, which is all that a recording in MPEG-TS or an old AVI file needs to play everywhere if its codec is a common one. When a cut has to be exact, `Precision::Encoded` encodes only the pictures between it and the next key picture, for H.264 and HEVC; `Precision::Exact` hides them in MP4 without encoding anything. Only encode everything when both are refused or when the video has to become smaller.

```no_run
use std::time::Duration;
use vidia::edit::{TrimOptions, trim};
use vidia::{Control, Existing, MappedFile};

fn cut(control: &Control) -> vidia::Result<()> {
    let file = MappedFile::open("holiday.mkv")?;
    let mut options = TrimOptions::keep([Duration::from_secs(60)..Duration::from_secs(90)]);
    options.control = control.part(0.5);
    let cut = trim(&file, &options)?;
    // nothing is written yet: this is the moment to show where the part really begins
    println!("{:?}, {:?} long", cut.parts(), cut.duration());
    // the target appears under its name only when it is complete
    cut.save("scene.mkv", Existing::Keep, &control.part(0.5))
}
# let _ = cut;
```

When a video is encoded to save space, set `only_smaller`: the work stops as soon as the new video has as many bytes as the old one, instead of at its end.

## Get at subtitles and captions

`subtitles` reads a track of text and `captions` what television hides in the pictures themselves; both give the same list, which `to_srt` turns into a file. The same list, or one that `from_srt` read, becomes a track of a new MP4 or Matroska file that is made from another container. Neither decodes a picture, but both read the whole file.

```no_run
use vidia::captions::{CaptionOptions, captions};
use vidia::edit::{TrimOptions, to_srt, trim};
use vidia::{ContainerFormat, Existing, MappedFile};

fn recording_to_mkv(path: &std::path::Path) -> vidia::Result<()> {
    let file = MappedFile::open(path)?;
    let subtitles = captions(&file, &CaptionOptions::default())?;
    println!("{}", to_srt(&subtitles));
    let options = TrimOptions { container: Some(ContainerFormat::Matroska), subtitles, ..TrimOptions::default() };
    trim(&file, &options)?.save("recording.mkv", Existing::Keep, &options.control)
}
# let _ = recording_to_mkv;
```

## Say how good or how large

`Target` is the one control for all codecs. A `Quality` from 1 to 100 means about the same picture for each of them, a bit rate is that of the video alone, a file size counts the sound and everything else that is copied, and a share is one of the old video.

```no_run
use vidia::encode::{EncoderInfo, Quality, Rate, Speed};
use vidia::transcode::{Outcome, Target, TranscodeOptions, transcode};
use vidia::{Control, Existing, MappedFile, Threads};

fn shrink(target: Target, control: &Control) -> vidia::Result<()> {
    let file = MappedFile::open("holiday.mp4")?;
    let codec = "h265".parse().unwrap_or(vidia::media::VideoCodec::H264);
    let mut options = TranscodeOptions::new(codec);
    options.target = target;
    // a low quality of a video that was coarser before would make it larger
    options.never_above_source = true;
    options.speed = Speed::Balanced;
    options.threads = Threads::of_computer();
    let job = transcode(&file, &options)?;
    // nothing is written yet: the moment to show what will come out, or to leave a file alone that would hardly get smaller
    let estimate = job.estimate(&control.part(0.1))?;
    println!("about {} bytes", estimate.file_bytes);
    if estimate.new_video_bytes * 10 > estimate.old_video_bytes * 9 {
        return Ok(());
    }
    if let Outcome::Written(summary) = job.save("small.mp4", Existing::Keep, &control.part(0.9))?
        && summary.misses_target()
    {
        println!("{codec} cannot make it that small, {} bytes", summary.new_video_bytes);
    }
    Ok(())
}

fn examples(control: &Control) -> vidia::Result<()> {
    shrink(Quality::nearest(70).into(), control)?;
    // no better than 70 and no more than 2 Mbit/s
    shrink(Rate::Capped { quality: Quality::nearest(70), max_bitrate: 2_000_000 }.into(), control)?;
    shrink(Rate::Bitrate(1_500_000).into(), control)?;
    shrink(Target::FileSize(50_000_000), control)?;
    shrink(Target::ShareOfSource(0.5), control)
}

/// What a program puts into its lists.
fn list() {
    for info in EncoderInfo::all() {
        println!("{} ({}) into {:?}", info.codec, info.codec.short_name(), info.containers);
        println!("speeds {:?}, follows a bit rate: {}", info.speeds, info.obeys_bitrate);
    }
}
# let _ = (examples, list);
```

`Transcoding::estimate` encodes about 300 pictures in pieces from the whole video when only the quality is given; for a bit rate or a size the answer is known at once, which `Transcoding::expected_bytes` gives without any work. `Error::TargetTooSmall` says that sound and the rest need more than the whole file may have. A bit rate is an aim over the whole video, and `Summary::misses_target` tells when it was missed. With 150 kbit/s to 1.5 Mbit/s at 416x240 every codec came within 5 percent on a film of 12 seconds, and on clips of two seconds HEVC within 5 percent, H.264 and MPEG-4 within 7, AV1 within 9, VP9 within 12 and VP8 within 17: a key picture near the end cannot be paid back. For players that get the file at a steady pace, `TranscodeOptions::decoder_buffer` (`EncoderConfig::decoder_buffer`, `vidia encode --bitrate 2000 --decoder-buffer 4000`) codes pictures again that would come too late; `EncoderInfo::limits_buffer` tells which encoders can do that, all with a bit rate; those of graphics cards cannot. Two cases miss by more. Motion JPEG and MPEG-2 have a coarsest quality beyond which they do not go (at that size about 270 kbit/s for Motion JPEG, busy clips more; MPEG-2 goes lower). And of a picture that stands still VP8, MPEG-4 and MPEG-2 can take as little as a third to two thirds of the bits, because more of them would not make it look better.

An `encode::open` encoder takes 8 bits a sample unless `EncoderConfig::bit_depth` is set to another one of `EncoderInfo::bit_depths`, 10 with HEVC, AV1 and VP9 and 9, 10, 12, 14 or 16 with FFV1; `encode::to_yuv420(&frame, bit_depth)` brings every picture there, and an encoder refuses pictures of another depth. More chroma than 4:2:0 is kept with `EncoderConfig::sampling`, one of `EncoderInfo::samplings` (4:2:2 and 4:4:4 with Motion JPEG and FFV1), for pictures that went through `encode::to_sampling`. FFV1 also takes red, green and blue as they are (`EncoderInfo::takes_rgb`, `EncoderConfig::is_rgb`), for which `encode::to_bit_depth` changes nothing but the bits, and transparency (`EncoderInfo::takes_alpha`, `EncoderConfig::has_alpha`, chosen by `EncoderInfo::keeps_alpha`); pictures without any count as opaque then. `EncoderInfo::sampling_for` and `bit_depth_for` choose both for a picture: an encoder without loss keeps the chroma, all others get 4:2:0 unless `keeps_chroma` is asked for (`TranscodeOptions::keeps_chroma`, `vidia encode --keep-chroma`). `transcode` does all this by itself.

| Codec | Name | Containers | Follows a bit rate | Speeds that differ | Lossless | `for_old_players` | Largest picture |
|---|---|---|---|---|---|---|---|
| H.264 | `h264` | MP4, Matroska, AVI | yes | fast, balanced, slow | no | yes | 32768x32768 |
| HEVC | `hevc` | MP4, Matroska | yes | fast, balanced, slow | no | yes | 32768x32768 |
| AV1 | `av1` | MP4, Matroska, IVF | yes | fast, balanced, slow | no | no | 32768x32768 |
| VP8 | `vp8` | Matroska, MP4, IVF | yes | fast, balanced, slow | no | no | 16383x16383 |
| VP9 | `vp9` | Matroska, MP4, IVF | yes | fast, balanced, slow | no | no | 4096x32768 |
| MPEG-2 | `mpeg2video` | Matroska, MP4, AVI | yes | one | no | yes | 16383x16383 |
| MPEG-4 Part 2 | `mpeg4` | MP4, Matroska, AVI | yes | one | no | yes | 8191x8191 |
| Motion JPEG | `mjpeg` | AVI, MP4, Matroska | yes | one | no | no | 32768x32768 |
| FFV1 | `ffv1` | Matroska, AVI, MP4 | no | one | yes | no | 32768x32768 |

Every codec takes every `Speed`; one with a single speed takes the same time for all of them. H.264 and HEVC need even sizes, so `transcode` leaves out the last row or column of odd pictures; MPEG-2 cannot write a side of 4096, 8192 or 12288. `transcode` writes MP4 and Matroska only, `encode::mux` the others as well.

A program that encodes its own pictures and has its sound encoded already (AAC, Opus, FLAC or MP3) puts both into one MP4 or Matroska file: `MuxerOptions::sound` describes it, and `Muxer::write_sound` takes its packets, each with its number of samples. Write them between the pictures, never all at the end, because players read both from places near each other. `FragmentedMp4` does the same for an output that cannot go back, such as a connection to somebody who watches while the video is made.

The encoders write progressive video. Recordings of television and DVDs are often interlaced and show combs wherever something moves; `TranscodeOptions::deinterlacing` set to `WhereMarked` makes progressive pictures of those whose stream or container says so (`probe::scanning`), and `Always` of all others too. `picture_per_field` makes a picture of every field, which keeps motion as smooth as on a television for twice as many pictures. Crop and size work on the new pictures.

Programs that offered the crf of another encoder before can translate it with [results/CRF.md](results/CRF.md): the usual 23 of x264 is a quality of about 53, 28 of x265 about 50, 35 of SVT-AV1 about 53.

Pictures of 10 bits keep them when the encoder can write as many (`EncoderInfo::bit_depths`) and `for_old_players` is off; `Summary::old_bit_depth` and `bit_depth` tell what became of them. Films of high dynamic range (`ColorInfo::is_high_dynamic_range` of the track in a `Probe`, or of a frame when only the stream tells it) keep their colours with 10 bits, and the description of the screen they were made for and of the brightest light (HDR10, `VideoTrack::hdr`), wherever the old file has it; that of every scene (HDR10+) goes along into H.264, HEVC and AV1. When 8 bits are left, with VP8 and Motion JPEG, `for_old_players` or on demand (`to_standard_range`) they become usual video, which `Summary::lost_dynamic_range` tells: that looks right on every screen, but the brightest light is gone for good, so offer the codecs with 10 bits, or leave such films alone. Pictures as RGB (`Frame::to_rgb`, `to_rgb_fitted`) are always for usual screens; a program that encodes frames itself uses `ColorChange`.

## Crop without encoding

`find_borders` finds black bars or borders that never change from a few pictures. For H.264 and HEVC in MP4 and Matroska `TrimOptions::crop` then hides them by the settings of the video: that takes as long as copying the file and loses nothing, but the file does not get smaller, as the bars are still in it. `Trimmed::crop` tells what will be shown, which can be a few rows more than was asked for. Other codecs are refused; encode those with `TranscodeOptions::crop`.

## Judge an encoded video

`quality::compare_videos` (feature `quality`) tells PSNR and SSIM of a video next to its original, of all pictures together and of the worst one, and calls back for each. Pictures that `max_frame_rate` left out are only counted. Another size is an error unless `evens_sizes` is set, which scales the pictures of the new file back (`within`; not for `crop`, whose pictures show less). Videos whose times are wrong, such as bare streams, need `Pairing::Order`.

## Compare a folder of videos

`Signature::new` takes `Threads` like `pictures` does: give clones of one to all files. Keep the signatures (feature `serde`), as making them is nearly all of the work, and make all of them with the same options: `skip`, `windows`, `window_length` and `ignore_bars` belong into the key of a cache. `SignatureOptions::quick` needs less than half of the time and finds the same copies unless their start was cut off.

Clips of longer videos are found only when both sides ask for them: `SignatureOptions::clips` stores about a picture for each second beside the windows, which takes several times longer, and `CompareOptions::clips` says how much of a clip has to be in the longer video (`ClipOptions::min_match`). Signatures without these pictures can be mixed with others as long as no clips are looked for; with `CompareOptions::clips` they make `find_similar` fail instead of missing clips silently. `Signature::has_scenes` tells which files of a cache have to be read again after the user has switched the search for clips on.

```no_run
use vidia::similar::{ClipOptions, CompareOptions, Group, Signature, SignatureOptions, find_similar};
use vidia::{Control, Threads};

fn similar(paths: &[std::path::PathBuf], threads: &Threads, control: &Control) -> vidia::Result<Vec<Group>> {
    let options = SignatureOptions {
        clips: true,
        threads: threads.clone(),
        ..SignatureOptions::default()
    };
    let signatures = paths.iter().map(|path| Signature::from_path(path, &options));
    let signatures = signatures.collect::<vidia::Result<Vec<_>>>()?;
    let compare = CompareOptions {
        clips: Some(ClipOptions {
            // a clip counts when half of it is in the longer video
            min_match: 0.5,
            ..ClipOptions::default()
        }),
        ..CompareOptions::default()
    };
    find_similar(&signatures, &compare, threads, control)
}
# let _ = similar;
```

## Decode with the graphics card where it pays

With the feature `hardware`, `codecs::hardware::open` takes the place of `codecs::open`, and `VideoReader::use_hardware` does the same for a reader. It pays for long parts of large videos, not for a few pictures of many files, since opening a driver takes longer than decoding some small pictures. Give `guard::set_state_dir` a directory for notes at the start of the program, as a driver may crash the whole process: then the next start leaves that driver alone. Drop decoders before the program calls `exit`.

```rust,ignore
use vidia::{Cancel, Limits, codecs::hardware, media::Track};

fn open(track: &Track, cancel: &Cancel) -> vidia::Result<hardware::HardwareDecoder> {
    let decoder = hardware::open(track, Limits::default(), cancel, &hardware::Choice::default())?;
    if let Some(reason) = decoder.refusal() {
        eprintln!("decoding without the graphics card: {reason}");
    }
    Ok(decoder)
}
```

The driver may still refuse at any later packet, so ask `refusal` or `backend` again at the end to know who decoded. With `Choice::without_software` a refusal is an error (`Error::Unsupported`) instead, for programs that would rather do something else than decode a large video slowly.

For new files, `encode::hardware::open` (feature `encode-hardware`) and `TranscodeOptions::hardware` do the same. The graphics card encodes much faster and makes larger files of the same quality, so it fits conversions that somebody waits for, not archives.

## Keep the original until the new file is checked

No operation writes into its input, and `save` creates the target under a temporary name. With `TranscodeOptions::verify` the new file is decoded before it gets its name: when the number, the times or the size of its pictures are not what went in, `save` returns `Error::WrongResult` and an original of the same name stays. That costs little next to encoding. It does not tell whether the original was whole: compare `Summary::skipped_packets` with zero before you replace one. A repaired file has to be looked at with `check`.

A repaired file shows damaged pictures as well: `Repaired::frames_kept` counts the whole ones and `frames_flawed` the damaged ones in it, and `verified` is only set when everything decodes without an error. Set `RepairOptions::only_whole` for a file that every decoder takes without a complaint, and `keep_gaps` when its times have to stay those of the damaged one, for subtitles in a file of their own for example.

## Bound what hostile files can take

`Limits` bounds the size of pictures and packets. The defaults let every real video pass; a server that takes files from strangers should lower them to what it is willing to serve. Files with larger pictures then fail with `Error::LimitExceeded`, which is no verdict about them either.

Decoders of large pictures need memory: about 24 pictures each. `check` and `pictures` start fewer decoders when that would be more than 2 GiB for one file, but they do not know of each other, so do not work on dozens of 8K videos at once.

## Build only what you need

Every container, decoder, encoder and tool is a feature. A program that looks for broken files needs `check`, `containers` and `codecs`, but no encoders, which are most of the compile time. In debug builds decoding is many times slower; add this to `Cargo.toml` of the program:

```toml
[profile.dev.package."*"]
opt-level = 3
```
