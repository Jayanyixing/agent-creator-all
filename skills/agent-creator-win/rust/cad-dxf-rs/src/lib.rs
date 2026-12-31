#[path = "../../win_fs.rs"]
pub(crate) mod win_fs;

pub mod accore;
pub mod dxf;
pub mod live;
pub mod mcp;
pub mod render;
pub mod worker;

pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_SHA: &str = env!("CAD_DXF_GIT_SHA");
pub const FULL_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("CAD_DXF_GIT_SHA"));
