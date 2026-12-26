//! Throwaway stand-in: only the names priority.rs mentions; the voice uses none of them.
#[derive(Debug)]
pub struct Error(pub String);
impl Error { pub fn new(m: impl Into<String>) -> Self { Self(m.into()) } }
pub type Result<T> = std::result::Result<T, Error>;
pub mod environment {
    pub trait ThreadManager {
        type Thread;
        fn create(&self, work: impl FnOnce() + Send + 'static) -> crate::Result<Self::Thread>;
        fn join(thread: Self::Thread) -> crate::Result<()>;
    }
}
