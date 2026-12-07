//! Infrastructure layer adapters (storage, glossary watcher, audio capture, Whisper engine,
//! OS integration, HTTP client, and pipeline orchestrator).

pub mod audio_capture;
pub mod glossary_watcher;
pub mod http_client;
pub mod orchestrator;
pub mod os_adapter;
pub mod storage;
pub mod whisper_engine;
