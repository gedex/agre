//! Shared types for agre: the agents it supports, the normalized hook event, and file locations.

pub mod api;
pub mod ask;
pub mod event;
pub mod feed;
pub mod paths;
pub mod session;
pub mod tool;

pub use ask::{Answer, Ask, AskKind};
pub use event::HookEvent;
pub use feed::{Body, FeedItem, FeedKind, ItemStatus};
pub use session::{ServerMessage, Session, SessionState};
pub use tool::Tool;
