//! Value-semantic integration tests for the Melinoe branding model.

use melinoe::sync::{sync_region_scope, thread_local_scope};
use melinoe::{brand_scope, MelinoeCell, MelinoeRef};

#[test]
fn exclusive_write_then_shared_reads_observe_value() {
    let observed = brand_scope(|mut token| {
        let cell = MelinoeCell::new(100_u64);
        *cell.borrow_mut(&mut token) += 23;

        // Copyable read permit fans out to many independent reads.
        let snap = token.share();
        let a = *cell.borrow(snap);
        let b = *cell.borrow(snap);
        (a, b)
    });
    assert_eq!(observed, (123, 123));
}

#[test]
fn one_token_governs_every_cell_in_the_region() {
    let sum = sync_region_scope(|mut token| {
        let cells: [MelinoeCell<'_, i32>; 4] = [
            MelinoeCell::new(0),
            MelinoeCell::new(0),
            MelinoeCell::new(0),
            MelinoeCell::new(0),
        ];

        for (i, cell) in cells.iter().enumerate() {
            *cell.borrow_mut(&mut token) = i as i32 * 10;
        }
        cells.iter().map(|c| *c.borrow(&token)).sum::<i32>()
    });
    assert_eq!(sum, 60);
}

#[test]
fn replace_returns_previous_value() {
    let prev = brand_scope(|mut token| {
        let cell = MelinoeCell::new(String::from("old"));
        cell.replace(String::from("new"), &mut token)
    });
    assert_eq!(prev, "old");
}

#[test]
fn get_mut_needs_no_token() {
    let mut cell = MelinoeCell::<'static, _>::new(7_i32);
    *cell.get_mut() += 1;
    assert_eq!(cell.into_inner(), 8);
}

#[test]
fn from_mut_brands_existing_storage_in_place() {
    brand_scope(|token| {
        let mut backing = 41_i32;
        let cell = MelinoeCell::from_mut(&mut backing);
        // Read through the branded view…
        assert_eq!(*cell.borrow(&token), 41);
    });
    // `backing` is untouched in value, only reborrowed.
}

#[test]
fn from_mut_slice_brands_existing_storage_in_place() {
    use melinoe::region::WriterShard;

    let mut backing = [1_i32, 2, 3, 4];
    {
        let cells = MelinoeCell::from_mut_slice(&mut backing);
        assert_eq!(cells.len(), 4);

        // Two disjoint shards over the branded view, written independently:
        // the layout is shared with `[i32]`, so nothing is copied.
        let (mut lo, mut hi) = WriterShard::new(cells).split_at(2);
        for (j, slot) in lo.iter_mut().enumerate() {
            *slot = 10 + j as i32;
        }
        for (j, slot) in hi.iter_mut().enumerate() {
            *slot = 20 + j as i32;
        }
    }
    // The plain slice observes the writes made through the branded cells.
    assert_eq!(backing, [10, 11, 20, 21]);
}

#[test]
fn thread_local_brand_supports_full_read_write_cycle() {
    let final_value = thread_local_scope(|mut token| {
        let cell = MelinoeCell::new(vec![1, 2, 3]);
        cell.borrow_mut(&mut token).push(4);
        cell.borrow(&token).iter().sum::<i32>()
    });
    assert_eq!(final_value, 10);
}

#[test]
fn guards_deref_and_unwrap() {
    brand_scope(|mut token| {
        let cell = MelinoeCell::new(5_i32);
        {
            let mut guard = cell.borrow_mut(&mut token);
            *guard *= 4;
            assert_eq!(*guard.into_mut(), 20);
        }
        let r = cell.borrow(&token);
        assert_eq!(*r.into_ref(), 20);
    });
}

#[test]
fn cell_as_ptr_take_and_swap() {
    brand_scope(|mut token| {
        let a = MelinoeCell::new(String::from("alpha"));
        let b = MelinoeCell::new(String::from("beta"));

        assert_eq!(a.as_ptr().cast_const(), &raw const *a.borrow(&token));

        a.swap(&b, &mut token);
        assert_eq!(a.borrow(&token).as_str(), "beta");
        assert_eq!(b.borrow(&token).as_str(), "alpha");

        // Self-swap is a safe no-op.
        a.swap(&a, &mut token);
        assert_eq!(a.borrow(&token).as_str(), "beta");

        let taken = a.take(&mut token);
        assert_eq!(taken, "beta");
        assert!(a.borrow(&token).is_empty());
    });
}

#[test]
fn guards_implement_as_ref_as_mut_display_and_ref_clone() {
    brand_scope(|mut token| {
        let cell = MelinoeCell::new(String::from("hello"));
        {
            let mut m = cell.borrow_mut(&mut token);
            assert_eq!(m.as_ref(), "hello");
            m.as_mut().push_str(" world");
            assert_eq!(format!("{m}"), "hello world");
        }
        let r = cell.borrow(&token);
        let r_dup = MelinoeRef::clone(&r);
        let owned: String = r.clone();
        assert_eq!(r_dup.as_ref(), "hello world");
        assert_eq!(owned, "hello world");
        assert_eq!(format!("{r}"), "hello world");
    });
}
