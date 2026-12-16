use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ffmpeg_next::format::Pixel;
use ffmpeg_next::{ffi, frame};

use crate::blend::Blend;
use crate::budget;
use crate::color::Grade;
use crate::compose::Scaler;
use crate::config::{self, Blending, Config, Engine, Interpolation, Masking};
use crate::decode::{Ahead, Decoder, Meta};
use crate::encode::Spare;
use crate::hardware;
use crate::mask::{self, Gray};
use crate::rife::Rife;
use crate::segments::{Made, Segments};
use crate::svp::{Clip, Frame, Options, Shape, Svp};
use crate::work::{Cancel, Follow};
use crate::{Event, Result, Sink, weights};

#[derive(Clone, Copy)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub fps: (i64, i64),
    pub frames: i32,
}

impl Info {
    pub(crate) fn number(&self, seconds: f64) -> i32 {
        let fps = self.fps.0 as f64 / self.fps.1 as f64;
        ((seconds * fps).round() as i32).clamp(0, self.frames - 1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fused {
    None,
    Cpu,
    Gpu,
}

enum Feed {
    File(Box<Mutex<Segments>>),
    Plain(Box<Ahead>),
    Host {
        derived: Option<Clip>,
        input: Arc<Clip>,
        svp: Arc<Svp>,
        source: Arc<Clip>,
    },
}

pub struct Graph {
    feed: Feed,
    blend: Option<Blend>,
    grade: Option<Grade>,
    scaler: Scaler,
    follow: Follow,
    pub(crate) meta: Meta,
    pub info: Info,
}

pub struct Plan {
    pub pre: Option<u32>,
    pub fps: u32,
    pub interpolate: bool,
    pub blended: bool,
    pub weights: Vec<f64>,
}

impl Plan {
    pub fn new(source_fps: f64, config: &Config) -> Self {
        let Config {
            pre,
            interpolation,
            blending,
            ..
        } = config;
        let pre = Some(pre.fps.at(source_fps)).filter(|fps| {
            pre.enabled
                && f64::from(*fps) > source_fps
                && !(interpolation.enabled && interpolation.engine == Engine::Rife)
        });
        let source_fps = pre.map_or(source_fps, f64::from);
        let fps = interpolation.fps.at(source_fps);
        let interpolate = interpolation.enabled && f64::from(fps) > source_fps;
        let middle_fps = if interpolate {
            f64::from(fps)
        } else {
            source_fps
        };
        let blended = blending.enabled && f64::from(blending.fps) < middle_fps;
        let weights = match blended {
            true => weights::plan(middle_fps, blending),
            false => vec![1.0],
        };
        Self {
            pre,
            fps,
            interpolate,
            blended,
            weights,
        }
    }

    pub fn output(&self, source: (i64, i64), config: &Config) -> (i64, i64) {
        match (self.blended, self.interpolate, self.pre) {
            (true, _, _) => (i64::from(config.blending.fps), 1),
            (_, true, _) => (i64::from(self.fps), 1),
            (_, _, Some(pre)) => (i64::from(pre), 1),
            _ => source,
        }
    }

    pub fn plain(&self, config: &Config) -> bool {
        !config.dedup.enabled && self.pre.is_none() && !self.interpolate
    }
}

// a config that changes no frame lets the streams be copied
pub fn lossless(source_fps: f64, config: &Config) -> bool {
    let plan = Plan::new(source_fps, config);
    let untouched = !plan.interpolate && !plan.blended && plan.pre.is_none();
    let output = &config.output;
    let plain = output.options.is_empty() && output.audio == config::Audio::Separate;
    let plain = plain && output.target == config::Target::Quality;
    untouched && plain && !config.dedup.enabled && !config.color.enabled && !config.upscale.enabled
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

unsafe extern "C" fn release(holder: *mut c_void, _: *mut u8) {
    drop(unsafe { Box::from_raw(holder.cast::<Frame>()) });
}

unsafe extern "C" fn noop(_: *mut c_void, _: *mut u8) {}

fn wrap(source: Frame, width: u32, height: u32, format: Pixel) -> frame::Video {
    let mut picture = frame::Video::empty();
    unsafe {
        let raw = &mut *picture.as_mut_ptr();
        raw.format = ffi::AVPixelFormat::from(format) as i32;
        raw.width = width as i32;
        raw.height = height as i32;
        for plane in 0..3 {
            raw.data[plane] = source.data(plane).cast_mut();
            raw.linesize[plane] = source.stride(plane) as i32;
        }
        let size = source.stride(0) * height as usize;
        let holder = Box::into_raw(Box::new(source)).cast();
        let flags = ffi::AV_BUFFER_FLAG_READONLY;
        raw.buf[0] = ffi::av_buffer_create(raw.data[0], size, Some(release), holder, flags);
    }
    picture
}

fn blend(
    feed: &Feed,
    meta: &Meta,
    weights: &[f64],
    blending: &Blending,
    on: bool,
) -> Option<Blend> {
    match feed {
        Feed::Host { derived, input, .. } if on => {
            let shape = derived.as_ref().unwrap_or(input).shape();
            let frames = covering(meta.frames, meta.fps, shape.fps);
            Some(Blend::new(weights, shape.fps, blending, frames))
        }
        _ => None,
    }
}

pub fn covering(frames: i32, from: (i64, i64), to: (i64, i64)) -> i32 {
    let (num, den) = (
        i128::from(frames) * i128::from(from.1) * i128::from(to.0),
        i128::from(from.0) * i128::from(to.1),
    );
    i32::try_from((num + den - 1) / den)
        .unwrap_or(i32::MAX)
        .max(1)
}

impl Graph {
    pub fn open(clip: &Path, config: &Config, sink: Sink, cancel: &Cancel) -> Result<Self> {
        let input = Self::decode(clip, config, sink, cancel)?;
        Self::build(clip, config, sink, cancel, input)
    }

    pub(crate) fn decode(
        clip: &Path,
        config: &Config,
        sink: Sink,
        cancel: &Cancel,
    ) -> Result<(Decoder, Follow, Plan)> {
        // a blend reads the clip in its own decoders, this one only seeks
        let threads = |fps, height, _| {
            let plan = Plan::new(fps, config);
            let dedup = config.dedup.enabled && config.dedup.threshold > 0.0;
            let plain = !dedup && plan.pre.is_none() && !plan.interpolate;
            match plain && plan.blended {
                true => 1,
                false => budget::decode(height),
            }
        };
        let follow = Follow::new(cancel);
        let mut decoder = Decoder::chosen(clip, threads)?
            .following(&follow)
            .shrink(config.shrink);
        cancel.check()?;
        let meta = decoder.meta();
        let Meta {
            width,
            height,
            fps,
            frames,
            codec,
            cropped,
            ..
        } = meta;
        if cropped {
            sink(Event::Warning(format!(
                "the picture has an odd size, it is cropped to {width}x{height}"
            )));
        }
        let source_fps = fps.0 as f64 / fps.1 as f64;
        sink(Event::Info(format!(
            "{codec}  |  {width}x{height}  |  {source_fps:.2} fps  |  {frames} frames"
        )));

        let plan = Plan::new(source_fps, config);
        let dedup = config.dedup.enabled && config.dedup.threshold > 0.0;
        let decode = hardware::get().decode;
        let shortcut =
            decode == hardware::Use::Auto && decoder.fast_cpu(source_fps, plan.interpolate);
        if decode != hardware::Use::Cpu
            && (dedup || plan.pre.is_some() || plan.interpolate)
            && !shortcut
            && let Some(gpu) = Decoder::gpu_from(clip, &mut decoder)
        {
            sink(Event::Info("decoding on the gpu".into()));
            decoder = gpu.following(&follow);
        }
        Ok((decoder, follow, plan))
    }

    pub(crate) fn build(
        clip: &Path,
        config: &Config,
        sink: Sink,
        cancel: &Cancel,
        (decoder, follow, plan): (Decoder, Follow, Plan),
    ) -> Result<Self> {
        let meta = decoder.meta();
        let Meta {
            width,
            height,
            fps,
            frames,
            ..
        } = meta;
        let dedup = config.dedup.enabled && config.dedup.threshold > 0.0;
        let plain = !dedup && plan.pre.is_none() && !plan.interpolate;
        let Plan {
            blended, weights, ..
        } = &plan;
        let blending = &config.blending;
        let (feed, fused) = match (plain, *blended) {
            (true, true) => {
                let segments = Segments::new(clip, decoder, weights, blending)?;
                (Feed::File(Box::new(Mutex::new(segments))), Fused::None)
            }
            (true, false) => (Feed::Plain(Box::new(Ahead::new(decoder))), Fused::None),
            (false, _) => Self::host(decoder, config, &plan, sink, cancel)?,
        };
        let blend = blend(
            &feed,
            &meta,
            weights,
            blending,
            *blended && fused == Fused::None,
        );
        if *blended {
            let suffix = match fused {
                Fused::Gpu => " in open-svpflow (auto)",
                Fused::Cpu => " in open-svpflow (cpu)",
                Fused::None => "",
            };
            sink(Event::Info(format!(
                "blending {} frames to {} fps{suffix}",
                weights.len(),
                blending.fps
            )));
        }
        let (fps, frames) = match (&feed, &blend) {
            (Feed::File(segments), _) => {
                let segments = segments.lock().unwrap_or_else(|poison| poison.into_inner());
                ((i64::from(blending.fps), 1), segments.frames)
            }
            (_, Some(blend)) => ((i64::from(blending.fps), 1), blend.frames),
            (Feed::Host { derived, input, .. }, None) => {
                let shape = derived.as_ref().unwrap_or(input).shape();
                (shape.fps, covering(frames, fps, shape.fps))
            }
            (Feed::Plain(_), None) => (fps, frames),
        };
        let info = Info {
            width,
            height,
            fps,
            frames,
        };
        let grade = Grade::new(&config.color, &meta)?;
        Ok(Self {
            feed,
            blend,
            grade,
            scaler: Scaler::new(),
            follow,
            meta,
            info,
        })
    }

    fn host(
        decoder: Decoder,
        config: &Config,
        plan: &Plan,
        sink: Sink,
        cancel: &Cancel,
    ) -> Result<(Feed, Fused)> {
        let meta = decoder.meta();
        cancel.check()?;
        let svp = Svp::load(&config::app_dir())?;
        let shape = Shape {
            depth: meta.depth,
            yuv444: meta.yuv444,
            width: meta.width,
            height: meta.height,
            fps: meta.fps,
            frames: meta.frames,
        };
        let source = Arc::new(svp.source(&shape, Ahead::new(decoder))?);
        let mask = &config.mask;
        let gray = match mask.enabled && mask.method == Masking::Image && !mask.image.is_empty() {
            true => mask::load(&mask.image)
                .inspect_err(|_| {
                    let name = &mask.image;
                    sink(Event::Warning(format!(
                        "cannot open the mask \"{name}\", rendering without it"
                    )));
                })
                .ok(),
            false => None,
        };
        Self::passes(
            svp,
            source,
            &meta,
            config,
            plan,
            gray.as_ref(),
            sink,
            cancel,
        )
    }

    pub fn remask(
        &mut self,
        config: &Config,
        gray: &Gray,
        sink: Sink,
        cancel: &Cancel,
    ) -> Result<()> {
        let Feed::Host { svp, source, .. } = &self.feed else {
            return Ok(());
        };
        let (svp, source) = (Arc::clone(svp), Arc::clone(source));
        // frees the rife engines for the new passes
        self.blend = None;
        self.feed = Feed::Host {
            derived: None,
            input: Arc::clone(&source),
            svp: Arc::clone(&svp),
            source: Arc::clone(&source),
        };
        let plan = Plan::new(self.source_fps(), config);
        let passes = Self::passes(
            svp,
            source,
            &self.meta,
            config,
            &plan,
            Some(gray),
            sink,
            cancel,
        );
        let (feed, fused) = passes?;
        let blended = plan.blended && fused == Fused::None;
        self.blend = blend(&feed, &self.meta, &plan.weights, &config.blending, blended);
        self.feed = feed;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn passes(
        svp: Arc<Svp>,
        source: Arc<Clip>,
        meta: &Meta,
        config: &Config,
        plan: &Plan,
        gray: Option<&Gray>,
        sink: Sink,
        cancel: &Cancel,
    ) -> Result<(Feed, Fused)> {
        let meta = *meta;
        let Meta {
            width, height, fps, ..
        } = meta;
        let Config {
            dedup,
            interpolation,
            rife,
            blending,
            ..
        } = config;
        let mask = config.mask.enabled.then_some(&config.mask);
        let fits = width % 4 == 0 && height % 4 == 0;
        let half = interpolation.half && fits;
        // rife hides the svp settings, so its svp passes use the defaults
        let helper = Interpolation::default();
        let stencil = match gray {
            Some(gray) => {
                Some(svp.mask(&gray.fit(width, height, config.mask.soft)?, width, height)?)
            }
            None => None,
        };
        let image = stencil.as_ref();
        let mut input = Arc::clone(&source);

        let Plan {
            pre,
            fps: target,
            interpolate,
            blended,
            weights,
        } = plan;
        let (pre, target, interpolate, blended) = (*pre, *target, *interpolate, *blended);
        let skipped = interpolate && interpolation.engine == Engine::Svp && pre.is_none();
        let limit = dedup.enabled.then_some(dedup.threshold);
        let svp_gpu = hardware::get().svp;
        let masked = |input: &Arc<Clip>, open: &mut dyn FnMut(&Arc<Clip>) -> Result<Clip>| match (
            mask, image,
        ) {
            (Some(mask), _) if mask.method == Masking::Peel => {
                let options = |gpu| Options::new(&helper, "", None, None, None, gpu, fits);
                let layer = match svp_gpu.as_deref() {
                    Some(ids) => {
                        let single = &ids[..ids.len().min(1)];
                        svp.layer(input, &options(Some(single)), mask.peel)
                            .or_else(|_| svp.layer(input, &options(None), mask.peel))?
                    }
                    None => svp.layer(input, &options(None), mask.peel)?,
                };
                let layer = Arc::new(layer);
                let bare = Arc::new(svp.peel(input, &layer)?);
                svp.unpeel(open(&bare)?, input, &layer)
            }
            (Some(mask), _) if mask.method == Masking::Still => {
                svp.still(open(input)?, input, mask)
            }
            (Some(_), Some(image)) => svp.hold(open(input)?, input, image),
            _ => open(input),
        };
        let mut fused = Fused::None;
        let mut smooth = |input: &Arc<Clip>,
                          settings: &Interpolation,
                          rate: &str,
                          limit,
                          half,
                          last|
         -> Result<Clip> {
            let separate = meta.depth > 8 && mask.is_some_and(|m| m.method != Masking::Image);
            let inline = mask.filter(|mask| !separate && (last || mask.method != Masking::Peel));
            let mut open = |source: &Arc<Clip>| {
                let options = |gpu| {
                    Options::new(
                        settings,
                        rate,
                        inline,
                        image.filter(|_| inline.is_some()),
                        limit,
                        gpu,
                        half,
                    )
                };
                let combine = last && blended && !separate;
                if let Some(ids) = svp_gpu.as_deref() {
                    if combine
                        && let Ok(clip) =
                            svp.smooth_blend(source, &options(Some(ids)), weights, blending)
                    {
                        fused = Fused::Gpu;
                        return Ok(clip);
                    }
                    if let Ok(clip) = svp.smooth(source, &options(Some(ids))) {
                        return Ok(clip);
                    }
                    if last {
                        sink(Event::Warning("no opencl gpu, rendering on the cpu".into()));
                    }
                } else if last {
                    sink(Event::Info("svp on the cpu by hardware setting".into()));
                }
                if combine
                    && (meta.depth > 8 || blending.gamma == 1.0)
                    && inline.is_none_or(|mask| mask.method == Masking::Image)
                    && let Ok(clip) = svp.smooth_blend(source, &options(None), weights, blending)
                {
                    fused = Fused::Cpu;
                    return Ok(clip);
                }
                svp.smooth(source, &options(None))
            };
            if separate && last {
                masked(input, &mut open)
            } else {
                open(input)
            }
        };
        if dedup.enabled && dedup.threshold > 0.0 && !skipped {
            let rate = format!("num:{},den:{},abs:true", fps.0, fps.1);
            let (settings, half) = match interpolation.engine {
                Engine::Rife => (&helper, fits),
                Engine::Svp => (interpolation, half),
            };
            let clip = smooth(
                &input,
                settings,
                &rate,
                limit,
                half,
                !interpolate && pre.is_none(),
            )?;
            input = Arc::new(clip.keep(input));
        }
        if dedup.enabled {
            sink(Event::Info("replacing repeated frames".into()));
        }

        let pass = |input: &Arc<Clip>, fps, blend| -> Result<Clip> {
            let mut open = |source: &Arc<Clip>| {
                Rife::open(
                    &svp,
                    Arc::clone(source),
                    &meta,
                    (fps, rife, blend),
                    sink,
                    cancel,
                )
            };
            masked(input, &mut open)
        };
        if let Some(fps) = pre {
            cancel.check()?;
            input = Arc::new(pass(&input, fps, None)?);
            sink(Event::Info(format!("rife to {fps} fps first")));
        }
        cancel.check()?;
        let derived = match interpolation.engine {
            _ if !interpolate => None,
            Engine::Rife => {
                let radius = (weights.len() / 2) as i64;
                let blend = blended.then_some((radius, i64::from(target), i64::from(blending.fps)));
                let clip = pass(&input, target, blend)?;
                sink(Event::Info(format!("rife to {target} fps")));
                Some(clip)
            }
            Engine::Svp => {
                let rate = format!("num:{target},den:1,abs:true");
                let limit = limit.filter(|_| skipped);
                let clip = smooth(&input, interpolation, &rate, limit, half, true)?;
                let half = if half { ", half-size analysis" } else { "" };
                sink(Event::Info(format!("svp to {target} fps{half}")));
                Some(clip)
            }
        };
        let feed = Feed::Host {
            derived,
            input,
            svp,
            source,
        };
        Ok((feed, fused))
    }

    pub fn stop(&self, seconds: f64) {
        if let Feed::Host { derived, input, .. } = &self.feed {
            let clip = derived.as_ref().unwrap_or(input);
            let (num, den) = clip.shape().fps;
            clip.end((seconds * num as f64 / den as f64).ceil() as i32);
        }
    }

    pub(crate) fn frame(&self, n: i32, step: i32, cancel: &Cancel) -> Result<frame::Video> {
        self.follow.set(cancel);
        let picture = self.made_frame(n, step, cancel);
        // the host reads ahead after the call
        self.follow.set(&Cancel::default());
        picture
    }

    fn made_frame(&self, n: i32, step: i32, cancel: &Cancel) -> Result<frame::Video> {
        let Info { width, height, .. } = self.info;
        let picture = match &self.feed {
            Feed::File(segments) => {
                let mut segments = segments.lock().unwrap_or_else(|poison| poison.into_inner());
                segments.frame(n, cancel)?
            }
            Feed::Plain(decoder) => decoder.picture(n)?,
            Feed::Host { derived, input, .. } => {
                let clip = derived.as_ref().unwrap_or(input);
                let last = clip.shape().frames - 1;
                let source = |n: i32, step| {
                    Ok(wrap(
                        clip.frame(n.min(last), step)?,
                        width,
                        height,
                        self.meta.pixel(),
                    ))
                };
                match &self.blend {
                    Some(blend) if blend.single() => {
                        let first = blend.first(n);
                        let next = blend.first(n.saturating_add(step));
                        source(first, next - first)?
                    }
                    Some(blend) => {
                        if budget::current() == budget::Class::Interactive {
                            clip.end(blend.first(n).saturating_add(blend.window() as i32));
                        }
                        blend.frame(|index| source(index, 1), n, width, height)?
                    }
                    None => source(n, step)?,
                }
            }
        };
        let mut picture = match &self.grade {
            Some(grade) => grade.apply(&picture),
            None => picture,
        };
        self.meta.tag(&mut picture);
        Ok(picture)
    }

    pub(crate) fn plain(&self) -> bool {
        matches!(self.feed, Feed::Plain(_))
    }

    pub(crate) fn packs(&self) -> bool {
        matches!(self.feed, Feed::File(_)) && self.grade.is_none()
    }

    pub(crate) fn encode(&self, spare: Spare, from: i32, end: i32) -> bool {
        let Feed::File(segments) = &self.feed else {
            return false;
        };
        let mut segments = segments.lock().unwrap_or_else(|poison| poison.into_inner());
        segments.encode(spare, from, end);
        true
    }

    pub(crate) fn warm(&self, from: i32, end: i32, packed: bool) -> bool {
        let Feed::File(segments) = &self.feed else {
            return false;
        };
        let mut segments = segments.lock().unwrap_or_else(|poison| poison.into_inner());
        segments.warm(from, end, packed);
        true
    }

    pub(crate) fn made(&self, n: i32, cancel: &Cancel) -> Result<Made> {
        let Feed::File(segments) = &self.feed else {
            return self.frame(n, 1, cancel).map(Made::Picture);
        };
        let mut segments = segments.lock().unwrap_or_else(|poison| poison.into_inner());
        let mut made = segments.take(n, cancel)?;
        if let Made::Picture(picture) = &mut made {
            self.meta.tag(picture);
        }
        Ok(made)
    }

    pub(crate) fn lanes(&self) -> Option<usize> {
        match &self.feed {
            Feed::File(segments) => {
                let segments = segments.lock().unwrap_or_else(|poison| poison.into_inner());
                Some(segments.lanes())
            }
            Feed::Plain(_) | Feed::Host { .. } => None,
        }
    }

    pub fn source_fps(&self) -> f64 {
        self.meta.fps.0 as f64 / self.meta.fps.1 as f64
    }

    pub fn preview(&self, n: i32, width: u32, cancel: &Cancel) -> Result<Image> {
        let picture = self.frame(n.clamp(0, self.info.frames - 1), 0, cancel)?;
        image(&self.scaler, &picture, width)
    }
}

pub fn thumbs(
    clip: &Path,
    count: usize,
    width: u32,
    cancel: &Cancel,
    mut each: impl FnMut(usize, Image),
) -> Result<()> {
    let mut decoder = Decoder::threaded(clip, 1)?.following(&Follow::new(cancel));
    let meta = decoder.meta();
    let half = meta.frames / count as i32 / 2;
    let scaler = Scaler::new();
    for slot in 0..count {
        cancel.check()?;
        let n = (slot * meta.frames as usize / count) as i32;
        let around = [n, (n + half).min(meta.frames - 1)];
        let near = around
            .into_iter()
            .filter_map(|at| decoder.key(at).ok())
            .filter(|key| (key - n).abs() <= half)
            .min_by_key(|key| (key - n).abs());
        let mut picture = decoder.picture(near.unwrap_or(n))?;
        meta.tag(&mut picture);
        each(slot, image(&scaler, &picture, width)?);
    }
    Ok(())
}

pub fn image_size(picture: &frame::Video, width: u32) -> (u32, u32) {
    let width = (width.min(picture.width()) & !1).max(2);
    let height = ((u64::from(width) * u64::from(picture.height()) / u64::from(picture.width()))
        as u32)
        .max(1);
    (width, height)
}

pub fn image_into(
    scaler: &Scaler,
    picture: &frame::Video,
    width: u32,
    height: u32,
    dst: &mut [u8],
    scratch: Option<&mut Option<frame::Video>>,
) -> Result<()> {
    let row_bytes = width as usize * 4;
    let total = row_bytes * height as usize;
    if dst.len() < total {
        return Err("image buffer too small".into());
    }
    if width.is_multiple_of(16) && (dst.as_ptr() as usize).is_multiple_of(16) {
        let mut target = frame::Video::empty();
        unsafe {
            let raw = &mut *target.as_mut_ptr();
            raw.format = ffi::AVPixelFormat::from(Pixel::RGBA) as i32;
            raw.width = width as i32;
            raw.height = height as i32;
            raw.data[0] = dst.as_mut_ptr();
            raw.linesize[0] = row_bytes as i32;
            raw.buf[0] =
                ffi::av_buffer_create(dst.as_mut_ptr(), total, Some(noop), std::ptr::null_mut(), 0);
            if raw.buf[0].is_null() {
                return Err("not enough memory".into());
            }
        }
        scaler.run(&mut target, picture)?;
        return Ok(());
    }
    let mut owned = None;
    let slot = scratch.unwrap_or(&mut owned);
    let reuse = slot.as_ref().is_some_and(|frame| {
        frame.format() == Pixel::RGBA && frame.width() == width && frame.height() == height
    });
    if !reuse {
        *slot = Some(frame::Video::new(Pixel::RGBA, width, height));
    }
    let scaled = slot.as_mut().ok_or("no frame")?;
    scaler.run(scaled, picture)?;
    if scaled.stride(0) == row_bytes {
        dst[..total].copy_from_slice(&scaled.data(0)[..total]);
    } else {
        for (out, row) in dst[..total]
            .chunks_exact_mut(row_bytes)
            .zip(scaled.data(0).chunks(scaled.stride(0)))
        {
            out.copy_from_slice(&row[..row_bytes]);
        }
    }
    Ok(())
}

pub fn image(scaler: &Scaler, picture: &frame::Video, width: u32) -> Result<Image> {
    let (width, height) = image_size(picture, width);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    image_into(scaler, picture, width, height, &mut rgba, None)?;
    Ok(Image {
        width,
        height,
        rgba,
    })
}
