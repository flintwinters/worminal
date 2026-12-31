//! Local tabs come first, then one contiguous block per master in attachment order.
use crate::{service::Service, state::Tab};
use worminal_protocol::worp::commands::CommandKind;

pub(crate) fn host_range(tabs: &[Tab], master: Option<u64>) -> std::ops::Range<usize> {
    let start = tabs.partition_point(|tab| tab.master() < master);
    let end = tabs.partition_point(|tab| tab.master() <= master);
    start..end
}

impl Service {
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

pub(super) fn arrange(tabs: &mut [Tab], serial: u64) -> bool {
    let range = host_range(tabs, Some(serial));
    let records = &mut tabs[range];
    let position = |tab: &Tab| tab.remote.as_ref().unwrap().position;
    if records.is_sorted_by_key(position) {
        return false;
    }
    records.sort_unstable_by_key(position);
    true
}

/// The position to send master `serial` so the record at `index` takes the place among the master's tabs
/// that it now holds here: after its preceding record, or before its following one. `None` when the master
/// already orders it so among the tabs shown here.
pub(crate) fn master_move(tabs: &[Tab], index: usize) -> Option<u32> {
    let remote = tabs[index].remote.as_ref()?;
    let current = remote.position;
    let sibling = |tab: &Tab| {
        tab.remote
            .as_ref()
            .filter(|other| other.master == remote.master)
            .map(|other| other.position)
    };
    let before = tabs[..index].last().and_then(sibling);
    let after = tabs.get(index + 1).and_then(sibling);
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
    let remote = tabs.split_off(host_range(tabs, None).end);
    let result = operation(tabs);
    tabs.extend(remote);
    result
}

#[cfg(test)]
#[path = "master_order_tests.rs"]
mod tests;
