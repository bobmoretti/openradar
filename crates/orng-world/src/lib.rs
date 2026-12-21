//! Headless battlefield state built from ACMI records.
//!
//! [`World`] applies [`orng_acmi`] records to an [`Entities`] table laid out by access pattern
//! (see that module) and tracks which rows changed, so renderers and UIs only touch what moved.

pub mod entities;
mod interner;
mod kind;
pub mod live;
mod projection;
pub mod session;
pub mod smooth;
pub mod source;
mod trails;
mod world;

pub use entities::{Dirty, Entities, Flight, Handle, Kinematics, LockTargets, Meta, Visual};
pub use interner::{Interner, Sym};
pub use kind::Kind;
pub use live::{DEFAULT_TRTT_PORT, LiveConfig, LiveSession, LiveState, LiveStatus};
pub use orng_acmi::ObjectId;
pub use projection::Projection;
pub use session::{Playback, Session, Status, TickStats, TimelineEvent, TimelineEventKind};
pub use smooth::MotionSmoother;
pub use trails::{MAX_TRAIL_RETENTION_S, TrailHistory, TrailSample, sample_position_at};
pub use world::{EventLog, Globals, Stats, World};
