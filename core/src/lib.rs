//! Starlink Monitor backend in Rust, shared by every version of the app (Linux/Windows desktop,
//! Android, iOS). Serves the same local REST + WebSocket API as the original Python backend, so
//! the Svelte UI runs unchanged on top of it.
pub mod dish;
