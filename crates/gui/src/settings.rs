use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use interpolini_core::config::{
    self, Algorithm, Backend, Codec, Config, Container, Effort, Encoder, Engine, Masking, Method,
    Rate, Resolution, Speed, Target, Tuning, Weighting,
};
use interpolini_core::hardware::{self, Hardware, Use};
use interpolini_core::{budget, cache, effort, words};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

use crate::clips::pick;
use crate::editor::{DRAFT, left, settled};
use crate::history::record;
use crate::preview::say;
use crate::project::SESSION;
use crate::state::{Entry, Shared, State, lock};
use crate::view::{label, load, models, refresh, select, selected, stale, unsaved};
use crate::{App, Code, Mode, Munch, Note, Preferences, Prefs, Settings, System, themes};

const LOOKS: [(Algorithm, &str); 3] = [
    (Algorithm::Sharp, "sharp"),
    (Algorithm::Standard, "standard"),
    (Algorithm::Smooth, "smooth"),
];

pub fn settings(config: &Config) -> Settings {
    let Config {
        dedup,
        pre,
        interpolation,
        rife,
        mask,
        blending,
        color,
        upscale,
        output,
        ..
    } = config;
    let look = LOOKS.iter().find(|look| look.0 == interpolation.algorithm);
    Settings {
        dedup: dedup.enabled,
        dedup_repeats: dedup.repeats,
        pre: pre.enabled,
        pre_fps: pre.fps.to_string().into(),
        interpolate: interpolation.enabled,
        engine: interpolation.engine.name().into(),
        interpolation_fps: interpolation.fps.to_string().into(),
        speed: interpolation.speed.name().into(),
        tuning: interpolation.tuning.name().into(),
        algorithm: look.map_or("", |look| look.1).into(),
        half: interpolation.half,
        fast: interpolation.fast,
        backend: rife.backend.name().into(),
        model: rife.model.as_str().into(),
        mask: mask.enabled,
        mask_method: mask.method.name().into(),
        mask_peel: mask.peel,
        mask_limit: mask.limit,
        mask_edge: mask.edge,
        mask_tolerance: mask.tolerance,
        mask_image: mask.image.as_str().into(),
        mask_soft: mask.soft,
        blend: blending.enabled,
        blend_fps: blending.fps as i32,
        intensity: blending.intensity,
        gamma: blending.gamma,
        weighting: blending.weighting.name().into(),
        custom: config::list(&blending.custom).into(),
        grade: color.enabled,
        brightness: color.brightness,
        contrast: color.contrast,
        saturation: color.saturation,
        hue: color.hue,
        lut: color.lut.as_str().into(),
        upscale: upscale.enabled,
        resolution: upscale.resolution.name().into(),
        method: upscale.method.name().into(),
        codec: output.codec.name().into(),
        encoder: output.encoder.name().into(),
        target: output.target.name().into(),
        quality: output.quality as f32,
        size: output.size as i32,
        effort: output.effort.name().into(),
        container: output.container.name().into(),
        audio: output.audio.name().into(),
        options: output.options.as_str().into(),
    }
}

pub fn apply(settings: &Settings, config: &mut Config) {
    let Config {
        dedup,
        pre,
        interpolation,
        rife,
        mask,
        blending,
        color,
        upscale,
        output,
        ..
    } = config;
    let look = LOOKS.iter().find(|look| settings.algorithm == look.1);
    dedup.enabled = settings.dedup;
    dedup.repeats = settings.dedup_repeats;
    pre.enabled = settings.pre;
    pre.fps = Rate::parse(&settings.pre_fps).unwrap_or(pre.fps);
    interpolation.enabled = settings.interpolate;
    interpolation.engine = Engine::parse(&settings.engine).unwrap_or(interpolation.engine);
    interpolation.fps = Rate::parse(&settings.interpolation_fps).unwrap_or(interpolation.fps);
    interpolation.speed = Speed::parse(&settings.speed).unwrap_or(interpolation.speed);
    interpolation.tuning = Tuning::parse(&settings.tuning).unwrap_or(interpolation.tuning);
    interpolation.algorithm = look.map_or(interpolation.algorithm, |look| look.0);
    interpolation.half = settings.half;
    interpolation.fast = settings.fast;
    rife.backend = Backend::parse(&settings.backend).unwrap_or(rife.backend);
    rife.model = settings.model.to_string();
    mask.enabled = settings.mask;
    mask.method = Masking::parse(&settings.mask_method).unwrap_or(mask.method);
    mask.peel = settings.mask_peel;
    mask.limit = settings.mask_limit;
    mask.edge = settings.mask_edge;
    mask.tolerance = settings.mask_tolerance;
    mask.image = settings.mask_image.to_string();
    mask.soft = settings.mask_soft;
    blending.enabled = settings.blend;
    blending.fps = settings.blend_fps as u32;
    blending.intensity = settings.intensity;
    blending.gamma = settings.gamma;
    blending.weighting = Weighting::parse(&settings.weighting).unwrap_or(blending.weighting);
    if let Some(custom) = config::curve(&settings.custom) {
        blending.custom = custom;
    }
    color.enabled = settings.grade;
    color.brightness = settings.brightness;
    color.contrast = settings.contrast;
    color.saturation = settings.saturation;
    color.hue = settings.hue;
    color.lut = settings.lut.to_string();
    upscale.enabled = settings.upscale;
    upscale.resolution = Resolution::parse(&settings.resolution).unwrap_or(upscale.resolution);
    upscale.method = Method::parse(&settings.method).unwrap_or(upscale.method);
    output.codec = Codec::parse(&settings.codec).unwrap_or(output.codec);
    output.encoder = Encoder::parse(&settings.encoder).unwrap_or(output.encoder);
    output.target = Target::parse(&settings.target).unwrap_or(output.target);
    output.quality = settings.quality as u32;
    output.size = settings.size as u32;
    output.effort = Effort::parse(&settings.effort).unwrap_or(output.effort);
    output.container = Container::parse(&settings.container).unwrap_or(output.container);
    output.audio = config::Audio::parse(&settings.audio).unwrap_or(output.audio);
    output.options = settings.options.to_string();
}

pub fn report(ui: &App, result: std::io::Result<()>, done: &str) {
    ui.set_failed(result.is_err());
    if let Err(error) = result {
        ui.set_status(format!("Couldn't save: {error}").into());
        return;
    }
    ui.set_status("".into());
    ui.set_done(done.into());
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_done("".into());
        }
    });
}

pub fn save(ui: &App, state: &Shared, name: Option<&str>) {
    let mut guard = lock(state);
    let entry = guard.current(ui);
    let target = match (name, &entry.origin) {
        (None, Some(origin)) => origin.clone(),
        (name, _) => {
            let name = name.unwrap_or("default").trim().to_lowercase();
            let allowed = |letter: &char| letter.is_alphanumeric() || "-_ ".contains(*letter);
            let name: String = name.chars().filter(allowed).collect();
            if name.is_empty() {
                return;
            }
            config::Entry {
                path: config::path(&config::app_dir(), &name),
                name,
                local: false,
            }
        }
    };
    let result = std::fs::write(&target.path, settled(entry).to_ini());
    stale(&target.path);
    // the preset of a clip is part of the project
    let moved = entry.origin.as_ref().map(|origin| &origin.path) != Some(&target.path);
    // the clips with the same settings take the new preset, the others keep theirs
    if result.is_ok() && moved {
        record(ui, &mut guard, "");
        let config = guard.current(ui).config.clone();
        guard.current(ui).origin = Some(target.clone());
        for other in aimed(ui, &mut guard) {
            if other.config == config {
                other.origin = kept(&other.clip, Some(&target));
            }
        }
    }
    drop(guard);
    select(ui, state, ui.get_selected());
    report(ui, result, "Saved");
}

pub fn preferences() -> PathBuf {
    config::app_dir().join("interpolini-app.ini")
}

pub fn save_preferences(ui: &App) {
    let yes = |value: bool| if value { "yes" } else { "no" };
    let sections = ui.get_sections();
    let open = [
        ("dedup", sections.dedup),
        ("pre", sections.pre),
        ("interpolation", sections.interpolation),
        ("masking", sections.masking),
        ("blending", sections.blending),
        ("color", sections.color),
        ("upscale", sections.upscale),
        ("output", sections.output),
    ];
    let open: Vec<&str> = open
        .iter()
        .filter(|open| open.1)
        .map(|open| open.0)
        .collect();
    let prefs = ui.get_prefs();
    let munch = ui.get_munch();
    let (gpu_key, svp_key, rife_key) = SAVED_KEYS.with_borrow(|saved| {
        (
            saved.gpu.clone(),
            if saved.svp.is_empty() {
                "default".to_owned()
            } else {
                saved.svp.clone()
            },
            if saved.rife.is_empty() {
                "default".to_owned()
            } else {
                saved.rife.clone()
            },
        )
    });
    fn stage(value: &str) -> &str {
        if value.is_empty() { "default" } else { value }
    }
    let mut text = format!(
        "theme: {}\nmaximized: {}\nlight: {}\nseparate: {}\nrail: {}\ndeck: {}\npreview: {}\nresolution: {}\nupdates: {}\nvolume: {}\nsections: {}\nprojects: {}\nautosave: {}\nasksave: {}\nreopen: {}\nconfirm: {}\nmemory: {}\ncache: {}\nzoom: {}\nfolder: {}\npreset: {}\nsnapping: {}\nautofit: {}\nripple: {}\nscrolling: {}\nsecret: {}\nhardware: {}\ngpu: {}\nstages: {}\ndecoding: {}\nsvp: {}\nrife: {}\nencoding: {}\nmunch: {}\nmunchfps: {}\nfry: {}\nloud: {}\n",
        ui.get_theme(),
        yes(ui.window().is_maximized()),
        yes(ui.get_light()),
        yes(ui.get_separate()),
        ui.get_rail(),
        ui.get_deck(),
        yes(!ui.get_preview_off()),
        ui.get_resolution(),
        yes(ui.get_updates()),
        ui.get_volume(),
        open.join(" "),
        yes(prefs.projects),
        prefs.autosave,
        yes(prefs.ask_save),
        yes(prefs.reopen),
        yes(prefs.confirm_delete),
        prefs.memory,
        yes(prefs.cache),
        prefs.zoom,
        prefs.folder,
        prefs.preset,
        yes(prefs.snapping),
        yes(prefs.autofit),
        yes(prefs.ripple),
        prefs.scrolling,
        yes(prefs.secret),
        if prefs.hardware.is_empty() {
            "auto"
        } else {
            prefs.hardware.as_str()
        },
        gpu_key,
        yes(prefs.stages),
        stage(&prefs.decoding),
        svp_key,
        rife_key,
        stage(&prefs.encoding),
        munch.amount,
        munch.fps,
        munch.fry,
        munch.loud,
    );
    SESSION.with_borrow(|session| {
        for path in &session.recent {
            text.push_str(&format!("recent: {}\n", path.display()));
        }
        if let Some(path) = &session.recovery {
            text.push_str(&format!("recovery: {}\n", path.display()));
        }
    });
    let _ = std::fs::write(preferences(), text);
}

pub fn load_prefs(ui: &App, saved: &str) {
    let value = |key: &str| saved.lines().find_map(|line| line.strip_prefix(key));
    let lines = |key: &'static str| saved.lines().filter_map(move |line| line.strip_prefix(key));
    let number = |key: &str, other: i32| {
        value(key)
            .and_then(|text| text.parse().ok())
            .unwrap_or(other)
    };
    let clean = |key: &str| match value(key).map(str::trim) {
        Some("gpu") => "gpu",
        Some("cpu") => "cpu",
        _ => "",
    };
    let clean_key = |key: &str| match value(key).map(str::trim) {
        Some("" | "default") | None => String::new(),
        Some(other) => other.to_owned(),
    };
    SAVED_KEYS.with_borrow_mut(|saved| {
        saved.gpu = clean_key("gpu: ");
        saved.svp = clean_key("svp: ");
        saved.rife = clean_key("rife: ");
    });
    let hw_mode = match value("hardware: ").map(str::trim) {
        Some("gpu") => "gpu",
        Some("cpu") => "cpu",
        _ => "auto",
    };
    ui.set_prefs(Prefs {
        projects: value("projects: ") == Some("yes"),
        autosave: number("autosave: ", 5).clamp(0, 60),
        ask_save: value("asksave: ") != Some("no"),
        reopen: value("reopen: ") == Some("yes"),
        confirm_delete: value("confirm: ") == Some("yes"),
        memory: number("memory: ", 0).max(0),
        cache: value("cache: ") != Some("no"),
        zoom: value("zoom: ")
            .and_then(|text| text.parse().ok())
            .unwrap_or(1.0f32)
            .clamp(0.1, 4.0),
        folder: value("folder: ").unwrap_or_default().into(),
        preset: value("preset: ").unwrap_or("default").into(),
        snapping: value("snapping: ") != Some("no"),
        autofit: value("autofit: ") == Some("yes"),
        ripple: value("ripple: ") == Some("yes"),
        scrolling: value("scrolling: ").unwrap_or("system").into(),
        secret: value("secret: ") == Some("yes"),
        hardware: hw_mode.into(),
        gpu: SharedString::new(),
        stages: value("stages: ") == Some("yes"),
        decoding: clean("decoding: ").into(),
        svp: SharedString::new(),
        rife: SharedString::new(),
        encoding: clean("encoding: ").into(),
    });
    sync_prefs_labels(ui);
    ui.set_munch(Munch {
        amount: number("munch: ", 5).clamp(1, 10),
        fps: number("munchfps: ", 0),
        fry: number("fry: ", 0).clamp(0, 10),
        loud: number("loud: ", 0).clamp(0, 10),
    });
    apply_scroll(ui);
    SESSION.with_borrow_mut(|session| {
        session.recent = lines("recent: ").map(PathBuf::from).collect();
        session.recovery = value("recovery: ").map(PathBuf::from);
    });
    limit(ui);
}

pub fn presets() -> ModelRc<slint::SharedString> {
    let found = config::entries(Path::new(""));
    let names = found.into_iter().filter(|entry| !entry.local);
    ModelRc::new(VecModel::from_iter(
        names.map(|entry| slint::SharedString::from(entry.name)),
    ))
}

fn limit(ui: &App) {
    let prefs = ui.get_prefs();
    budget::limit(prefs.memory as usize * (1 << 20));
    cache::enable(prefs.cache);
    apply_hardware(&prefs);
}

#[derive(Default)]
struct SavedKeys {
    gpu: String,
    svp: String,
    rife: String,
}

struct GpuChoice {
    label: String,
    key: String,
    keys: Vec<String>,
    indices: Vec<i32>,
    integrated: bool,
    both: bool,
}

thread_local! {
    static SAVED_KEYS: RefCell<SavedKeys> = RefCell::default();
    static PREFS_WINDOW: RefCell<Option<Weak<Preferences>>> = RefCell::default();
}

fn gpu_choices() -> Option<Vec<GpuChoice>> {
    let gpus = hardware::detected_gpus()??;
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    let mut pair_counts: HashMap<(u32, &str, u32), usize> = HashMap::new();
    for gpu in gpus {
        *name_counts.entry(&gpu.name).or_default() += 1;
        if !gpu.integrated {
            *pair_counts
                .entry((gpu.vendor, &gpu.name, gpu.units))
                .or_default() += 1;
        }
    }
    let mut name_seen: HashMap<&str, usize> = HashMap::new();
    let mut first_discrete: HashMap<(u32, &str, u32), &hardware::Gpu> = HashMap::new();
    let mut out = Vec::with_capacity(gpus.len() + 1);
    for gpu in gpus {
        let seen = name_seen.entry(&gpu.name).or_default();
        *seen += 1;
        let mut label = if name_counts[gpu.name.as_str()] > 1 {
            format!("{} #{seen}", gpu.name)
        } else {
            gpu.name.clone()
        };
        if gpu.integrated {
            label.push_str(" (integrated)");
        }
        out.push(GpuChoice {
            label,
            key: gpu.key.clone(),
            keys: vec![gpu.key.clone()],
            indices: vec![gpu.index],
            integrated: gpu.integrated,
            both: false,
        });
        if !gpu.integrated {
            let group = (gpu.vendor, gpu.name.as_str(), gpu.units);
            if pair_counts.get(&group).copied() == Some(2) {
                if let Some(first) = first_discrete.remove(&group) {
                    out.push(GpuChoice {
                        label: format!("{} (both)", gpu.name),
                        key: format!("{},{}", first.key, gpu.key),
                        keys: vec![first.key.clone(), gpu.key.clone()],
                        indices: vec![first.index, gpu.index],
                        integrated: false,
                        both: true,
                    });
                } else {
                    first_discrete.insert(group, gpu);
                }
            }
        }
    }
    Some(out)
}

fn find_by_key<'a>(choices: &'a [GpuChoice], key: &str) -> Option<&'a GpuChoice> {
    if key.is_empty() {
        return None;
    }
    if let Some(exact) = choices.iter().find(|c| c.key == key) {
        return Some(exact);
    }
    let parts: Vec<&str> = key.split(',').collect();
    if parts.len() == 2 {
        return choices.iter().find(|c| {
            c.keys.len() == 2
                && ((c.keys[0] == parts[0] && c.keys[1] == parts[1])
                    || (c.keys[0] == parts[1] && c.keys[1] == parts[0]))
        });
    }
    None
}

fn parse_use(value: &str) -> Use {
    match value {
        "gpu" => Use::Gpu,
        "cpu" => Use::Cpu,
        _ => Use::Auto,
    }
}

fn sync_prefs_labels(ui: &App) {
    let choices = gpu_choices().unwrap_or_default();
    let multi = choices.len() >= 2;
    let mut prefs = ui.get_prefs();
    SAVED_KEYS.with_borrow(|saved| {
        prefs.gpu = find_by_key(&choices, &saved.gpu)
            .map(|c| c.label.as_str())
            .unwrap_or("")
            .into();
        prefs.svp = match saved.svp.as_str() {
            "" => "".into(),
            "cpu" => if multi { "CPU" } else { "cpu" }.into(),
            "gpu" => if multi { "" } else { "gpu" }.into(),
            key => match find_by_key(&choices, key) {
                Some(choice) if multi => choice.label.as_str().into(),
                Some(_) => "gpu".into(),
                None => "".into(),
            },
        };
        prefs.rife = if multi {
            find_by_key(&choices, &saved.rife)
                .map(|c| c.label.as_str())
                .unwrap_or("")
                .into()
        } else {
            "".into()
        };
    });
    ui.set_prefs(prefs);
}

fn apply_hardware(prefs: &Prefs) {
    let choices = gpu_choices().unwrap_or_default();
    let master = parse_use(&prefs.hardware);
    let (master_key, svp_key, rife_key) =
        SAVED_KEYS.with_borrow(|saved| (saved.gpu.clone(), saved.svp.clone(), saved.rife.clone()));
    let master_choice = find_by_key(&choices, &master_key);
    let decode = if prefs.stages && !prefs.decoding.is_empty() {
        parse_use(&prefs.decoding)
    } else {
        master
    };
    let encode = if prefs.stages && !prefs.encoding.is_empty() {
        parse_use(&prefs.encoding)
    } else {
        master
    };
    let svp = if prefs.stages && !svp_key.is_empty() {
        match svp_key.as_str() {
            "cpu" => None,
            "gpu" => Some(Vec::new()),
            key => match find_by_key(&choices, key) {
                Some(choice) => Some(choice.indices.clone()),
                None if master == Use::Cpu => None,
                None => Some(Vec::new()),
            },
        }
    } else if master == Use::Cpu {
        None
    } else {
        Some(master_choice.map_or_else(Vec::new, |c| c.indices.clone()))
    };
    let rife = if prefs.stages && !rife_key.is_empty() {
        find_by_key(&choices, &rife_key).map_or_else(Vec::new, |c| c.keys.clone())
    } else {
        master_choice.map_or_else(Vec::new, |c| c.keys.clone())
    };
    hardware::set(Hardware {
        decode,
        svp,
        rife,
        encode,
    });
}

fn hardware_note(prefs: &Prefs, found: Option<&[GpuChoice]>) -> (&'static str, bool) {
    let Some(choices) = found else {
        return match prefs.hardware.as_str() {
            "cpu" => ("RIFE needs a GPU and isn't affected.", false),
            _ => ("", false),
        };
    };
    if choices.is_empty() {
        return ("No GPU found. SVP will use the CPU.", true);
    }
    let missing = SAVED_KEYS.with_borrow(|saved| {
        let gpu_missing = !saved.gpu.is_empty() && find_by_key(choices, &saved.gpu).is_none();
        let svp_missing = prefs.stages
            && !matches!(saved.svp.as_str(), "" | "cpu" | "gpu")
            && find_by_key(choices, &saved.svp).is_none();
        let rife_missing =
            prefs.stages && !saved.rife.is_empty() && find_by_key(choices, &saved.rife).is_none();
        gpu_missing || svp_missing || rife_missing
    });
    if missing {
        return ("Saved GPU isn't connected. Using the default.", true);
    }
    if prefs.hardware == "cpu" {
        return ("RIFE needs a GPU and isn't affected.", false);
    }
    let has_discrete = choices.iter().any(|c| !c.integrated);
    if !has_discrete {
        return ("Integrated GPU only. CPU may be faster.", true);
    }
    let active = SAVED_KEYS
        .with_borrow(|saved| find_by_key(choices, &saved.gpu).map(|c| (c.integrated, c.both)))
        .or_else(|| choices.first().map(|c| (c.integrated, c.both)));
    if let Some((integrated, both)) = active {
        if integrated {
            return ("Integrated GPU. Your discrete GPU is faster.", true);
        }
        if both {
            return ("Splits SVP and RIFE across both GPUs.", false);
        }
    }
    ("", false)
}

pub fn show_hardware(ui: &App, window: &Preferences) {
    sync_prefs_labels(ui);
    let prefs = ui.get_prefs();
    window.set_prefs(prefs.clone());
    let found = gpu_choices();
    let choices = found.as_deref().unwrap_or(&[]);
    let labels = |items: Vec<SharedString>| ModelRc::new(VecModel::from(items));
    let gpu_list: Vec<SharedString> = choices
        .iter()
        .map(|c| SharedString::from(c.label.as_str()))
        .collect();
    let mut svp_list = Vec::with_capacity(gpu_list.len() + 2);
    svp_list.push(SharedString::from("Default"));
    svp_list.extend(gpu_list.iter().cloned());
    svp_list.push(SharedString::from("CPU"));
    let mut rife_list = Vec::with_capacity(gpu_list.len() + 1);
    rife_list.push(SharedString::from("Default"));
    rife_list.extend(gpu_list.iter().cloned());
    window.set_gpu_choices(labels(gpu_list));
    window.set_svp_choices(labels(svp_list));
    window.set_rife_choices(labels(rife_list));
    let (note, alert) = hardware_note(&prefs, found.as_deref());
    window.set_gpu_note(note.into());
    window.set_gpu_alert(alert);
}

pub fn hardware_ready(ui: &App) {
    sync_prefs_labels(ui);
    apply_hardware(&ui.get_prefs());
    PREFS_WINDOW.with_borrow(|window| {
        if let Some(window) = window.as_ref().and_then(Weak::upgrade)
            && window.window().is_visible()
        {
            show_hardware(ui, &window);
        }
    });
}

fn update_saved_keys(old: &Prefs, new: &Prefs, choices: &[GpuChoice]) {
    SAVED_KEYS.with_borrow_mut(|saved| {
        if new.gpu != old.gpu {
            saved.gpu = choices
                .iter()
                .find(|c| c.label == new.gpu.as_str())
                .map(|c| c.key.clone())
                .unwrap_or_default();
        }
        if new.svp != old.svp {
            saved.svp = match new.svp.as_str() {
                "" | "Default" => String::new(),
                "CPU" | "cpu" => "cpu".to_owned(),
                "gpu" => "gpu".to_owned(),
                label => choices
                    .iter()
                    .find(|c| c.label == label)
                    .map(|c| c.key.clone())
                    .unwrap_or_default(),
            };
        }
        if new.rife != old.rife {
            saved.rife = match new.rife.as_str() {
                "" | "Default" => String::new(),
                label => choices
                    .iter()
                    .find(|c| c.label == label)
                    .map(|c| c.key.clone())
                    .unwrap_or_default(),
            };
        }
    });
}

pub fn attach(ui: &App, window: &Preferences) {
    PREFS_WINDOW.with_borrow_mut(|slot| *slot = Some(window.as_weak()));
    share_scroll(ui, &window.global::<System>());
    let (weak, shown) = (ui.as_weak(), window.as_weak());
    window.on_changed(move || {
        if let (Some(ui), Some(window)) = (weak.upgrade(), shown.upgrade()) {
            let old = ui.get_prefs();
            let new = window.get_prefs();
            let found = gpu_choices();
            update_saved_keys(&old, &new, found.as_deref().unwrap_or(&[]));
            ui.set_prefs(Prefs {
                snapping: old.snapping,
                ..new
            });
            ui.set_updates(window.get_updates());
            let (note, alert) = hardware_note(&ui.get_prefs(), found.as_deref());
            window.set_gpu_note(note.into());
            window.set_gpu_alert(alert);
            apply_scroll(&ui);
            share_scroll(&ui, &window.global::<System>());
            ui.invoke_prefs_changed();
        }
    });
    let shown = window.as_weak();
    window.on_choose_folder(move || {
        let shown = shown.clone();
        let _ = slint::spawn_local(async move {
            let folder = rfd::AsyncFileDialog::new().pick_folder().await;
            if let (Some(folder), Some(window)) = (folder, shown.upgrade()) {
                let mut prefs = window.get_prefs();
                prefs.folder = folder.path().to_string_lossy().as_ref().into();
                window.set_prefs(prefs);
                window.invoke_changed();
            }
        });
    });
}

#[cfg(windows)]
fn system_scroll() -> bool {
    const LIST_BOX_SCROLL: u32 = 0x1006;
    const ANIMATION_EFFECTS: u32 = 0x1042;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            parameter: u32,
            value: *mut std::ffi::c_void,
            write: u32,
        ) -> i32;
    }
    let on = |action| {
        let mut value = 1i32;
        unsafe { SystemParametersInfoW(action, 0, (&raw mut value).cast(), 0) };
        value != 0
    };
    on(LIST_BOX_SCROLL) && on(ANIMATION_EFFECTS)
}

#[cfg(target_os = "macos")]
fn system_scroll() -> bool {
    let read = |domain: &str, key: &str| {
        let output = std::process::Command::new("defaults")
            .args(["read", domain, key])
            .output();
        output.map_or(String::new(), |output| {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        })
    };
    read("-g", "NSScrollAnimationEnabled") != "0"
        && read("com.apple.universalaccess", "reduceMotion") != "1"
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_scroll() -> bool {
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"));
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or(home)
        .unwrap_or_default();
    let read = |file: &str| std::fs::read_to_string(config.join(file)).unwrap_or_default();
    let line = |text: String, key: &str, off: &[&str]| {
        let value = |line: &str| Some(line.split_once('=')?.1.trim().to_owned());
        let lines = text
            .lines()
            .filter(|line| line.trim_start().starts_with(key));
        !lines
            .filter_map(value)
            .any(|value| off.contains(&value.as_str()))
    };
    let kde = read("kdeglobals");
    let gtk = |file| line(read(file), "gtk-enable-animations", &["0", "false"]);
    let gnome = || {
        let output = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .output();
        output.map_or(true, |output| output.stdout.trim_ascii() != b"false")
    };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    line(kde.clone(), "SmoothScroll", &["false"])
        && line(kde, "AnimationDurationFactor", &["0"])
        && gtk("gtk-3.0/settings.ini")
        && gtk("gtk-4.0/settings.ini")
        && (desktop.contains("KDE") || gnome())
}

pub fn apply_scroll(ui: &App) {
    static SYSTEM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = match ui.get_prefs().scrolling.as_str() {
        "on" => true,
        "off" => false,
        _ => *SYSTEM.get_or_init(system_scroll),
    };
    ui.global::<System>().set_smooth_scroll(on);
}

pub fn share_scroll(ui: &App, system: &System<'_>) {
    system.set_smooth_scroll(ui.global::<System>().get_smooth_scroll());
}

pub fn wire(ui: &App, state: &Shared) {
    let weak = ui.as_weak();
    ui.on_resized(move || {
        if let Some(ui) = weak.upgrade() {
            save_preferences(&ui);
        }
    });

    ui.on_effort_tip(|settings, choice, _| {
        let mut config = Config::default();
        apply(&settings, &mut config);
        let choice = Effort::parse(&choice).unwrap_or_default();
        effort(&config.output, choice).into()
    });
    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_munched(move || {
        if let Some(ui) = weak.upgrade() {
            save_preferences(&ui);
            refresh(&ui, &shared);
        }
    });

    let weak = ui.as_weak();
    ui.on_secret_tapped(move |taps| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let text = if taps >= 7 {
            ui.set_prefs(Prefs {
                secret: true,
                ..ui.get_prefs()
            });
            save_preferences(&ui);
            "Secret quality options are on".to_string()
        } else if taps == 6 {
            "1 click away from secret quality options".to_string()
        } else {
            format!("{} clicks away from secret quality options", 7 - taps)
        };
        say(&ui, text, Note::Brief, -1.0);
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_changed(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut state = lock(&shared);
        // a drag of one control is one step, a change of another control starts a new one
        let mut next = state.current(&ui).config.clone();
        apply(&ui.get_settings(), &mut next);
        models(&ui, &mut next.rife);
        let (old, new) = (state.current(&ui).config.to_ini(), next.to_ini());
        let changed = old.lines().zip(new.lines()).enumerate();
        let changed: Vec<usize> = changed
            .filter(|(_, (a, b))| a != b)
            .map(|line| line.0)
            .collect();
        // a field that commits twice changes nothing the second time, unless the other clips take it
        let current = state.current(&ui);
        let (link, origin) = (current.link, current.origin.clone());
        let spreads = aimed(&ui, &mut state).iter().any(|entry| {
            taken(&next, &entry.config) != entry.config
                || kept(&entry.clip, origin.as_ref()).map(|origin| origin.path)
                    != entry.origin.as_ref().map(|origin| origin.path.clone())
        });
        if !changed.is_empty() || spreads {
            record(&ui, &mut state, &format!("settings {link} {changed:?}"));
        }
        let entry = state.current(&ui);
        apply(&ui.get_settings(), &mut entry.config);
        models(&ui, &mut entry.config.rife);
        // a value that is not valid goes back to the last good one
        ui.set_settings(settings(&entry.config));
        ui.set_unsaved(unsaved(entry));
        spread(&ui, &mut state);
        drop(state);
        refresh(&ui, &shared);
    });

    let weak = ui.as_weak();
    ui.on_choose_lut(move || {
        pick(&weak, "LUT", &["cube"], |ui, files| {
            let mut settings = ui.get_settings();
            settings.lut = files[0].to_string_lossy().as_ref().into();
            settings.grade = true;
            ui.set_settings(settings);
            ui.invoke_changed();
        });
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_rescope(move |scope| {
        let again = scope.clone();
        if let Some(ui) = weak.upgrade()
            && left(&ui, &shared, move |ui| ui.invoke_rescope(again))
        {
            ui.set_scope(scope);
            ui.invoke_changed();
        }
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_choose_config(move |name| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let again = name.clone();
        if !left(&ui, &shared, move |ui| ui.invoke_choose_config(again)) {
            return load(&ui, &mut lock(&shared));
        }
        let mut state = lock(&shared);
        let found = config::entries(&state.current(&ui).clip);
        if let Some(found) = found
            .into_iter()
            .find(|entry| label(entry) == name.as_str())
        {
            record(&ui, &mut state, "");
            stale(&found.path);
            let loaded = config::read(found);
            let entry = state.current(&ui);
            entry.config = loaded.config;
            entry.origin = loaded.entry;
            // load fits the config to this computer, the other clips take the fitted one
            load(&ui, &mut state);
            spread(&ui, &mut state);
        }
        load(&ui, &mut state);
        drop(state);
        refresh(&ui, &shared);
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_save_config(move || {
        if let Some(ui) = weak.upgrade() {
            save(&ui, &shared, None);
        }
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_new_config(move |name| {
        if let Some(ui) = weak.upgrade() {
            save(&ui, &shared, Some(&name));
        }
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_delete_config(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !left(&ui, &shared, |ui| ui.invoke_delete_config()) {
            return;
        }
        let mut state = lock(&shared);
        let Some(origin) = state.current(&ui).origin.clone() else {
            return;
        };
        // a file that undo brought back as the preset is already gone
        let result = std::fs::remove_file(&origin.path).or_else(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        });
        stale(&origin.path);
        if result.is_err() {
            drop(state);
            return report(&ui, result, "Deleted");
        }
        record(&ui, &mut state, "");
        let entry = state.current(&ui);
        let loaded = config::load(&entry.clip, false, "default");
        entry.config = loaded.config;
        entry.origin = loaded.entry;
        load(&ui, &mut state);
        spread(&ui, &mut state);
        drop(state);
        refresh(&ui, &shared);
        report(&ui, result, "Deleted");
    });

    let weak = ui.as_weak();
    ui.on_choose_theme(move |name| {
        if let Some(ui) = weak.upgrade() {
            ui.set_light_available(themes::has_light(&name));
            themes::apply(&ui, &name, ui.get_light());
            save_preferences(&ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_preview_theme(move |name| {
        if let Some(ui) = weak.upgrade() {
            themes::apply(&ui, &name, ui.get_light());
        }
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    ui.on_prefs_changed(move || {
        if let Some(ui) = weak.upgrade() {
            // only the cache switch changes what the preview shows
            let cached = cache::enabled();
            limit(&ui);
            if cache::enabled() != cached {
                crate::view::seek(&ui, &shared);
            }
            if !ui.get_prefs().secret && ui.get_mode() == Mode::Munch {
                ui.set_mode(Mode::Render);
            }
            if ui.get_prefs().autofit {
                crate::view::fit(&ui, &shared);
            }
            crate::project::schedule(&ui, &shared);
            save_preferences(&ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_save_preferences(move || {
        if let Some(ui) = weak.upgrade() {
            save_preferences(&ui);
        }
    });

    let code = ui.global::<Code>();
    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    code.on_share(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut config = settled(lock(&shared).current(&ui));
        let words = words::encode(&config).into_iter().map(Into::into);
        let code = ui.global::<Code>();
        code.set_words(ModelRc::new(VecModel::from_iter(words)));
        let lut = !config.color.lut.is_empty();
        config.color.lut.clear();
        let about = match words::changes(&Config::default(), &config).len() {
            0 => "Same as default".to_owned(),
            1 => "1 change from default".to_owned(),
            count => format!("{count} changes from default"),
        };
        let about = if lut {
            about + ", without the LUT"
        } else {
            about
        };
        code.set_about(about.into());
    });

    let weak = ui.as_weak();
    code.on_copy(move || {
        if let Some(ui) = weak.upgrade() {
            let words: Vec<String> = ui
                .global::<Code>()
                .get_words()
                .iter()
                .map(Into::into)
                .collect();
            ui.invoke_copy(words.join(" ").into());
        }
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    code.on_check(move |text| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let (result, valid, bad) = match decoded(&ui, &shared, &text) {
            _ if text.trim().is_empty() => (String::new(), false, false),
            Err(words::Wrong::Typing) => (String::new(), false, false),
            Err(words::Wrong::Short) => ("Not a full code yet".to_owned(), false, false),
            Err(words::Wrong::Word(word)) => (format!("\"{word}\" isn't a code word"), false, true),
            Err(words::Wrong::Code) => (
                "This code doesn't work. Check the words.".to_owned(),
                false,
                true,
            ),
            Ok((current, config)) => {
                let changes: Vec<String> = words::changes(&current, &config)
                    .into_iter()
                    .map(|(section, key, value)| change(section, key, &value))
                    .collect();
                let listed = match changes.len() {
                    0..=8 => changes.join(", "),
                    count => format!("{} and {} more", changes[..6].join(", "), count - 6),
                };
                let clip = selected(&ui).is_some() && ui.get_scope() == "this clip";
                let place = if clip { " on this clip" } else { "" };
                let model = &config.rife.model;
                let rife = config.interpolation.enabled
                    && config.interpolation.engine == Engine::Rife
                    || config.pre.enabled;
                let missing = rife && !config::models().contains(model);
                let missing = if missing {
                    format!(". {model} isn't installed.")
                } else {
                    String::new()
                };
                match changes.len() {
                    0 => ("Matches your settings".to_owned(), false, false),
                    _ => (format!("Sets {listed}{place}{missing}"), true, false),
                }
            }
        };
        let code = ui.global::<Code>();
        code.set_bad(bad);
        code.set_result(result.into());
        code.set_valid(valid);
    });

    let (weak, shared) = (ui.as_weak(), Arc::clone(state));
    code.on_apply(move |text| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let again = text.clone();
        if !left(&ui, &shared, move |ui| {
            ui.global::<Code>().invoke_apply(again)
        }) {
            return;
        }
        if let Ok((_, config)) = decoded(&ui, &shared, &text) {
            ui.set_settings(settings(&config));
            ui.invoke_changed();
        }
    });
}

fn decoded(ui: &App, state: &Shared, text: &str) -> Result<(Config, Config), words::Wrong> {
    let mut config = words::decode(text)?;
    let current = lock(state).current(ui).config.clone();
    config.color.lut = current.color.lut.clone();
    Ok((current, config))
}

fn change(section: &str, key: &str, value: &str) -> String {
    let on = if value == "yes" { "on" } else { "off" };
    match (section, key) {
        ("dedup", "enabled") => format!("dedup {on}"),
        ("dedup", "repeats") => format!("repeats replaced {value}%"),
        ("pre-interpolation", "enabled") => format!("pre-interpolation {on}"),
        ("pre-interpolation", "fps") => format!("pre-interpolation {value} fps"),
        ("interpolation", "enabled") => format!("interpolation {on}"),
        ("interpolation", "fps") => format!("interpolation {value} fps"),
        ("interpolation", "algorithm") => {
            let look = LOOKS.iter().find(|look| look.0.name() == value);
            format!("look {}", look.map_or(value, |look| look.1))
        }
        ("interpolation", "half size") => format!("half-size analysis {on}"),
        ("interpolation", "fast mode") => format!("fast mode {on}"),
        ("mask", "enabled") => format!("masking {on}"),
        ("mask", "method") => format!("masking {value}"),
        ("mask", "peel limit") => format!("peel limit {value}"),
        ("mask", "image") => format!("mask {value}"),
        ("blending", "enabled") => format!("blending {on}"),
        ("blending", "fps") => format!("blending {value} fps"),
        ("color", "enabled") => format!("color {on}"),
        ("upscale", "enabled") => format!("upscale {on}"),
        ("upscale", "method") => format!("upscale {value}"),
        ("output", "size") => format!("size {value} MB"),
        ("output", "audio") => format!("audio tracks {value}"),
        ("output", "options") if value.is_empty() => "no options".to_owned(),
        (_, key) => format!("{key} {value}"),
    }
}

// the config of the current clip goes to the chosen clips, or to all clips
// the clips that a change of the settings is for, with the draft when it is for all
pub fn aimed<'a>(ui: &App, state: &'a mut State) -> Vec<&'a mut Entry> {
    let chosen = crate::edit::chosen(ui, state);
    let all = selected(ui).is_none() || ui.get_scope() == "all clips";
    let State { entries, draft, .. } = state;
    let videos = entries
        .iter_mut()
        .filter(|entry| entry.audio.is_none() && (all || chosen.contains(&entry.link)));
    videos.chain(all.then_some(draft)).collect()
}

fn spread(ui: &App, state: &mut State) {
    let entry = state.current(ui);
    let (config, origin) = (entry.config.clone(), entry.origin.clone());
    for other in aimed(ui, state) {
        other.origin = kept(&other.clip, origin.as_ref());
        other.config = taken(&config, &other.config);
    }
}

// a folder preset stays with the clips of that folder, the draft takes any preset
pub fn kept(clip: &Path, origin: Option<&config::Entry>) -> Option<config::Entry> {
    let folder = clip
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty());
    let near = |origin: &&config::Entry| {
        !origin.local || folder.is_none() || folder == origin.path.parent()
    };
    origin.filter(near).cloned()
}

// the settings a clip takes from another, the mask editor's draft goes only to the clips in it, and they keep it
fn taken(config: &Config, other: &Config) -> Config {
    let mut config = config.clone();
    if (other.mask.image == DRAFT) != (config.mask.image == DRAFT) {
        config.mask.clone_from(&other.mask);
    }
    config
}
