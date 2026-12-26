//! Stands where `src/merge_app/calls.rs` does: its trait, with the model's servers as the only way out.
#[path = "product_calls.rs"]
mod product;
pub(crate) use product::{Calls, Change};
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    static CALLS: RefCell<Option<Arc<dyn Calls>>> = const { RefCell::new(None) };
}

pub(crate) fn install(calls: Arc<dyn Calls>) {
    CALLS.with(|c| *c.borrow_mut() = Some(calls));
}

pub(super) fn get() -> Option<Arc<dyn Calls>> {
    CALLS.with(|c| c.borrow().clone())
}
