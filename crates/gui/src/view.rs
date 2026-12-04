use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use interpolini_core::config::{self, Config, Ease};
use interpolini_core::{Fade, Munch, Part, Place, Plan, Setup, lossless, probe};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::settings::settings;
use crate::state::{Shared, Span, State, Track, lock};
use crate::{App, Clip, Lane, Mode, preview};

// the rows hold the place and the cut of each clip, and this brings the rest in line
pub fn layout(ui: &App, state: &mut State) -> Vec<Span> {
    let rows = ui.get_clips();
    for (index, entry) in state.entries.iter_mut().enumerate() {
        let Some(mut row) = rows.row_data(index) else {
            continue;
        };
        entry.cut = (row.cut_in, row.cut_out);
        entry.speed = row.speed;
        entry.at = f64::from(row.at);
        entry.track = row.track as usize;
        entry.gain = row.gain;
        entry.fade = (row.fade_in, row.fade_out);
        entry.cross = row.cross;
        entry.eases = [&row.ease_in, &row.ease_out, &row.ease_cross]
            .map(|name| Ease::parse(name).unwrap_or(Ease::Linear));
        entry.place = Place {
            x: row.x,
            y: row.y,
            scale: [row.zoom_x, row.zoom_y],
            crop: [row.crop_left, row.crop_top, row.crop_right, row.crop_bottom],
        };
        let size = (entry.kept() as f32, entry.length() as f32);
        if (row.kept, row.length) != size {
            (row.kept, row.length) = size;
            rows.set_row_data(index, row);
        }
    }
    let spans = state.spans();
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for entry in &state.entries {
        *counts.entry(entry.link).or_default() += 1;
    }
    for (index, span) in spans.iter().enumerate() {
        let Some(mut row) = rows.row_data(index) else {
            continue;
        };
        let shown = (
            span.cross.0 as f32,
            span.cross.1 as f32,
            slint::SharedString::from(span.fade.curves.1.name()),
            counts[&state.entries[index].link] > 1,
        );
        let now = (
            row.cross_in,
            row.cross_out,
            row.ease_after.clone(),
            row.paired,
        );
        if now != shown {
            (row.cross_in, row.cross_out, row.ease_after, row.paired) = shown;
            rows.set_row_data(index, row);
        }
    }
    let seconds = state.seconds();
    if seconds > state.span {
        let (time, was) = (state.time(ui.get_position()), state.span.max(1.0));
        state.span = seconds * 1.1;
        ui.set_position((time / state.span) as f32);
        ui.invoke_stretch((state.span.max(1.0) / was) as f32);
    }
    publish(ui, state);
    spans
}

fn publish(ui: &App, state: &State) {
    ui.set_seconds(state.span as f32);
    ui.set_extent(state.span.max(1.0) as f32);
    ui.set_end((state.seconds() / state.span.max(0.001)) as f32);
}

pub fn refit(ui: &App, state: &mut State) {
    let time = state.time(ui.get_position());
    state.span = state.seconds();
    ui.set_position((time / state.span.max(0.001)).min(1.0) as f32);
    publish(ui, state);
    ui.invoke_fitted();
}

pub fn lanes(ui: &App, state: &State) {
    let (video, audio, content) = state.places();
    let lane = |name: String, title: &str, y: f32, height: f32, muted: bool| Lane {
        name: name.into(),
        title: title.into(),
        y,
        height,
        muted,
    };
    // the rows change in place: a new list would end a drag that started in a row
    let fill = |rows: ModelRc<Lane>, lanes: Vec<Lane>| match rows.row_count() == lanes.len() {
        true => {
            for (index, lane) in lanes.into_iter().enumerate() {
                rows.set_row_data(index, lane);
            }
            rows
        }
        false => ModelRc::new(VecModel::from(lanes)),
    };
    let heights = state.tracks.video.iter().zip(video).enumerate();
    let rows =
        heights.map(|(index, (height, y))| lane(format!("V{}", index + 1), "", y, *height, false));
    ui.set_video(fill(ui.get_video(), rows.collect()));
    let heights = state.tracks.audio.iter().zip(audio).enumerate();
    let rows = heights.map(|(index, (Track(height, muted, title), y))| {
        let title = title.as_deref().unwrap_or_default();
        lane(format!("A{}", index + 1), title, y, *height, *muted)
    });
    ui.set_audio(fill(ui.get_audio(), rows.collect()));
    ui.set_content(content);
    let videos = state.videos().into_iter();
    ui.set_videos(videos.filter(|index| !state.entries[*index].still).count() as i32);
}

pub fn fit(ui: &App, shared: &Shared) {
    let mut state = lock(shared);
    layout(ui, &mut state);
    if state.entries.is_empty() && !state.project.look.chosen {
        state.project.look.size = None;
    }
    if state.span != state.seconds() && (state.entries.is_empty() || ui.get_prefs().autofit) {
        refit(ui, &mut state);
    }
    let missing = state.entries.iter().filter(|entry| entry.missing);
    let missing: std::collections::HashSet<_> = missing.map(|entry| &entry.clip).collect();
    ui.set_missing(missing.len() as i32);
    lanes(ui, &state);
    drop(state);
    crate::clips::measure(ui, shared);
}

pub fn selected(ui: &App) -> Option<usize> {
    usize::try_from(ui.get_selected()).ok()
}

pub fn update(ui: &App, index: usize, change: impl FnOnce(&mut Clip)) {
    let rows = ui.get_clips();
    if let Some(mut row) = rows.row_data(index) {
        change(&mut row);
        rows.set_row_data(index, row);
    }
}

pub fn clock(seconds: f64) -> String {
    let whole = seconds as u32;
    let rest = (seconds.fract() * 1000.0) as u32;
    format!("{}:{:02}.{rest:03}", whole / 60, whole % 60)
}

pub fn megabytes(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        size if size >= 1000.0 => format!("{:.1} GB", size / 1000.0),
        size if size >= 10.0 => format!("{size:.0} MB"),
        size => format!("{size:.1} MB"),
    }
}

pub fn label(entry: &config::Entry) -> String {
    match entry.local {
        true => format!("{} (folder)", entry.name),
        false => entry.name.clone(),
    }
}

pub fn curve(ui: &App, state: &mut State) {
    let video = |entry: &&crate::state::Entry| entry.audio.is_none() && !entry.still;
    let rates: Vec<f64> = match state.video(ui) {
        Some(index) => vec![state.entries[index].fps],
        None => state
            .entries
            .iter()
            .filter(video)
            .map(|entry| entry.fps)
            .collect(),
    };
    let config = &state.current(ui).config;
    let plan = Plan::new(rates.iter().copied().fold(0.0, f64::max), config);
    let peak = plan.weights.iter().copied().fold(0.0, f64::max);
    let weights: Vec<f32> = plan
        .weights
        .iter()
        .filter(|_| plan.blended)
        .map(|weight| (weight / peak) as f32)
        .collect();
    ui.set_summary(match plan.blended {
        true => format!("{} frames blended", weights.len()).into(),
        false => "Nothing to blend".into(),
    });
    ui.set_weights(ModelRc::new(VecModel::from(weights)));
    ui.set_lossless(!rates.is_empty() && rates.iter().all(|fps| lossless(*fps, config)));
}

// what the timeline has that a copy does not keep
fn left(ui: &App, state: &State) {
    let video = |entry: &&crate::state::Entry| entry.audio.is_none() && !entry.still;
    let entries = || state.entries.iter();
    let faded = |entry: &&crate::state::Entry| entry.fade != (0.0, 0.0) || entry.cross > 0.0;
    let early = |entry: &&crate::state::Entry| {
        let start = f64::from(entry.cut.0) * entry.seconds;
        !entry.keys.is_empty() && entry.key(start, start - 0.005, start + 0.005).is_none()
    };
    // clips join into one file only when their files have the same format
    let joining = ui.get_mode() == Mode::Copy && !ui.get_separate();
    let layout = |entry: &crate::state::Entry| probe(&entry.clip).ok().map(|probe| probe.layout);
    let mut layouts = entries().filter(video).filter(|entry| !entry.missing);
    let first = joining.then(|| layouts.next().and_then(layout)).flatten();
    ui.set_joinable(!joining || layouts.all(|entry| first.is_some() && layout(entry) == first));
    // one file has the clips one after another
    let mut order: Vec<_> = entries().filter(video).collect();
    order.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.track.cmp(&b.track)));
    let gaps = order
        .windows(2)
        .any(|pair| (pair[1].at - pair[0].at - pair[0].kept()).abs() > 0.001);
    let lost = [
        ("images", entries().any(|entry| entry.still)),
        ("fades", entries().any(|entry| faded(&entry))),
        (
            "transform",
            entries()
                .filter(video)
                .any(|entry| entry.place != Place::default()),
        ),
        (
            "speed",
            entries().filter(video).any(|entry| entry.speed != 1.0),
        ),
        ("gain", entries().any(|entry| entry.gain != 0.0)),
        (
            "exact starts",
            entries().filter(video).any(|entry| early(&entry)),
        ),
        ("gaps", !ui.get_apart() && gaps),
    ];
    let names: Vec<&str> = lost
        .iter()
        .filter(|fact| fact.1)
        .map(|fact| fact.0)
        .collect();
    ui.set_left(names.join(", ").into());
}

pub fn timecode(ui: &App, state: &Shared) {
    let state = lock(state);
    crate::editor::aim(ui, &state);
    ui.set_timecode(clock(state.time(ui.get_position())).into());
    ui.set_duration(clock(state.seconds()).into());
}

pub fn models(ui: &App, rife: &mut config::Rife) {
    let models = config::models();
    // the ncnn files of an onnx model are on their way
    let coming = crate::components::unfinished(&rife.model);
    if let Some(first) = models
        .first()
        .filter(|_| !coming && !models.contains(&rife.model))
    {
        rife.model = first.clone();
    }
    let models: Vec<slint::SharedString> = models.into_iter().map(Into::into).collect();
    ui.set_models(ModelRc::new(VecModel::from(models)));
}

thread_local! {
    static SAVED: RefCell<HashMap<PathBuf, Config>> = RefCell::default();
}

// a config file is read once until it is saved, chosen or deleted
pub fn stale(path: &Path) {
    SAVED.with_borrow_mut(|saved| saved.remove(path));
}

pub fn unsaved(entry: &crate::state::Entry) -> bool {
    let Some(origin) = &entry.origin else {
        return Config::default() != entry.config;
    };
    SAVED.with_borrow_mut(|saved| {
        let file = saved
            .entry(origin.path.clone())
            .or_insert_with(|| config::read(origin.clone()).config);
        *file != entry.config
    })
}

pub fn load(ui: &App, state: &mut State) {
    let link = selected(ui)
        .and_then(|index| state.entries.get(index))
        .map(|entry| entry.link);
    ui.set_link(link.map_or(-1, |link| link as i32));
    // the picture of the selected clip, which the transform box moves
    let picture = |entry: &crate::state::Entry| Some(entry.link) == link && entry.audio.is_none();
    let framed = state.entries.iter().position(picture);
    ui.set_framed(framed.map_or(-1, |index| index as i32));
    let entry = state.current(ui);
    models(ui, &mut entry.config.rife);
    ui.set_settings(settings(&entry.config));
    let found = config::entries(&entry.clip);
    let mut configs: Vec<slint::SharedString> =
        found.iter().map(|entry| label(entry).into()).collect();
    if configs.is_empty() {
        configs.push("built-in".into());
    }
    ui.set_configs(ModelRc::new(VecModel::from(configs)));
    let origin = entry.origin.as_ref().map(label);
    ui.set_config(origin.unwrap_or("built-in".into()).into());
    ui.set_unsaved(unsaved(entry));
    curve(ui, state);
    ui.set_repeats(repeats(ui, state));
}

// the repeats of the clip that the settings are for, or of the worst clip when they are for all
pub fn repeats(ui: &App, state: &State) -> f32 {
    let repeats = |entry: &crate::state::Entry| interpolini_core::repeats(&entry.differences);
    match state.video(ui) {
        Some(index) => repeats(&state.entries[index]),
        None => state.entries.iter().map(repeats).fold(0.0, f32::max),
    }
}

pub fn setup(ui: &App, state: &State) -> Setup {
    match ui.get_mode() {
        Mode::Copy => Setup::default(),
        Mode::Render => state.project.setup(),
        Mode::Munch => {
            let munch = ui.get_munch();
            Setup {
                munch: Some(Munch {
                    amount: munch.amount as u8,
                    fps: u32::try_from(munch.fps).ok().filter(|fps| *fps > 0),
                    fry: munch.fry as u8,
                    loud: munch.loud as u8,
                }),
                ..state.project.setup()
            }
        }
    }
}

pub fn only(ui: &App) -> bool {
    !ui.get_copying() && (ui.get_view() == "original" || ui.get_held())
}

fn shrink(ui: &App, wide: u32) -> u32 {
    match ui.get_resolution().as_str() {
        "Full" => 1,
        "1/2" => 2,
        "1/4" => 4,
        _ => {
            let width = wanted(ui).1 as u32;
            [4, 2]
                .into_iter()
                .find(|by| wide / by >= width)
                .unwrap_or(1)
        }
    }
}

pub fn wanted(ui: &App) -> (bool, i32) {
    // a copy has no result to compare with
    let original =
        !ui.get_copying() && (!ui.get_playing() || ui.get_view() != "result" || ui.get_held());
    let shown = ui.get_drawn() * ui.window().scale_factor();
    // in steps, so not each zoom makes a new picture
    let steps = [1280, 1920, 2560, 3840];
    let width = steps.into_iter().find(|step| *step as f32 >= shown);
    (original, width.unwrap_or(i32::MAX))
}

pub fn refresh(ui: &App, shared: &Shared) {
    show(ui, shared, true);
}

pub fn seek(ui: &App, shared: &Shared) {
    show(ui, shared, false);
}

fn show(ui: &App, shared: &Shared, edited: bool) {
    WALK.with(slint::Timer::stop);
    timecode(ui, shared);
    if edited {
        crate::estimate::ask(ui, shared);
    }
    let mut state = lock(shared);
    let spans = layout(ui, &mut state);
    if edited {
        curve(ui, &mut state);
        left(ui, &state);
        ui.set_repeats(repeats(ui, &state));
    }
    let snap = std::mem::take(&mut state.snap);
    ui.set_shot("".into());
    // a render gets all of the gpu, so the preview closes its clips until the render is done
    if ui.get_rendering() || ui.get_preview_off() {
        preview::show(preview::Show {
            parts: Vec::new(),
            canvas: Default::default(),
            setup: Setup::default(),
            play: false,
            quiet: false,
            view: preview::View::Result,
            width: 0,
            size: (0, 0),
            span: 0.0,
            save: None,
            auto: false,
        });
        if ui.get_preview_off() {
            ui.set_preview(slint::Image::default());
            ui.set_original(slint::Image::default());
        }
        // a hidden preview has no frames to time playback, so the clock does
        let walk = ui.get_playing() && !state.entries.is_empty();
        drop(state);
        if walk {
            idle(ui, shared);
        }
        return;
    }
    let empty = || {
        ui.set_preview(slint::Image::default());
        ui.set_original(slint::Image::default());
        ui.set_preview_note("".into());
    };
    let all = state.parts_in(&spans);
    let time = state.frame(ui.get_position());
    let inside = |part: &&Part| part.start <= time && time < part.end;
    let shown = all.iter().find(inside).map(|part| (time, part.clone()));
    let shown = shown.filter(|shown| !shown.1.clips.is_empty());
    // without a video the lowest image gives the picture size
    let lowest = shown.as_ref().map(|shown| shown.1.clips[0]);
    let base = state.base().or(lowest);
    let base = base.or_else(|| state.videos().first().copied());
    let Some(base) = base.map(|index| &state.entries[index]) else {
        // only sound is here, so playback walks on by the clock
        empty();
        preview::halt(true);
        preview::timeline(Vec::new());
        let walk = ui.get_playing() && !state.entries.is_empty();
        drop(state);
        if walk {
            idle(ui, shared);
        }
        return;
    };
    // a copy shows each video as its file has it
    let mode = ui.get_mode();
    let copying = mode == Mode::Copy;
    let mut setup = setup(ui, &state);
    if base.missing {
        setup.size.get_or_insert(base.size);
    }
    let canvas = setup.size.unwrap_or(base.size);
    // a munch decodes at the full size
    let shrink = match mode {
        Mode::Munch => 1,
        _ => shrink(ui, canvas.0),
    };
    let auto = mode != Mode::Munch && ui.get_resolution() == "Auto";
    let place = |entry: &crate::state::Entry| match copying {
        true => Place::default(),
        false => entry.place,
    };
    let covers = |index: &usize| {
        let entry = &state.entries[*index];
        !entry.still && place(entry).covers(canvas, entry.size)
    };
    let stretch = |part: &Part, time: f64| {
        // a video that fills the picture hides the clips under it
        let fills = |index: &usize| covers(index) && (copying || spans[*index].picture().none());
        let shown = &part.clips[part.clips.iter().rposition(fills).unwrap_or(0)..];
        let shown = shown
            .iter()
            .filter(|index| !copying || !state.entries[**index].still);
        let layer = |index: &usize| {
            let (entry, span) = (&state.entries[*index], &spans[*index]);
            let speed = f64::from(entry.speed);
            let config = preview::shown(Config {
                shrink,
                shown: preview::SHOWN_FPS / speed,
                ..match mode {
                    Mode::Render => entry.settled().retimed(speed),
                    _ => preview::source(&entry.config),
                }
            });
            let plan = Plan::new(entry.fps, &config);
            preview::Layer {
                clip: entry.clip.clone(),
                plain: plan.plain(&config) && !plan.blended,
                config,
                still: entry.still || entry.missing,
                missing: entry.missing.then_some(entry.size),
                place: place(entry),
                start: span.start + (time - span.at) * speed,
                inside: time - span.at,
                length: span.length,
                speed,
                fade: match copying {
                    true => Fade::default(),
                    false => span.picture(),
                },
                fills: covers(index),
                wide: entry.size.0,
                factor: 1,
            }
        };
        preview::Stretch {
            layers: shown.map(layer).collect(),
            time,
            end: part.end,
        }
    };
    // a playback goes on through the parts that follow, up to a part without a clip
    let after = |end: f64| {
        let later = all.iter().cloned();
        let later = later.skip_while(move |other| other.start < end - 0.0005);
        later.take_while(|other| !other.clips.is_empty())
    };
    let whole = all.iter().filter(|part| !part.clips.is_empty());
    preview::timeline(whole.map(|part| stretch(part, part.start)).collect());
    let ask = |parts: Vec<preview::Stretch>,
               quiet: bool,
               view: preview::View,
               width: i32,
               save: Option<bool>| {
        let request = preview::Show {
            parts,
            canvas: base.clip.clone(),
            setup,
            play: ui.get_playing(),
            quiet,
            view,
            width: (width as u32).min(canvas.0 / shrink),
            size: canvas,
            span: state.span,
            save,
            auto,
        };
        preview::show(request);
    };
    let Some((time, part)) = shown else {
        // no clip is here, so the picture is empty and playback walks on by the clock
        empty();
        let walk = ui.get_playing();
        if walk {
            let time = state.time(ui.get_position());
            let gap = all.iter().find(|part| part.end > time).cloned();
            let next = gap.map(|gap| after(gap.end).map(|part| stretch(&part, part.start)));
            ask(
                next.map(Iterator::collect).unwrap_or_default(),
                true,
                preview::View::Result,
                0,
                None,
            );
        } else {
            preview::halt(false);
        }
        drop(state);
        if walk {
            idle(ui, shared);
        }
        return;
    };
    let mut parts = vec![stretch(&part, time)];
    if ui.get_playing() {
        parts.extend(after(part.end).map(|part| stretch(&part, part.start)));
    }
    let (original, width) = wanted(ui);
    let bare = only(ui);
    ui.set_compared(original);
    ui.set_bare(bare);
    ui.set_sharp(width);
    let view = match (original, bare) {
        (_, true) => preview::View::Original,
        (true, false) => preview::View::Both,
        (false, false) => preview::View::Result,
    };
    ask(parts, false, view, width, snap.then_some(bare));
}

thread_local! {
    pub static WALK: slint::Timer = slint::Timer::default();
}

pub fn idle(ui: &App, shared: &Shared) {
    const STEP: Duration = Duration::from_millis(33);
    ui.invoke_sounding();
    let begin = (Instant::now(), lock(shared).time(ui.get_position()));
    let (weak, shared) = (ui.as_weak(), Arc::clone(shared));
    WALK.with(|walk| {
        walk.start(slint::TimerMode::Repeated, STEP, move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_playing() {
                WALK.with(slint::Timer::stop);
                return;
            }
            let state = lock(&shared);
            let next = (begin.1 + begin.0.elapsed().as_secs_f64()).min(state.seconds());
            let position = (next / state.span.max(0.001)) as f32;
            let over = next >= state.seconds();
            let clip = !ui.get_preview_off() && state.locate(position).is_some();
            drop(state);
            if over || clip {
                WALK.with(slint::Timer::stop);
            }
            ui.set_position(position.min(1.0));
            timecode(&ui, &shared);
            if over {
                ui.set_playing(false);
                return;
            }
            if clip {
                seek(&ui, &shared);
            }
        });
    });
}

pub fn select(ui: &App, state: &Shared, index: i32) {
    // a plain selection ends a selection of more clips
    let rows = ui.get_clips();
    for place in 0..rows.row_count() {
        if let Some(mut row) = rows.row_data(place).filter(|row| row.picked) {
            row.picked = false;
            rows.set_row_data(place, row);
        }
    }
    ui.set_selected(index);
    load(ui, &mut lock(state));
}
