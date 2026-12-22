//! Fast disk usage scanning for Linux. [`engines::scan_path`] reads a folder into a
//! [`memtree::MemTree`]; the other modules save such trees, compare them and query them.

pub mod cache;
pub mod cache_store;
pub mod dupes;
pub mod engines;
pub mod filesystem;
pub mod history;
pub mod insight;
pub mod memtree;
pub mod meta;
pub mod progress;
pub mod schema;
mod sqlite_bulk;
pub mod sqlite_store;
pub mod store;
pub mod timings;

pub use cache_store::{write_cache, MmapStore};
pub use progress::{Progress, Stage};
pub use timings::{timed, Timings};

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("os: {0}")]
    Os(#[from] rustix::io::Errno),
}
pub type Result<T> = std::result::Result<T, Error>;

/// Seconds since 1970.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}
