pub mod classify;
pub mod ffmpeg;
pub mod metrics;
pub mod probe;
pub mod ratio;
pub mod recommend;
pub mod sampler;
pub mod verify;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
