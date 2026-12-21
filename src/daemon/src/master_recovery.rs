//! Persist master attachments and local tab identities across restarts.
use super::{Master, RemoteTab, Service, Tab};
use std::path::PathBuf;

impl Service {
    /// Attachments outlive this daemon: an upgrade or restart reconnects them and keeps their tabs'
    /// local ids and positions, so views never see master tabs disappear and return.
    pub fn save_masters(&self) {
        let Some(path) = &self.masters_path else {
            return;
        };
        let text = |bytes: &[u8]| serde_json::Value::from(String::from_utf8_lossy(bytes));
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(position, tab)| {
                let remote = tab.remote.as_ref()?;
                let master = self.masters.iter().find(|m| m.serial == remote.master)?;
                Some(serde_json::json!({
                    "id": tab.id,
                    "after": position.checked_sub(1).map_or(0, |p| self.tabs[p].id),
                    "host": text(&master.host),
                    "remote": remote.id,
                    "title": text(&tab.title),
                    "directory": text(&tab.directory),
                    "url": tab.url.as_deref().map(text),
                }))
            })
            .collect();
        let hosts: Vec<_> = self.masters.iter().map(|m| text(&m.host)).collect();
        let body = serde_json::json!({ "masters": hosts, "tabs": tabs }).to_string();
        let temporary = path.with_extension("tmp");
        let result = std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| std::fs::write(&temporary, body))
            .and_then(|()| std::fs::rename(&temporary, path));
        if let Err(error) = result {
            crate::process::diagnostic(&format!("Master list save: {error}"));
        }
    }

    /// Restore saved attachments and their tab records; links connect without prompting. An upgrade
    /// keeps the records' ids and positions; a fresh daemon's ids are its own, so records append.
    pub fn restore_masters(&mut self, upgrade: bool) {
        let saved = self
            .masters_path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let Some(saved) = saved else { return };
        let string =
            |value: &serde_json::Value| value.as_str().unwrap_or_default().as_bytes().to_vec();
        for host in saved["masters"].as_array().into_iter().flatten() {
            let host = string(host);
            if worminal_protocol::worp::commands::valid_master(&host)
                && !self.masters.iter().any(|m| m.host == host)
            {
                self.next_master += 1;
                self.masters.push(Master::new(self.next_master, host));
            }
        }
        for record in saved["tabs"].as_array().into_iter().flatten() {
            let (Some(id), Some(remote)) = (record["id"].as_u64(), record["remote"].as_u64())
            else {
                continue;
            };
            let (Ok(id), Ok(remote)) = (u32::try_from(id), u32::try_from(remote)) else {
                continue;
            };
            let host = string(&record["host"]);
            let Some(serial) = self
                .masters
                .iter()
                .find(|m| m.host == host)
                .map(|m| m.serial)
            else {
                continue;
            };
            let id = if upgrade {
                if id == 0 || self.index(id).is_some() {
                    continue;
                }
                id
            } else {
                match self.new_id() {
                    Ok(id) => id,
                    Err(_) => break,
                }
            };
            let mut tab = Tab::record(id, &string(&record["title"]));
            tab.directory = string(&record["directory"]);
            tab.url = record["url"].is_string().then(|| string(&record["url"]));
            tab.remote = Some(RemoteTab::new(serial, host, remote));
            let after = record["after"].as_u64().and_then(|a| u32::try_from(a).ok());
            let position = match after.filter(|_| upgrade) {
                Some(0) => 0,
                Some(after) => self.index(after).map_or(self.tabs.len(), |p| p + 1),
                None => self.tabs.len(),
            };
            self.tabs.insert(position, tab);
            self.next_id = self.next_id.max(id.saturating_add(1));
        }
    }
}

/// Where a daemon scope keeps its master attachments, beside its recovery recipes.
pub(crate) fn path(recovery: &std::path::Path) -> PathBuf {
    let name = recovery.file_name().unwrap_or_default().to_string_lossy();
    recovery.with_file_name(name.replacen("tabs-", "masters-", 1) + ".json")
}
