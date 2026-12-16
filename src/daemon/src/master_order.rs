//! A master owns the order of its tabs, so every daemon showing them lists them in that order: its catalogs
//! permute the local records (`arrange`) and a local move is relayed to it (`forward_move`). Where master
//! tabs sit among a daemon's other tabs stays local.
use crate::{
    service::Service,
    state::{ClientId, Tab},
};
use std::{
    collections::{HashMap, HashSet},
    io,
};
use worminal_protocol::worp::commands::CommandKind;

impl Service {
    /// The record of a tab `client` opened on master `serial`: beside the tab its window shows, where a
    /// local open lands, so the catalog then orders it among the master's tabs without moving it past others.
    pub(super) fn created_record(
        &mut self,
        serial: u64,
        id: u32,
        client: Option<ClientId>,
    ) -> io::Result<usize> {
        let index = self.remote_record(serial, id, b"")?.0;
        if client.is_none() {
            return Ok(index);
        }
        let at = self.beside_shown(client);
        let tab = self.tabs.remove(index);
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, tab);
        Ok(at)
    }

    /// A view moved master tab `id` here: ask the master for the same place among its tabs, as every view
    /// of it shows them in its order. Its next catalog decides (it may refuse to split a group); until then,
    /// further moves assume it complied. A move while the master is away is undone by its next catalog.
    pub fn forward_move(&mut self, id: u32, now: i64) {
        let Some(index) = self.index(id) else { return };
        let Some(target) = master_move(&self.tabs, index) else {
            return;
        };
        let remote = self.tabs[index].remote.as_ref().unwrap();
        let (serial, id, current) = (remote.master, remote.id, remote.position);
        let Some(position) = self
            .master_position(serial)
            .filter(|p| self.masters[*p].live())
        else {
            return;
        };
        if let Err(error) = self.masters[position].send(id, CommandKind::Move { position: target })
        {
            self.master_lost(serial, &error.to_string(), now);
            return;
        }
        for tab in &mut self.tabs {
            if let Some(remote) = tab.remote.as_mut().filter(|r| r.master == serial) {
                remote.position = if remote.id == id {
                    target
                } else {
                    let shifted = remote.position - u32::from(remote.position > current);
                    shifted + u32::from(shifted >= target)
                };
            }
        }
    }
}

/// Put master `serial`'s records in the order its catalog lists them (`order`, the master's ids). The master
/// owns that order, so every daemon showing its tabs agrees with it; where they sit among this daemon's
/// other tabs is local. Known records keep the slots they hold among those tabs and only permute within
/// them. A `fresh` record (new in this catalog) follows its predecessor in `order`, or precedes the first
/// known record, and appends when the master had no records here.
pub(crate) fn arrange(tabs: &mut Vec<Tab>, serial: u64, order: &[u32], fresh: &HashSet<u32>) {
    let mut others = Vec::with_capacity(tabs.len());
    // For each known record, in its current order, how many other tabs precede it.
    let mut slots = Vec::new();
    let mut held = HashMap::new();
    let mut new = HashMap::new();
    for tab in tabs.drain(..) {
        match tab.remote.as_ref().filter(|remote| remote.master == serial) {
            Some(remote) if fresh.contains(&remote.id) => {
                new.insert(remote.id, tab);
            }
            Some(remote) => {
                slots.push(others.len());
                held.insert(remote.id, tab);
            }
            None => others.push(tab),
        }
    }
    let mut slots = slots.into_iter().peekable();
    let mut slot = None;
    // Slots never decrease along `order`, so a single merge with the other tabs places every record.
    let mut placed = Vec::with_capacity(held.len() + new.len());
    for id in order {
        if let Some(tab) = held.remove(id) {
            slot = slots.next();
            placed.push((slot.unwrap(), tab));
        } else if let Some(tab) = new.remove(id) {
            let at = slot.or(slots.peek().copied()).unwrap_or(others.len());
            placed.push((at, tab));
        }
    }
    // Records `order` does not list (the caller closes vanished ones first) keep the remaining slots.
    for tab in held.into_values() {
        placed.push((slots.next().unwrap(), tab));
    }
    placed.extend(new.into_values().map(|tab| (others.len(), tab)));
    let mut placed = placed.into_iter().peekable();
    for (index, tab) in others.into_iter().enumerate() {
        while let Some((_, record)) = placed.next_if(|(at, _)| *at == index) {
            tabs.push(record);
        }
        tabs.push(tab);
    }
    tabs.extend(placed.map(|(_, record)| record));
}

/// The position to send master `serial` so the record at `index` takes the place among the master's tabs
/// that it now holds here: after its preceding record, or before its following one. `None` when the master
/// already orders it so among the tabs shown here.
pub(crate) fn master_move(tabs: &[Tab], index: usize) -> Option<u32> {
    let serial = tabs[index].remote.as_ref()?.master;
    let siblings: Vec<(usize, u32)> = tabs
        .iter()
        .enumerate()
        .filter_map(|(at, tab)| {
            let remote = tab
                .remote
                .as_ref()
                .filter(|remote| remote.master == serial)?;
            Some((at, remote.position))
        })
        .collect();
    let rank = siblings.iter().position(|(at, _)| *at == index)?;
    let current = siblings[rank].1;
    let before = rank.checked_sub(1).map(|before| siblings[before].1);
    let after = siblings.get(rank + 1).map(|after| after.1);
    // Already between the same neighbours there (tabs this daemon does not import stay where they are).
    if before.is_none_or(|before| before < current) && after.is_none_or(|after| current < after) {
        return None;
    }
    // The master removes the tab before inserting it, which shifts later tabs down one.
    Some(match (before, after) {
        (Some(before), _) if before < current => before + 1,
        (Some(before), _) => before,
        (None, Some(after)) if after < current => after,
        (None, Some(after)) => after - 1,
        (None, None) => return None,
    })
}

/// Run `operation` on the local tabs only: handoffs carry live processes, never master records,
/// which the receiver restores from the saved master list. Records return to their positions.
pub(crate) fn without_remote<T>(
    tabs: &mut Vec<Tab>,
    operation: impl FnOnce(&mut Vec<Tab>) -> T,
) -> T {
    let mut held = Vec::new();
    let mut index = 0;
    let mut position = 0;
    while index < tabs.len() {
        if tabs[index].remote.is_some() {
            held.push((position, tabs.remove(index)));
        } else {
            index += 1;
        }
        position += 1;
    }
    let result = operation(tabs);
    for (position, tab) in held {
        let position = position.min(tabs.len());
        tabs.insert(position, tab);
    }
    result
}

#[cfg(test)]
#[path = "master_order_tests.rs"]
mod tests;
