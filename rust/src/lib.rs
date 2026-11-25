pub mod embed;
pub mod graph;
pub mod http;
pub mod layout;
pub mod layout_service;
pub mod manager;
pub mod mcp;
pub mod model;
pub mod paths;
pub mod registry;
pub mod store;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
