use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::time::{Duration, Instant};

use ffmpeg_next::{Discard, Packet, Rational, Rescale, codec, encoder, ffi, format, media};

use crate::audio::name;
use crate::decode::{absolute, probe, title};
use crate::queue::{Job, kept};
use crate::work::Cancel;
use crate::{Event, Result, Sink};

pub fn keyframes(clip: &Path, cancel: &Cancel) -> Result<Vec<f64>> {
    ffmpeg_next::init()?;
    let mut input = format::input(&absolute(clip))?;
    let video = crate::decode::video(&input).ok_or("the clip has no video")?;
    let (video, base) = (video.index(), f64::from(video.time_base()));
    let begin = crate::decode::origin(&input) as f64 / 1e6;
    for mut stream in input.streams_mut() {
        let discard = match stream.index() == video {
            true => Discard::NonKey,
            false => Discard::All,
        };
        unsafe { (*stream.as_mut_ptr()).discard = discard.into() };
    }
    let mut keys = Vec::new();
    let mut packet = Packet::empty();
    while crate::decode::next(&mut packet, &mut input).is_ok() {
        if packet.stream() == video && packet.is_key() {
            cancel.check()?;
            let time = packet.pts().or(packet.dts()).unwrap_or(0);
            keys.push(time as f64 * base - begin);
        }
    }
    Ok(keys)
}

// files with the same layout join into one file without a new encode
pub(crate) fn layout(input: &format::context::Input) -> u64 {
    let mut hasher = DefaultHasher::new();
    let video = crate::decode::video(input).map(|stream| stream.index());
    for stream in input.streams() {
        let audio = stream.parameters().medium() == media::Type::Audio;
        if !audio && Some(stream.index()) != video {
            continue;
        }
        let params = unsafe { &*stream.parameters().as_ptr() };
        let extra = match params.extradata.is_null() {
            true => &[][..],
            false => unsafe {
                std::slice::from_raw_parts(params.extradata, params.extradata_size as usize)
            },
        };
        let size = (params.width, params.height, params.format, params.profile);
        let mut channels = [0u8; 64];
        let room = channels.len();
        unsafe {
            ffi::av_channel_layout_describe(&params.ch_layout, channels.as_mut_ptr().cast(), room)
        };
        let sound = (params.sample_rate, channels);
        (stream.index(), params.codec_id as i32, size, sound, extra).hash(&mut hasher);
    }
    hasher.finish()
}

// copies the packets of the cuts one after another without a new encode, so each cut starts on a keyframe
pub fn copy(jobs: &[&Job], output: &Path, sink: Sink, cancel: &Cancel) -> Result<()> {
    ffmpeg_next::init()?;
    let mut probes = Vec::new();
    for job in jobs {
        probes.push(probe(&job.clip)?);
    }
    if probes.iter().any(|probe| probe.layout != probes[0].layout) {
        return Err("the clips differ in format".into());
    }
    let first = format::input(&absolute(&jobs[0].clip))?;
    let mut target = format::output(&absolute(output))?;
    let video = crate::decode::video(&first).ok_or("the clip has no video")?;
    let video = video.index();

    // a track goes into the file when one of the clips keeps it
    let mut streams = Vec::new();
    let mut tracks = 0;
    for stream in first.streams() {
        let audio = stream.parameters().medium() == media::Type::Audio;
        let track = audio.then_some(tracks);
        tracks += usize::from(audio);
        let keeps = |job: &&Job| track.is_some_and(|track| !job.muted.contains(&track));
        if stream.index() != video && !jobs.iter().any(keeps) {
            streams.push(None);
            continue;
        }
        let mut added = target.add_stream(encoder::find(codec::Id::None))?;
        added.set_parameters(stream.parameters());
        name(&mut added, &title(&stream));
        // the tag of one container is not valid in another
        unsafe { (*added.parameters().as_mut_ptr()).codec_tag = 0 };
        streams.push(Some(added.index()));
    }
    drop(first);
    target.write_header()?;
    let bases: Vec<Rational> = target.streams().map(|stream| stream.time_base()).collect();
    let picture = streams[video].unwrap_or(0);

    let frames = jobs.iter().zip(&probes);
    let frames = frames
        .map(|(job, probe)| kept(job, probe) * probe.fps)
        .sum::<f64>();
    let frames = frames.max(1.0) as u32;
    let started = Instant::now();
    let mut reported = started;
    let mut written = 0;
    // the last decode time of each stream of the file, and the end of the picture
    let mut last: Vec<Option<i64>> = vec![None; bases.len()];
    let mut end_of_picture = 0;
    for (job, probe) in jobs.iter().zip(&probes) {
        let mut input = format::input(&absolute(&job.clip))?;
        let rate = probe.fps;
        // the ticks of one picture in the file
        let step = (1.0 / rate / f64::from(bases[picture])).round() as i64;
        let reorder = input.stream(video).map_or(0, |stream| unsafe {
            (*stream.parameters().as_ptr()).video_delay as usize
        });
        let mut sorted = vec![None; reorder + 1];
        let mut audio = 0;
        let mut mapped = Vec::new();
        for stream in input.streams() {
            let sound = stream.parameters().medium() == media::Type::Audio;
            audio += usize::from(sound);
            let own = sound && !job.muted.contains(&(audio - 1));
            mapped.push(
                (stream.index() == video || own)
                    .then(|| streams[stream.index()])
                    .flatten(),
            );
        }
        let begin = crate::decode::origin(&input);
        // the length from the start of the picture
        let length = input
            .stream(video)
            .map_or(0.0, |stream| match stream.duration() {
                ticks if ticks > 0 => ticks as f64 * f64::from(stream.time_base()),
                _ if input.duration() > 0 => {
                    let first = match unsafe { (*input.as_ptr()).start_time } {
                        ffi::AV_NOPTS_VALUE => begin,
                        first => first,
                    };
                    (input.duration() + first - begin) as f64 / f64::from(ffi::AV_TIME_BASE)
                }
                _ => f64::INFINITY,
            });
        let (start, end) = job.cut.unwrap_or((0.0, f64::INFINITY));
        // a start on a keyframe must not fall before it
        let position = begin + ((start + 0.001) * f64::from(ffi::AV_TIME_BASE)) as i64;
        let sought = unsafe {
            ffi::av_seek_frame(input.as_mut_ptr(), -1, position, ffi::AVSEEK_FLAG_BACKWARD)
        };
        if sought < 0 && start > 0.0 {
            return Err("the clip cannot jump to the cut".into());
        }
        let begin = begin as f64 / f64::from(ffi::AV_TIME_BASE);
        let end = end.min(length);
        // a seek past the end lands on the last key frame
        if start >= end {
            return Err("the cut has no picture".into());
        }
        if !job.copy {
            sink(Event::Info("nothing to render, copying the streams".into()));
        }

        let mut origin = None;
        // the ticks of each stream of the file that this cut starts at
        let mut offsets = vec![0; bases.len()];
        let mut finished = vec![false; mapped.len()];
        let mut waiting = VecDeque::new();
        let mut held = Vec::new();
        let mut packet = Packet::empty();
        let mut previous = None;
        let mut own = 0;
        let mut late = Vec::new();
        // the end of the last picture, in decode order the last pictures come before the end of the cut
        let mut shown = end;
        let mut key = 0.0;
        while !cancel.stopped() {
            let stream = match waiting.pop_front() {
                Some(held) => {
                    packet = held;
                    packet.stream()
                }
                None => {
                    if mapped
                        .iter()
                        .zip(&finished)
                        .all(|(stream, done)| stream.is_none() || *done)
                    {
                        break;
                    }
                    match crate::decode::next(&mut packet, &mut input) {
                        Err(ffmpeg_next::Error::Eof) => break,
                        read => read?,
                    }
                    // a held packet came before the end, only new ones of a finished stream go
                    if finished.get(packet.stream()) == Some(&true) {
                        continue;
                    }
                    packet.stream()
                }
            };
            let Some(index) = mapped.get(stream).copied().flatten() else {
                continue;
            };
            let base = input
                .stream(stream)
                .map_or(Rational(1, 1), |stream| stream.time_base());
            let moment = match stream == video {
                true => packet.dts().or(packet.pts()),
                false => packet.pts().or(packet.dts()),
            };
            let time = match moment {
                Some(moment) => moment as f64 * f64::from(base) - begin,
                None if stream == video => previous.unwrap_or(-begin),
                None => -begin,
            };
            // matroska gives some files no decode times, a b-frame then does not go back before the picture before it
            let time = match (stream == video && packet.dts().is_none(), previous) {
                (true, Some(previous)) => time.max(previous),
                _ => time,
            };
            if stream == video {
                previous = Some(time);
            }
            let start = |packet: &Packet| {
                packet
                    .pts()
                    .map_or(time, |pts| pts as f64 * f64::from(base) - begin)
            };
            // a picture without a decode time can be ahead of the decode order by the reordered pictures
            let reach = match stream == video && packet.dts().is_none() {
                true => (reorder + 1) as f64 / rate,
                false => 0.0,
            };
            // the sound goes on while the last pictures show
            if time > end + reach && (stream == video || time >= shown) {
                finished[stream] = true;
                continue;
            }
            if stream == video && origin.is_none() && packet.is_key() {
                origin = Some(time);
                key = start(&packet);
                waiting.extend(held.drain(..));
                // the first picture of this cut shows where the picture before it ends
                let (lead, decoded) = match packet.pts().zip(packet.dts()) {
                    Some((pts, dts)) => ((pts - dts).rescale(base, bases[picture]), 0),
                    None => match packet.duration() {
                        0 => (0, -(reorder as i64) * step),
                        duration => (
                            0,
                            -(reorder as i64) * duration.rescale(base, bases[picture]),
                        ),
                    },
                };
                let at = match last[picture] {
                    Some(last) => (end_of_picture - lead).max(last + 1 - decoded),
                    None => 0,
                };
                let seconds = at as f64 * f64::from(bases[picture]);
                for (offset, base) in offsets.iter_mut().zip(&bases) {
                    *offset = (seconds / f64::from(*base)).round() as i64;
                }
            }
            let Some(origin) = origin else {
                if stream != video {
                    held.push(packet.clone());
                }
                continue;
            };
            let length = packet.duration() as f64 * f64::from(base);
            // the sound before the first picture does not go
            if stream != video && time + length <= origin {
                continue;
            }
            // in an open group the pictures before the keyframe lean on the group before it, which the cut leaves out
            if stream == video && start(&packet) < key - 0.001 {
                continue;
            }
            // a picture from the end on waits, it goes only when a picture before the end needs it
            if stream == video && start(&packet) > end - 0.001 {
                late.push(std::mem::replace(&mut packet, Packet::empty()));
                continue;
            }
            let ready = match stream == video {
                true => std::mem::take(&mut late),
                false => Vec::new(),
            };
            let current = std::mem::replace(&mut packet, Packet::empty());
            for mut packet in ready.into_iter().chain([current]) {
                if stream == video {
                    let length = packet.duration() as f64 * f64::from(base);
                    shown = shown.max(start(&packet) + length.max(1.0 / rate));
                }
                let shift = ((origin + begin) / f64::from(base)) as i64;
                packet.set_pts(packet.pts().map(|pts| pts - shift));
                packet.set_dts(packet.dts().map(|dts| dts - shift));
                packet.rescale_ts(base, bases[index]);
                packet.set_pts(packet.pts().map(|pts| pts + offsets[index]));
                packet.set_dts(packet.dts().map(|dts| dts + offsets[index]));
                // matroska gives the first pictures after a jump no decode time
                // they get the one that the muxer gives in a new file, after a join it would come from the clip before
                if stream == video
                    && packet.dts().is_none()
                    && let Some(pts) = packet.pts()
                {
                    let step = match packet.duration() {
                        0 => step,
                        duration => duration,
                    };
                    let empty = sorted.iter_mut().enumerate().skip(1);
                    for (slot, value) in empty.take_while(|(_, value)| value.is_none()) {
                        *value = Some(pts + (slot as i64 - reorder as i64 - 1) * step);
                    }
                    sorted[0] = Some(pts);
                    sorted.sort();
                    packet.set_dts(sorted[0]);
                }
                let dts = packet.dts().or(packet.pts());
                // the sound of the cut before can reach past its picture
                if stream != video
                    && dts.is_some_and(|dts| last[index].is_some_and(|last| dts <= last))
                {
                    continue;
                }
                last[index] = dts.or(last[index]);
                if stream == video {
                    own += 1;
                    let frame = match packet.duration() {
                        0 => step,
                        duration => duration,
                    };
                    let until = packet.pts().or(dts).unwrap_or(0) + frame;
                    end_of_picture = end_of_picture.max(until);
                }
                packet.set_stream(index);
                packet.set_position(-1);
                packet.write_interleaved(&mut target)?;
            }
            if reported.elapsed() >= Duration::from_millis(100) {
                reported = Instant::now();
                let fps = (written + own) as f32 / started.elapsed().as_secs_f32();
                sink(Event::Progress {
                    frame: (written + own).min(frames),
                    frames,
                    fps,
                });
            }
        }
        if cancel.stopped() {
            return Err("stopped".into());
        }
        if own == 0 {
            return Err("the cut has no picture".into());
        }
        written += own;
    }
    target.write_trailer()?;
    Ok(())
}
