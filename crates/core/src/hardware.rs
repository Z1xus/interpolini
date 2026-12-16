use std::sync::{OnceLock, RwLock};

use crate::config;
use crate::rife;
use crate::svp;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Use {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hardware {
    pub decode: Use,
    // None uses CPU, empty uses the ranked default GPU
    pub svp: Option<Vec<i32>>,
    // empty uses the ranked default GPU
    pub rife: Vec<String>,
    pub encode: Use,
}

impl Default for Hardware {
    fn default() -> Self {
        Self {
            decode: Use::Auto,
            svp: Some(Vec::new()),
            rife: Vec::new(),
            encode: Use::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    pub index: i32,
    pub name: String,
    pub vendor: u32,
    pub units: u32,
    pub integrated: bool,
    pub key: String,
}

static STATE: RwLock<Hardware> = RwLock::new(Hardware {
    decode: Use::Auto,
    svp: Some(Vec::new()),
    rife: Vec::new(),
    encode: Use::Auto,
});

pub fn set(hardware: Hardware) {
    let mut state = STATE.write().unwrap_or_else(|poison| poison.into_inner());
    let rife_changed = state.rife != hardware.rife;
    *state = hardware;
    drop(state);
    if rife_changed {
        rife::rest();
    }
}

pub fn get() -> Hardware {
    STATE
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

static GPUS: OnceLock<Option<Vec<Gpu>>> = OnceLock::new();

pub fn gpus() -> Option<&'static [Gpu]> {
    GPUS.get_or_init(|| svp::gpus(&config::app_dir()))
        .as_deref()
}

pub fn detected_gpus() -> Option<Option<&'static [Gpu]>> {
    GPUS.get().map(Option::as_deref)
}
