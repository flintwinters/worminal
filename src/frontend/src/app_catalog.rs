use super::{text, App, Page, Record};
use std::{
    collections::BTreeMap, ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf, rc::Rc,
};
use worminal_protocol::cell::{MODE_BACKGROUND_JOB, MODE_BUSY};
use worminal_protocol::worp::{
    commands::CommandKind,
    events::{Catalog, TabKind, TabRecord},
    launch::{shortcut_status, SHORTCUT_PREFIX},
};

#[derive(PartialEq, Eq)]
pub(super) struct Shortcut {
    pub directory: Vec<u8>,
    pub name: String,
    pub host: Option<String>,
    pub status: Option<u8>,
    visible: bool,
}

impl Shortcut {
    fn from_record(tab: &TabRecord, visible: bool) -> Option<Self> {
        if tab.kind != TabKind::Terminal {
            return None;
        }
        let mut fields = tab
            .url
            .strip_prefix(SHORTCUT_PREFIX)?
            .split(|byte| *byte == 0);
        Some(Self {
            directory: fields.next()?.to_vec(),
            name: String::from_utf8(fields.next()?.to_vec()).ok()?,
            host: (!tab.host.is_empty()).then(|| text(&tab.host)),
            status: shortcut_status(&tab.url),
            visible,
        })
    }
}

impl Page {
    pub(super) fn local_directory(&self) -> Option<&std::path::Path> {
        (self.host.is_none() && self.ssh_user.is_none() && self.directory.is_absolute())
            .then_some(&self.directory)
    }

    pub(super) fn location_changed(&self, record: &Record) -> bool {
        self.directory != record.directory
            || self.ssh_user != record.ssh_user
            || self.host != record.host
    }

    pub(super) fn update_metadata(&mut self, record: &Record, location_changed: bool) -> bool {
        let busy = record.mode & MODE_BUSY != 0;
        let background_job = record.mode & MODE_BACKGROUND_JOB != 0;
        let title_changed =
            self.title != record.title && (!record.browser || self.title.is_empty());
        if title_changed {
            self.title.clone_from(&record.title);
        }
        let strip_changed = self.busy != busy
            || self.background_job != background_job
            || (record.browser && title_changed);
        self.busy = busy;
        self.background_job = background_job;
        if location_changed {
            self.directory.clone_from(&record.directory);
            self.ssh_user.clone_from(&record.ssh_user);
            self.host.clone_from(&record.host);
        }
        strip_changed
    }
}

impl App {
    pub(super) fn reveal_shortcut(self: &Rc<Self>, id: u32) {
        if self.pane_of(id).is_some() {
            self.select_id(id);
        } else {
            self.primary.requested.set(id);
            self.send(0, CommandKind::Subscribe);
        }
    }

    pub(super) fn close_tab(self: &Rc<Self>, id: u32) {
        let (tab, action) = match self.shortcuts.borrow_mut().get_mut(&id) {
            Some(shortcut) => {
                shortcut.visible = false;
                (0, CommandKind::Subscribe)
            }
            None => (id, CommandKind::Close { receipt: false }),
        };
        self.send(tab, action);
    }

    pub(super) fn visible_records(&self, catalog: &Catalog) -> (Vec<Record>, bool) {
        let mut shortcuts = self.shortcuts.borrow_mut();
        let mut next = BTreeMap::new();
        let mut records = Vec::new();
        for tab in &catalog.tabs {
            let visible = self.primary.requested.get() == tab.id
                || shortcuts
                    .get(&tab.id)
                    .is_some_and(|shortcut| shortcut.visible);
            if let Some(shortcut) = Shortcut::from_record(tab, visible) {
                next.insert(tab.id, shortcut);
                if !visible {
                    continue;
                }
            }
            // A master's browser tabs belong to the windows on that master's display.
            if !tab.host.is_empty() && tab.kind == TabKind::Browser {
                continue;
            }
            let (directory, ssh_user) =
                worminal_protocol::worp::events::split_directory_field(&tab.directory);
            let directory = directory.to_vec();
            records.push(Record {
                id: tab.id,
                browser: tab.kind == TabKind::Browser,
                url: text(&tab.url),
                mode: tab.mode,
                cursor: tab.cursor,
                title: text(&tab.title),
                directory: PathBuf::from(OsString::from_vec(directory)),
                ssh_user: ssh_user.map(text),
                host: (!tab.host.is_empty()).then(|| text(&tab.host)),
                colors: tab.colors.iter().map(|color| text(color)).collect(),
            });
        }
        let changed = *shortcuts != next;
        *shortcuts = next;
        (records, changed)
    }
}
