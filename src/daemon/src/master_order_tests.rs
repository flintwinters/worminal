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
fn a_catalog_only_reorders_its_own_host() {
    let mut list = positioned(
        &[local(1), local(2), master(1), master(2), master(3)],
        &[2, 4, 0],
    );
    let mut other = Tab::browser(50, Vec::new());
    other.remote = Some(RemoteTab::new(2, b"other".to_vec(), 1));
    list.push(other);
    assert!(arrange(&mut list, 1));
    assert_eq!(ids(&list), [1, 2, 103, 101, 102, 50]);
    assert!(!arrange(&mut list, 1));
    assert_eq!(host_range(&list, Some(3)), 6..6);
}

#[test]
fn handoff_only_takes_the_local_prefix() {
    let mut list = tabs(&[local(1), local(2), master(1), master(2)]);
    without_remote(&mut list, |local| assert_eq!(ids(local), [1, 2]));
    assert_eq!(ids(&list), [1, 2, 101, 102]);
    without_remote(&mut list, Vec::clear);
    assert_eq!(ids(&list), [101, 102]);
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
    let list = positioned(&[local(1), master(3), master(1), master(2)], &[3, 0, 2]);
    assert_eq!(master_move(&list, 1), Some(0), "C to the front: before A");
    let list = positioned(&[master(2), master(1), master(3)], &[2, 0, 3]);
    assert_eq!(
        master_move(&list, 1),
        Some(2),
        "A after B: B's index once A is removed"
    );
    let list = positioned(&[local(1), master(1), master(2)], &[0, 2]);
    assert_eq!(
        master_move(&list, 2),
        None,
        "the relative order is unchanged"
    );
    let list = positioned(&[local(1), master(1)], &[4]);
    assert_eq!(
        master_move(&list, 1),
        None,
        "a lone record has no relative order"
    );
}
