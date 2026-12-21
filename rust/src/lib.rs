pub mod analyze;
pub mod compact;
pub mod embed;
pub mod exec;
pub mod export;
pub mod graph;
pub mod http;
pub mod layout;
pub mod layout_bh;
pub mod layout_service;
pub mod manager;
pub mod mcp;
pub mod model;
pub mod paths;
pub mod registry;
pub mod store;
pub mod tokens;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
