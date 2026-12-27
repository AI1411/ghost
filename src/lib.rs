pub mod cache;
pub mod candidates;
pub mod cli;
pub mod detect;
pub mod domain;
pub mod linux_ports;
pub mod lsof;
pub mod macos_ports;
pub mod measure;
pub mod platform;
pub mod scope;
pub mod summary;
pub mod tcp_table;
pub mod terminal;
pub mod ui;
pub mod volume;
pub mod walk;

pub const NAME: &str = "ghost";
