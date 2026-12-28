//! The core of a local notes vault. It does no networking and draws nothing.

#![forbid(unsafe_code)]

pub mod date;
pub mod fold;
pub mod id;
pub mod merge;
pub mod search;
pub mod syntax;
