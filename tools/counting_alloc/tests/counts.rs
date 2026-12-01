//! The allocator counts what this thread allocates while measuring, and
//! nothing outside a measurement.

use std::hint::black_box;

use counting_alloc::{Counting, allocations};

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn allocations_made_while_measuring_are_counted() {
    let (boxed, allocated) = allocations(|| black_box(Box::new(7u64)));
    assert_eq!(*boxed, 7);
    assert_eq!(allocated, 1);

    let (mut grown, allocated) = allocations(|| {
        let mut v: Vec<u8> = Vec::with_capacity(1);
        v.push(1);
        v.reserve_exact(64);
        black_box(v)
    });
    assert_eq!(allocated, 2);

    grown.reserve_exact(4096);
    let ((), allocated) = allocations(|| black_box(()));
    assert_eq!(allocated, 0);
}
