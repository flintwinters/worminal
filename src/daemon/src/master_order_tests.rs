//! A master's tabs keep the master's order on every daemon that shows them (`arrange`, `master_move`).
//! Regression: records were appended as they appeared and a master's later reorders never arrived, so
//! each daemon drifted to its own order.
use super::*;
use crate::masters::RemoteTab;

/// Local tabs are 1..; master tabs carry `100 + master id` locally.
fn tabs(layout: &[(u32, Option<u32>)]) -> Vec<Tab> {
    layout
        .iter()
        .map(|&(id, remote)| {
            let mut tab = Tab::browser(id, Vec::new());
            tab.remote = remote.map(|remote| RemoteTab::new(1, b"master".to_vec(), remote));
            tab
        })
        .collect()
}

fn ids(tabs: &[Tab]) -> Vec<u32> {
    tabs.iter().map(|tab| tab.id).collect()
}

fn local(id: u32) -> (u32, Option<u32>) {
    (id, None)
}

fn master(id: u32) -> (u32, Option<u32>) {
    (100 + id, Some(id))
}

#[test]
fn a_master_reorder_permutes_its_records_within_their_slots() {
    let mut list = tabs(&[master(1), local(1), master(2), master(3), local(2)]);
    arrange(&mut list, 1, &[3, 1, 2], &HashSet::new());
    assert_eq!(ids(&list), [103, 1, 101, 102, 2]);
}

#[test]
fn an_unchanged_catalog_moves_nothing() {
    let mut list = tabs(&[local(1), master(1), local(2), master(2)]);
    arrange(&mut list, 1, &[1, 2], &HashSet::new());
    assert_eq!(ids(&list), [1, 101, 2, 102]);
}

#[test]
fn a_new_record_follows_its_predecessor_in_the_masters_order() {
    let mut list = tabs(&[master(1), local(1), master(2), master(3)]);
    arrange(&mut list, 1, &[1, 3, 2], &HashSet::from([3]));
    assert_eq!(ids(&list), [101, 103, 1, 102]);
    let mut list = tabs(&[local(1), master(1), master(2)]);
    arrange(&mut list, 1, &[2, 1], &HashSet::from([2]));
    assert_eq!(
        ids(&list),
        [1, 102, 101],
        "a first new record precedes the first known one"
    );
    let mut list = tabs(&[local(1), master(1), master(2), local(2)]);
    arrange(&mut list, 1, &[1, 2], &HashSet::from([1, 2]));
    assert_eq!(
        ids(&list),
        [1, 2, 101, 102],
        "a new master's records append"
    );
}

#[test]
fn other_masters_records_stay_put() {
    let mut list = tabs(&[master(1), master(2)]);
    let mut other = Tab::browser(50, Vec::new());
    other.remote = Some(RemoteTab::new(2, b"other".to_vec(), 1));
    list.insert(1, other);
    arrange(&mut list, 1, &[2, 1], &HashSet::new());
    assert_eq!(ids(&list), [102, 50, 101]);
}

/// Master positions include tabs this daemon does not import (another host's), so they skip numbers.
fn positioned(layout: &[(u32, Option<u32>)], positions: &[u32]) -> Vec<Tab> {
    let mut list = tabs(layout);
    let mut positions = positions.iter();
    for tab in &mut list {
        if let Some(remote) = tab.remote.as_mut() {
            remote.position = *positions.next().unwrap();
        }
    }
    list
}

#[test]
fn a_local_move_names_the_masters_position_for_the_new_neighbours() {
    // The master lists [A, X, B, C] (X is its own master's tab); this daemon shows A, B, C.
    let list = positioned(&[master(3), local(1), master(1), master(2)], &[3, 0, 2]);
    assert_eq!(master_move(&list, 0), Some(0), "C to the front: before A");
    let list = positioned(&[master(2), master(1), master(3)], &[2, 0, 3]);
    assert_eq!(
        master_move(&list, 1),
        Some(2),
        "A after B: B's index once A is removed"
    );
    let list = positioned(&[master(1), local(1), master(2)], &[0, 2]);
    assert_eq!(
        master_move(&list, 2),
        None,
        "only local interleaving changed"
    );
    let list = positioned(&[local(1), master(1)], &[4]);
    assert_eq!(
        master_move(&list, 1),
        None,
        "a lone record has no relative order"
    );
}
