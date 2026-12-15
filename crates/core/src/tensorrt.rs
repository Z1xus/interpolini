use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::sync::OnceLock;

use libloading::Library;

use crate::config;

#[cfg(windows)]
const DRIVER: &str = "nvcuda.dll";
#[cfg(not(windows))]
const DRIVER: &str = "libcuda.so.1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    Ready,
    Platform,
    Gpu,
    Driver,
    Libraries,
    Models,
}

impl Support {
    pub fn need(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::Platform => "TensorRT isn't available on this system.",
            Self::Gpu => "TensorRT needs an NVIDIA GPU.",
            Self::Driver if cfg!(windows) => "TensorRT needs NVIDIA driver 527.41 or newer.",
            Self::Driver => "TensorRT needs NVIDIA driver 525.60 or newer.",
            Self::Libraries => "TensorRT isn't installed.",
            Self::Models => "TensorRT has no model installed.",
        }
    }

    pub fn fixable(self) -> bool {
        matches!(self, Self::Libraries | Self::Models)
    }
}

fn plugin_path() -> std::path::PathBuf {
    config::app_dir().join(format!("{DLL_PREFIX}interpolini_rife_trt{DLL_SUFFIX}"))
}

pub fn plugin() -> bool {
    plugin_path().is_file()
}

pub fn tensorrt_major() -> i32 {
    static MAJOR: OnceLock<i32> = OnceLock::new();
    *MAJOR.get_or_init(|| {
        let Ok(library) = (unsafe { Library::new(plugin_path()) }) else {
            return 0;
        };
        unsafe {
            library
                .get::<unsafe extern "C" fn() -> i32>(b"rife_tensorrt_major\0")
                .map_or(10, |major| major())
        }
    })
}

pub fn libraries() -> bool {
    let dir = config::app_dir().join("tensorrt");
    let major = tensorrt_major();
    #[cfg(windows)]
    let files = match major {
        11 => [
            "cudart64_12.dll",
            "nvinfer_11.dll",
            "nvinfer_builder_resource_ptx_11.dll",
        ],
        10 => [
            "cudart64_12.dll",
            "nvinfer_10.dll",
            "nvinfer_builder_resource_10.dll",
        ],
        _ => return false,
    };
    #[cfg(not(windows))]
    let files = match major {
        11 => [
            "libcudart.so.12",
            "libnvinfer.so.11",
            "libnvinfer_builder_resource_ptx.so.11.5.0",
        ],
        10 => [
            "libcudart.so.12",
            "libnvinfer.so.10",
            "libnvinfer_builder_resource.so.10.9.0",
        ],
        _ => return false,
    };
    files.iter().all(|file| dir.join(file).is_file())
}

fn probe() -> Option<i32> {
    type Count = unsafe extern "C" fn(*mut i32) -> i32;
    let library = unsafe { Library::new(DRIVER) }.ok()?;
    let found = unsafe {
        let init: unsafe extern "C" fn(u32) -> i32 = *library.get(b"cuInit\0").ok()?;
        let version: Count = *library.get(b"cuDriverGetVersion\0").ok()?;
        let count: Count = *library.get(b"cuDeviceGetCount\0").ok()?;
        let (mut cuda, mut devices) = (0, 0);
        let ready = init(0) == 0 && version(&mut cuda) == 0 && count(&mut devices) == 0;
        (ready && devices > 0).then_some(cuda)
    };
    // the driver keeps gpu state, so it stays loaded
    std::mem::forget(library);
    found
}

pub fn support() -> Support {
    static GPU: OnceLock<Option<i32>> = OnceLock::new();
    if !plugin() {
        return Support::Platform;
    }
    match GPU.get_or_init(probe) {
        None => Support::Gpu,
        // the libraries are made for cuda 12
        Some(cuda) if *cuda < 12000 => Support::Driver,
        Some(_) if !libraries() => Support::Libraries,
        Some(_) if config::models().is_empty() => Support::Models,
        Some(_) => Support::Ready,
    }
}
