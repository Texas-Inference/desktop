//! App data and chat storage (spec 6.10): atomic writes, the HMAC envelope
//! for app data files, chats and their per-device events, snapshots, the
//! session map, and the chat index.

pub mod atomic;
pub mod chats;
pub mod index;
pub mod integrity;
pub mod sessions;
pub mod snapshots;
pub mod trusted;
