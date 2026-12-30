//! Module.
use std::{fmt, io};
use crate::queue::Queue;

/// Holds jobs. Second sentence.
#[derive(Debug)]
pub struct Queue<T> { items: Vec<T>, pub max: usize }

/// How.
pub enum Mode { Fast, Slow { by: u32 } }

impl<T: Clone> Queue<T> {
    /// Takes the next one.
    pub fn next(&mut self, wait: u64) -> Option<T> where T: Copy {
        self.items.pop()
    }
}
impl fmt::Display for Queue<u8> { fn fmt(&self) {} }
pub const MAX: usize = 3;
static mut X: u8 = 1;
trait Run { const N: u8; fn run(&self); type Out; }
mod inner { pub fn deep() { fn nested() {} } }
macro_rules! hi { () => {} }
type Alias = Queue<u8>;
#[cfg(test)] mod tests { #[test] fn works() { hi!(); Queue::new().next(3); } }
