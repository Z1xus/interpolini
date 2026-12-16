use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};

use libloading::Library;

use crate::budget;
use crate::config::{Algorithm, Blending, Interpolation, Mask, Masking, Speed, Tuning};
use crate::hardware;
use crate::{Error, Result};

const YUV420P8: i32 = 0;
const YUV444P8: i32 = 1;
const YUV420P10: i32 = 2;
const YUV444P10: i32 = 5;
const YUV420P16: i32 = 3;
const YUV444P16: i32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VideoInfo {
    format: i32,
    width: i32,
    height: i32,
    fps_num: i64,
    fps_den: i64,
    num_frames: i32,
}

pub type Raw = *mut c_void;
type Text = *const c_char;
type ReadFn = unsafe extern "C" fn(Raw, i32, *const *mut u8, *const isize) -> i32;
type ReleaseFn = unsafe extern "C" fn(Raw);
type NeedFn = unsafe extern "C" fn(Raw, i32, *mut i32) -> i32;
type RenderFn =
    unsafe extern "C" fn(Raw, i32, *const Raw, i32, *const *mut u8, *const isize) -> i32;

// the most input frames that a map reads for one frame
pub const NEEDED: usize = 8;

api! {
    error: b"osvp_error\0" fn() -> Text;
    error_callback: b"osvp_error_callback\0" fn() -> i32;
    create: b"osvp_create\0" fn(Text) -> Raw;
    destroy: b"osvp_destroy\0" fn(Raw);
    source: b"osvp_source\0" fn(Raw, *const VideoInfo, ReadFn, ReleaseFn, Raw) -> Raw;
    map: b"osvp_map\0" fn(Raw, *const VideoInfo, Raw, NeedFn, RenderFn, ReleaseFn, Raw) -> Raw;
    smooth_fps: b"osvp_smooth_fps\0" fn(Raw, Raw, Text, Text, Text, i32) -> Raw;
    smooth_fps_blend: b"osvp_smooth_fps_blend\0"
        fn(Raw, Raw, Text, Text, Text, i32, *const f64, i32, i64, i64, f64) -> Raw;
    still: b"osvp_still\0" fn(Raw, Raw, Raw, f64, f64, f64) -> Raw;
    layer: b"osvp_layer\0" fn(Raw, Raw, Text, Text, i32, f64) -> Raw;
    peel: b"osvp_peel\0" fn(Raw, Raw, Raw) -> Raw;
    unpeel: b"osvp_unpeel\0" fn(Raw, Raw, Raw, Raw) -> Raw;
    clip_info: b"osvp_clip_info\0" fn(Raw, *mut VideoInfo);
    clip_free: b"osvp_clip_free\0" fn(Raw);
    clip_set_end: b"osvp_clip_set_end\0" fn(Raw, i32);
    get_frame: b"osvp_get_frame\0" fn(Raw, i32) -> Raw;
    frame_data: b"osvp_frame_data\0" fn(Raw, i32) -> *const u8;
    frame_stride: b"osvp_frame_stride\0" fn(Raw, i32) -> isize;
    frame_free: b"osvp_frame_free\0" fn(Raw);
    set_threads: b"osvp_set_threads\0" fn(i32);
}

type GetFrameStep = unsafe extern "C" fn(Raw, i32, i32) -> Raw;

pub struct Svp {
    get_frame_step: Option<GetFrameStep>,
    api: &'static Api,
    context: Raw,
}

unsafe impl Send for Svp {}
unsafe impl Sync for Svp {}

impl Drop for Svp {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.context) };
    }
}

pub trait Reader: Send + Sync + 'static {
    fn read(&self, n: i32, planes: [*mut u8; 3], strides: [isize; 3]) -> Result<()>;
}

pub trait Map: Send + Sync + 'static {
    fn need(&self, n: i32, out: &mut [i32; NEEDED]) -> usize;

    fn passthrough(&self, _n: i32) -> Option<i32> {
        None
    }

    fn render(
        &self,
        n: i32,
        inputs: &[&Frame],
        planes: [*mut u8; 3],
        strides: [isize; 3],
    ) -> Result<()>;
}

type Reason = Arc<Mutex<Option<String>>>;

struct Cell<T> {
    value: RwLock<Option<(&'static Api, T)>>,
    reason: Reason,
}

fn run<T>(user: Raw, call: impl FnOnce(&'static Api, &T) -> Result<()>) -> i32 {
    let cell = unsafe { &*user.cast::<Cell<T>>() };
    let value = cell
        .value
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    let done = value
        .as_ref()
        .is_some_and(|(api, value)| match call(api, value) {
            Ok(()) => true,
            Err(error) => {
                *cell.reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(error.0);
                false
            }
        });
    i32::from(!done)
}

unsafe extern "C" fn read<R: Reader>(
    user: Raw,
    n: i32,
    planes: *const *mut u8,
    strides: *const isize,
) -> i32 {
    let (planes, strides) = unsafe { (*planes.cast(), *strides.cast()) };
    run(user, |_, reader: &R| reader.read(n, planes, strides))
}

static MAP_PASS: OnceLock<bool> = OnceLock::new();

unsafe extern "C" fn need<M: Map>(user: Raw, n: i32, frames: *mut i32) -> i32 {
    let cell = unsafe { &*user.cast::<Cell<M>>() };
    let value = cell
        .value
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some((api, map)) = value.as_ref() {
        let pass = *MAP_PASS
            .get_or_init(|| unsafe { api._library.get::<Raw>(b"osvp_map_pass\0").is_ok() });
        if pass && let Some(index) = map.passthrough(n) {
            unsafe { *frames = index };
            return -1;
        }
    }
    let mut needed = [0; NEEDED];
    let count = value
        .as_ref()
        .map_or(0, |(_, map)| map.need(n, &mut needed).min(NEEDED));
    unsafe { std::ptr::copy_nonoverlapping(needed.as_ptr(), frames, count) };
    count as i32
}

unsafe extern "C" fn render<M: Map>(
    user: Raw,
    n: i32,
    inputs: *const Raw,
    count: i32,
    planes: *const *mut u8,
    strides: *const isize,
) -> i32 {
    let count = usize::try_from(count).unwrap_or(0).min(NEEDED);
    let raw_inputs = unsafe { std::slice::from_raw_parts(inputs, count) };
    let (planes, strides) = unsafe { (*planes.cast(), *strides.cast()) };
    run(user, |api, map: &M| {
        let owned = std::array::from_fn::<_, NEEDED, _>(|i| {
            let raw = raw_inputs.get(i).copied().unwrap_or(std::ptr::null_mut());
            ManuallyDrop::new(Frame { api, raw })
        });
        let refs: [&Frame; NEEDED] = std::array::from_fn(|i| &*owned[i]);
        map.render(n, &refs[..count], planes, strides)
    })
}

unsafe extern "C" fn release<T>(user: Raw) {
    drop(unsafe { Box::from_raw(user.cast::<Cell<T>>()) });
}

pub struct Clip {
    svp: Arc<Svp>,
    raw: Raw,
    close: Option<Box<dyn Fn() + Send + Sync>>,
    reason: Option<Reason>,
    parents: Vec<Arc<Clip>>,
}

unsafe impl Send for Clip {}
unsafe impl Sync for Clip {}

impl Drop for Clip {
    fn drop(&mut self) {
        // the reader goes now, and the host frees its cell when it is done with the clip
        if let Some(close) = &self.close {
            close();
        }
        unsafe { (self.svp.api.clip_free)(self.raw) };
    }
}

pub struct Frame {
    api: &'static Api,
    raw: Raw,
}

unsafe impl Send for Frame {}
unsafe impl Sync for Frame {}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { (self.api.frame_free)(self.raw) };
    }
}

impl Frame {
    pub fn data(&self, plane: usize) -> *const u8 {
        unsafe { (self.api.frame_data)(self.raw, plane as i32) }
    }

    pub fn stride(&self, plane: usize) -> usize {
        unsafe { (self.api.frame_stride)(self.raw, plane as i32) as usize }
    }

    pub fn identical(&self, other: &Self, width: usize, height: usize, chroma: usize) -> bool {
        (0..3).all(|plane| {
            let shift = if plane == 0 { 0 } else { chroma };
            let (width, height) = (width >> shift, height >> shift);
            let (a, b) = (self.data(plane), other.data(plane));
            let (sa, sb) = (self.stride(plane), other.stride(plane));
            if a == b && sa == sb {
                return true;
            }
            (0..height).all(|y| unsafe {
                std::slice::from_raw_parts(a.add(y * sa), width)
                    == std::slice::from_raw_parts(b.add(y * sb), width)
            })
        })
    }

    pub fn copy(
        &self,
        planes: [*mut u8; 3],
        strides: [isize; 3],
        width: usize,
        height: usize,
        chroma: usize,
    ) {
        for plane in 0..3 {
            let shift = if plane == 0 { 0 } else { chroma };
            let (width, height) = (width >> shift, height >> shift);
            let (src, stride) = (self.data(plane), self.stride(plane));
            let (dst, pitch) = (planes[plane], strides[plane]);
            if stride == width && pitch == width as isize {
                unsafe { std::ptr::copy_nonoverlapping(src, dst, width * height) };
                continue;
            }
            for y in 0..height {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src.add(y * stride),
                        dst.offset(y as isize * pitch),
                        width,
                    );
                }
            }
        }
    }
}

pub struct Shape {
    pub depth: u8,
    pub yuv444: bool,
    pub width: u32,
    pub height: u32,
    pub fps: (i64, i64),
    pub frames: i32,
}

impl Shape {
    fn info(&self) -> VideoInfo {
        VideoInfo {
            format: match (self.depth, self.yuv444) {
                (10, false) => YUV420P10,
                (10, true) => YUV444P10,
                (16, false) => YUV420P16,
                (16, true) => YUV444P16,
                (_, false) => YUV420P8,
                (_, true) => YUV444P8,
            },
            width: self.width as i32,
            height: self.height as i32,
            fps_num: self.fps.0,
            fps_den: self.fps.1,
            num_frames: self.frames,
        }
    }
}

static API: OnceLock<std::result::Result<Api, String>> = OnceLock::new();
static SHARED: Mutex<Weak<Svp>> = Mutex::new(Weak::new());

pub fn retune() {
    if let Some(Ok(api)) = API.get() {
        unsafe { (api.set_threads)(budget::svp_threads() as i32) };
    }
}

const GPU_AVAILABLE: u32 = 1 << 0;
const GPU_COMPILER: u32 = 1 << 1;
const GPU_IMAGES: u32 = 1 << 2;
const GPU_UUID: u32 = 1 << 3;
const GPU_PCI: u32 = 1 << 4;

#[repr(C)]
struct GpuInfo {
    size: u32,
    index: i32,
    vendor_id: u32,
    compute_units: u32,
    unified_memory: i32,
    flags: u32,
    name: [c_char; 256],
    driver: [c_char; 128],
    uuid: [u8; 16],
    pci: [u32; 4],
}

impl Default for GpuInfo {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            index: -1,
            vendor_id: 0,
            compute_units: 0,
            unified_memory: -1,
            flags: 0,
            name: [0; 256],
            driver: [0; 128],
            uuid: [0; 16],
            pci: [0; 4],
        }
    }
}

fn load_api(directory: &Path) -> std::result::Result<&'static Api, String> {
    API.get_or_init(|| {
        let path = directory.join(libloading::library_filename("open_svpflow"));
        let library = unsafe { Library::new(&path) }
            .map_err(|error| format!("cannot load {}: {error}", path.display()))?;
        Api::load(library).map_err(|error| error.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub(crate) fn gpus(directory: &Path) -> Option<Vec<hardware::Gpu>> {
    let api = load_api(directory).ok()?;
    type Query = unsafe extern "C" fn(i32, *mut GpuInfo) -> i32;
    let query = unsafe { api._library.get::<Query>(b"osvp_gpu_info\0") }.ok()?;
    let count = unsafe { query(0, std::ptr::null_mut()) };
    if count <= 0 {
        return Some(Vec::new());
    }
    let usable = GPU_AVAILABLE | GPU_COMPILER | GPU_IMAGES;
    let mut found = Vec::with_capacity(count as usize);
    for rank in 0..count {
        let mut info = GpuInfo::default();
        if unsafe { query(rank, &raw mut info) } == 0 || info.index < 0 {
            continue;
        }
        if (info.flags & usable) != usable {
            continue;
        }
        let name = unsafe { CStr::from_ptr(info.name.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        let key = if (info.flags & GPU_UUID) != 0 && info.uuid.iter().any(|&b| b != 0) {
            let mut text = String::with_capacity(5 + 32);
            text.push_str("uuid:");
            for byte in info.uuid {
                use std::fmt::Write;
                let _ = write!(text, "{byte:02x}");
            }
            text
        } else if (info.flags & GPU_PCI) != 0 {
            let [d, b, dev, f] = info.pci;
            format!("pci:{d:04x}:{b:02x}:{dev:02x}.{f:x}")
        } else {
            format!("#{rank}")
        };
        found.push(hardware::Gpu {
            index: info.index,
            name,
            vendor: info.vendor_id,
            units: info.compute_units,
            integrated: info.unified_memory == 1,
            key,
        });
    }
    Some(found)
}

impl Svp {
    pub fn load(directory: &Path) -> Result<Arc<Self>> {
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = shared.upgrade() {
            retune();
            return Ok(existing);
        }
        let api = load_api(directory)?;
        retune();
        let directory = CString::new(directory.to_string_lossy().as_bytes())
            .map_err(|error| error.to_string())?;
        let context = unsafe { (api.create)(directory.as_ptr()) };
        if context.is_null() {
            return Err(unsafe { error(api, None) });
        }
        let get_frame_step = unsafe { api._library.get::<GetFrameStep>(b"osvp_get_frame_step\0") }
            .ok()
            .map(|symbol| *symbol);
        let svp = Arc::new(Self {
            api,
            context,
            get_frame_step,
        });
        *shared = Arc::downgrade(&svp);
        Ok(svp)
    }

    fn clip(self: &Arc<Self>, raw: Raw) -> Result<Clip> {
        if raw.is_null() {
            return Err(unsafe { error(self.api, None) });
        }
        Ok(Clip {
            svp: Arc::clone(self),
            raw,
            close: None,
            reason: None,
            parents: Vec::new(),
        })
    }

    // the host frees the cell with the clip, but not when it makes no clip
    fn attach<T: Send + Sync + 'static>(
        self: &Arc<Self>,
        value: T,
        make: impl FnOnce(Raw) -> Raw,
    ) -> Result<Clip> {
        let reason = Reason::default();
        let cell = Box::into_raw(Box::new(Cell {
            value: RwLock::new(Some((self.api, value))),
            reason: Arc::clone(&reason),
        })) as usize;
        let raw = make(cell as Raw);
        let mut clip = self
            .clip(raw)
            .inspect_err(|_| unsafe { release::<T>(cell as Raw) })?;
        clip.close = Some(Box::new(move || {
            let cell = unsafe { &*(cell as *const Cell<T>) };
            drop(cell.value.write().map(|mut value| value.take()));
        }));
        clip.reason = Some(reason);
        Ok(clip)
    }

    pub fn source<R: Reader>(self: &Arc<Self>, shape: &Shape, reader: R) -> Result<Clip> {
        let info = shape.info();
        self.attach(reader, |user| unsafe {
            (self.api.source)(self.context, &raw const info, read::<R>, release::<R>, user)
        })
    }

    pub fn map<M: Map>(
        self: &Arc<Self>,
        shape: &Shape,
        input: Arc<Clip>,
        map: M,
        lanes: i32,
    ) -> Result<Clip> {
        let info = shape.info();
        let (need, render, release) = (need::<M>, render::<M>, release::<M>);
        let clip = self.attach(map, |user| unsafe {
            (self.api.map)(
                self.context,
                &raw const info,
                input.raw,
                need,
                render,
                release,
                user,
            )
        })?;
        type Limit = unsafe extern "C" fn(Raw, i32);
        if let Ok(limit) = unsafe { self.api._library.get::<Limit>(b"osvp_map_parallelism\0") } {
            unsafe { limit(clip.raw, lanes) };
        }
        Ok(clip.keep(input))
    }

    pub fn smooth(self: &Arc<Self>, source: &Clip, options: &Options) -> Result<Clip> {
        let Options {
            supers,
            analyse,
            smooth,
            half,
        } = options;
        self.clip(unsafe {
            (self.api.smooth_fps)(
                self.context,
                source.raw,
                supers.as_ptr(),
                analyse.as_ptr(),
                smooth.as_ptr(),
                i32::from(*half),
            )
        })
    }

    pub fn smooth_blend(
        self: &Arc<Self>,
        source: &Clip,
        options: &Options,
        weights: &[f64],
        blending: &Blending,
    ) -> Result<Clip> {
        let Options {
            supers,
            analyse,
            smooth,
            half,
        } = options;
        self.clip(unsafe {
            (self.api.smooth_fps_blend)(
                self.context,
                source.raw,
                supers.as_ptr(),
                analyse.as_ptr(),
                smooth.as_ptr(),
                i32::from(*half),
                weights.as_ptr(),
                weights.len() as i32,
                i64::from(blending.fps),
                1,
                f64::from(blending.gamma),
            )
        })
    }

    pub fn still(self: &Arc<Self>, clip: Clip, source: &Arc<Clip>, mask: &Mask) -> Result<Clip> {
        let [limit, edge, tolerance] = [mask.limit, mask.edge, mask.tolerance].map(f64::from);
        let raw =
            unsafe { (self.api.still)(self.context, clip.raw, source.raw, limit, edge, tolerance) };
        Ok(self.clip(raw)?.keep(clip).keep(Arc::clone(source)))
    }

    fn optional<T>(&self, symbol: &[u8]) -> Result<libloading::Symbol<'_, T>> {
        let found = unsafe { self.api._library.get(symbol) };
        found.map_err(|_| "this open-svpflow has no image masks, update it".into())
    }

    pub fn mask(self: &Arc<Self>, pixels: &[u8], width: u32, height: u32) -> Result<Stencil> {
        let create = self
            .optional::<unsafe extern "C" fn(*const u8, i32, i32) -> i64>(b"osvp_mask_create\0")?;
        let id = unsafe { create(pixels.as_ptr(), width as i32, height as i32) };
        if id == 0 {
            return Err(unsafe { error(self.api, None) });
        }
        Ok(Stencil {
            svp: Arc::clone(self),
            id,
        })
    }

    pub fn hold(
        self: &Arc<Self>,
        clip: Clip,
        source: &Arc<Clip>,
        stencil: &Stencil,
    ) -> Result<Clip> {
        let hold =
            self.optional::<unsafe extern "C" fn(Raw, Raw, Raw, i64) -> Raw>(b"osvp_hold\0")?;
        let raw = unsafe { hold(self.context, clip.raw, source.raw, stencil.id) };
        Ok(self.clip(raw)?.keep(clip).keep(Arc::clone(source)))
    }

    pub fn layer(self: &Arc<Self>, source: &Clip, options: &Options, limit: f32) -> Result<Clip> {
        let Options {
            supers,
            analyse,
            half,
            ..
        } = options;
        self.clip(unsafe {
            (self.api.layer)(
                self.context,
                source.raw,
                supers.as_ptr(),
                analyse.as_ptr(),
                i32::from(*half),
                f64::from(limit),
            )
        })
    }

    pub fn peel(self: &Arc<Self>, source: &Clip, layer: &Clip) -> Result<Clip> {
        self.clip(unsafe { (self.api.peel)(self.context, source.raw, layer.raw) })
    }

    pub fn unpeel(
        self: &Arc<Self>,
        clip: Clip,
        source: &Arc<Clip>,
        layer: &Arc<Clip>,
    ) -> Result<Clip> {
        let raw = unsafe { (self.api.unpeel)(self.context, clip.raw, source.raw, layer.raw) };
        let clip = self.clip(raw)?.keep(clip);
        Ok(clip.keep(Arc::clone(source)).keep(Arc::clone(layer)))
    }
}

pub struct Stencil {
    svp: Arc<Svp>,
    id: i64,
}

impl Drop for Stencil {
    fn drop(&mut self) {
        let free = self
            .svp
            .optional::<unsafe extern "C" fn(i64)>(b"osvp_mask_free\0");
        if let Ok(free) = free {
            unsafe { free(self.id) };
        }
    }
}

unsafe fn error(api: &Api, clip: Option<&Clip>) -> Error {
    let host = unsafe { CStr::from_ptr((api.error)()) }.to_string_lossy();
    let ours = unsafe { (api.error_callback)() } == 1;
    let reason = clip.filter(|_| ours).and_then(Clip::reason);
    let small = ["non-valid number of levels", "wrong super clip"];
    if small.iter().any(|text| host.contains(text)) {
        return Error("the picture is too small to interpolate".into());
    }
    Error(reason.unwrap_or_else(|| host.into_owned()))
}

impl Clip {
    fn reason(&self) -> Option<String> {
        let own = self
            .reason
            .as_ref()
            .and_then(|reason| reason.lock().unwrap_or_else(PoisonError::into_inner).take());
        own.or_else(|| self.parents.iter().find_map(|parent| parent.reason()))
    }

    pub fn keep(mut self, parent: impl Into<Arc<Clip>>) -> Self {
        self.parents.push(parent.into());
        self
    }

    pub fn shape(&self) -> Shape {
        let mut info = VideoInfo::default();
        unsafe { (self.svp.api.clip_info)(self.raw, &raw mut info) };
        Shape {
            depth: match info.format {
                YUV420P10 | YUV444P10 => 10,
                YUV420P16 | YUV444P16 => 16,
                _ => 8,
            },
            yuv444: matches!(info.format, YUV444P8 | YUV444P10 | YUV444P16),
            width: info.width as u32,
            height: info.height as u32,
            fps: (info.fps_num, info.fps_den),
            frames: info.num_frames,
        }
    }

    pub fn end(&self, last: i32) {
        unsafe { (self.svp.api.clip_set_end)(self.raw, last) };
    }

    pub fn frame(&self, n: i32, step: i32) -> Result<Frame> {
        let raw = match self.svp.get_frame_step {
            Some(get) => unsafe { get(self.raw, n, step) },
            None => {
                if step > 1 {
                    self.end(0);
                }
                unsafe { (self.svp.api.get_frame)(self.raw, n) }
            }
        };
        if raw.is_null() {
            return Err(unsafe { error(self.svp.api, Some(self)) });
        }
        Ok(Frame {
            api: self.svp.api,
            raw,
        })
    }
}

pub struct Options {
    supers: CString,
    analyse: CString,
    smooth: CString,
    half: bool,
}

impl Options {
    // stolen from smoothie with love <3
    pub fn new(
        interpolation: &Interpolation,
        rate: &str,
        mask: Option<&Mask>,
        image: Option<&Stencil>,
        dedup: Option<f32>,
        gpu: Option<&[i32]>,
        half: bool,
    ) -> Self {
        let enabled = gpu.is_some();
        let gpuid = match gpu {
            Some(ids) if !ids.is_empty() => {
                let list = ids.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
                format!("gpuid:[{list}],")
            }
            _ => String::new(),
        };
        let Interpolation {
            speed,
            tuning,
            fast: fast_mode,
            ..
        } = *interpolation;
        let animation = tuning == Tuning::Animation;
        let coarse = animation || speed == Speed::Fastest;
        let quick = coarse || speed == Speed::Faster;
        let fast = if fast_mode { "fast:1," } else { "" };

        let pel = if speed == Speed::Medium { "" } else { "pel:1," };
        let gpu_analyse = enabled
            && !animation
            && (matches!(speed, Speed::Medium | Speed::Fast) || budget::machine().cores < 6);
        let lean = if gpu_analyse { "lean:true," } else { "" };
        let supers = format!("{{{pel}{lean}{fast}gpu:{}}}", u8::from(enabled));

        let block = match speed {
            _ if coarse => 32,
            Speed::Medium if enabled => 8,
            _ => 16,
        };
        let overlap = match speed {
            _ if coarse => 0,
            Speed::Faster if enabled => 1,
            _ => 2,
        };
        let search = match tuning {
            Tuning::Animation => "type:2,distance:-6,satd:false,",
            Tuning::Weak => "distance:-1,trymany:true,",
            _ => "distance:-10,",
        };
        let distance = if speed == Speed::Faster && !animation {
            ""
        } else {
            "distance:0,"
        };
        let refine = match tuning {
            _ if quick => "",
            Tuning::Weak => ",refine:[{thsad:250,search:{distance:-1,satd:true}}]",
            _ => ",refine:[{thsad:250}]",
        };
        let exact = if (fast_mode && enabled && !animation) || speed == Speed::Medium {
            "exact:false,"
        } else {
            ""
        };
        let analyse = format!(
            "{{{gpuid}{exact}{fast}block:{{w:{block},overlap:{overlap}}},main:{{search:{{{distance}coarse:{{{search}bad:{{sad:2000}}}}}}}}{refine}}}"
        );

        let algorithm = match interpolation.algorithm {
            Algorithm::Sharp => 2,
            Algorithm::Standard => 13,
            Algorithm::Smooth => 23,
        };
        let masking = match mask {
            Some(Mask {
                method: Masking::Peel,
                peel,
                ..
            }) => format!(",peel:{{limit:{peel}}}"),
            Some(Mask {
                method: Masking::Still,
                limit,
                edge,
                tolerance,
                ..
            }) => format!(",still:{{limit:{limit},edge:{edge},tolerance:{tolerance}}}"),
            Some(_) => image.map_or(String::new(), |image| format!(",image:{}", image.id)),
            None => String::new(),
        };
        let scene = if tuning == Tuning::Weak {
            "blend:true,mode:0,limits:{blocks:50}"
        } else {
            "blend:false,mode:0"
        };
        let dedup = dedup.map_or(String::new(), |limit| format!(",dedup:{limit}"));
        let adaptive = if fast_mode { "adaptive:true," } else { "" };
        let smooth = format!(
            "{{{gpuid}{fast}{adaptive}rate:{{{rate}}},algo:{algorithm},mask:{{cover:80,area:0,area_sharp:1.2{masking}}},scene:{{{scene}}}{dedup}}}"
        );

        let text = |text: String| CString::new(text).unwrap_or_default();
        Self {
            supers: text(supers),
            analyse: text(analyse),
            smooth: text(smooth),
            half,
        }
    }
}
