//! Local, opt-in terminal panes. No access through provider tools.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(not(unix))]
pub fn enabled() -> bool {
    false
}
#[cfg(not(unix))]
pub fn end_session(_: &str) {}
