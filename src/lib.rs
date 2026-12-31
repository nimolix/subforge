//! Batch subtitle generation: find videos, extract audio, transcribe it with a pluggable engine, write SRT files.

pub mod asr;
pub mod cancel;
pub mod config;
pub mod media;
pub mod processor;
pub mod subtitle;
