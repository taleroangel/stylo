//! Stylo: a declarative font manager for Linux and macOS.
//!
//! The crate is split into small modules so the CLI, configuration, download,
//! archive, and installation concerns can be tested independently:
//!
//! - [`config`]: YAML configuration and validation
//! - [`paths`]: XDG/platform directory resolution
//! - [`source`] / [`download`]: source parsing and downloading
//! - [`archive`] / [`filter`] / [`font`]: extraction and font inspection
//! - [`manifest`] / [`installer`]: installation state and orchestration
//! - [`ui`] / [`cli`] / [`logging`]: terminal output and process setup

#![forbid(unsafe_code)]

pub mod app;
pub mod archive;
pub mod cache;
pub mod cli;
pub mod config;
pub mod download;
pub mod error;
pub mod font;
pub mod installer;
pub mod logging;
pub mod manifest;
pub mod paths;
pub mod source;
pub mod ui;
pub mod util;

pub use error::{Result, StyloError};
