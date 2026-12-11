//! What the side panel lists: its tabs, their rows and what pressing a row asks the window to do. Nothing here
//! touches GTK, so every rule is unit-tested; `panel.rs` draws and drives whatever implements `PanelTab`.
use worminal_workspace::bookmarks::{parse_server, Bookmark, Target};

/// What a panel tab asks the window to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelAction {
    OpenTerminal {
        directory: String,
        master: Option<String>,
    },
    OpenUrl(String),
    /// A new tab that runs ssh to this endpoint, on this port when there is one.
    OpenHost(String, Option<u16>),
    AddBookmark(Bookmark),
    /// Give the bookmark this name, or clear its name.
    RenameBookmark {
        target: Target,
        title: Option<String>,
    },
    RemoveBookmark(Target),
}
/// What the user pressed on a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKey {
    Open,
    Remove,
}

/// One tab of the panel.
pub trait PanelTab {
    fn title(&self) -> &str;
    /// One line per row.
    fn rows(&self) -> Vec<String>;
    /// Shown instead of rows when there are none.
    fn empty(&self) -> &str;
    /// A labelled line drawn above row `.0`, the first row of a second group; `None` for one group.
    fn separator(&self) -> Option<(usize, &str)> {
        None
    }
    fn press(&self, key: PanelKey, row: usize) -> Option<PanelAction>;
    /// What pressing `a` asks the user to type, or `None` when this tab has nothing to add.
    fn add_prompt(&self) -> Option<&str> {
        None
    }
    /// What the typed text adds, or why it cannot be added.
    fn add(&self, _text: &str) -> Result<PanelAction, String> {
        Err("Nothing can be added here.".into())
    }
    /// The name of a row to start editing from (empty when it has none), or `None` when rows cannot be named.
    fn name_of(&self, _row: usize) -> Option<String> {
        None
    }
    /// What naming a row asks for; an empty name clears it.
    fn rename(&self, _row: usize, _name: &str) -> Result<PanelAction, String> {
        Err("Nothing can be named here.".into())
    }
}

/// Recently observed terminal directories, in most-recent-first order.
pub struct HistoryTab {
    items: Vec<Bookmark>,
    home: Option<String>,
}
impl HistoryTab {
    pub fn new(items: Vec<Bookmark>, home: Option<String>) -> Self {
        Self { items, home }
    }
}
impl PanelTab for HistoryTab {
    fn title(&self) -> &str {
        "History"
    }
    fn rows(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|item| row_label(item, self.home.as_deref()))
            .collect()
    }
    fn empty(&self) -> &str {
        "No directory history yet."
    }
    fn press(&self, key: PanelKey, row: usize) -> Option<PanelAction> {
        let Target::Terminal { directory, master } = &self.items.get(row)?.target else {
            return None;
        };
        match key {
            PanelKey::Open => Some(PanelAction::OpenTerminal {
                directory: directory.clone(),
                master: master.clone(),
            }),
            PanelKey::Remove => None,
        }
    }
}

/// Saved terminal tabs and web pages.
pub struct BookmarksTab {
    items: Vec<Bookmark>,
    home: Option<String>,
}
/// Where a bookmark leads: a place on another machine (a remote directory or an ssh host) or anything on this one.
fn is_remote(bookmark: &Bookmark) -> bool {
    matches!(
        bookmark.target,
        Target::Terminal {
            master: Some(_),
            ..
        } | Target::Host { .. }
    )
}
impl BookmarksTab {
    /// Rows list this machine's bookmarks first and the remote ones after them, each group in the file's order.
    pub fn new(mut items: Vec<Bookmark>, home: Option<String>) -> Self {
        items.sort_by_key(is_remote);
        Self { items, home }
    }
}
/// `~` for the user's home, so local rows stay short.
fn tilde(path: &str, home: Option<&str>) -> String {
    match home.filter(|home| !home.is_empty() && *home != "/") {
        Some(home) if path == home => "~".into(),
        Some(home) => path
            .strip_prefix(home)
            .filter(|rest| rest.starts_with('/'))
            .map_or_else(|| path.to_owned(), |rest| format!("~{rest}")),
        None => path.to_owned(),
    }
}
/// A named bookmark shows its name; otherwise what it opens.
fn row_label(bookmark: &Bookmark, home: Option<&str>) -> String {
    if let Some(title) = &bookmark.title {
        return title.clone();
    }
    match &bookmark.target {
        Target::Terminal {
            directory,
            master: Some(master),
        } => format!("{master}:{directory}"),
        Target::Terminal { directory, .. } => tilde(directory, home),
        Target::Web { url } => url.clone(),
        Target::Host {
            endpoint,
            port: None,
        } => format!("ssh {endpoint}"),
        Target::Host {
            endpoint,
            port: Some(port),
        } => format!("ssh {endpoint}:{port}"),
    }
}
impl PanelTab for BookmarksTab {
    fn title(&self) -> &str {
        "Bookmarks"
    }
    fn rows(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|bookmark| row_label(bookmark, self.home.as_deref()))
            .collect()
    }
    fn separator(&self) -> Option<(usize, &str)> {
        let local = self
            .items
            .iter()
            .take_while(|item| !is_remote(item))
            .count();
        (local > 0 && local < self.items.len()).then_some((local, "Remote"))
    }
    fn empty(&self) -> &str {
        "No bookmarks yet. Ctrl+Shift+D bookmarks the current tab; a adds a server."
    }
    fn add_prompt(&self) -> Option<&str> {
        Some("Add server (user@host or user@host:port; 22 is the default)")
    }
    fn add(&self, text: &str) -> Result<PanelAction, String> {
        let (endpoint, port) = parse_server(text)
            .map_err(|_| "Not a server: use host, user@host or user@host:port.".to_owned())?;
        let bookmark = Bookmark {
            target: Target::Host { endpoint, port },
            title: None,
        };
        bookmark
            .validate()
            .map_err(|_| "Not a server: use host, user@host or user@host:port.".to_owned())?;
        Ok(PanelAction::AddBookmark(bookmark))
    }
    fn name_of(&self, row: usize) -> Option<String> {
        self.items
            .get(row)
            .map(|bookmark| bookmark.title.clone().unwrap_or_default())
    }
    fn rename(&self, row: usize, name: &str) -> Result<PanelAction, String> {
        let target = self
            .items
            .get(row)
            .ok_or("Nothing is selected.")?
            .target
            .clone();
        let title = Some(name.trim().to_owned()).filter(|title| !title.is_empty());
        Bookmark {
            target: target.clone(),
            title: title.clone(),
        }
        .validate()
        .map_err(|_| "That name is too long.".to_owned())?;
        Ok(PanelAction::RenameBookmark { target, title })
    }
    fn press(&self, key: PanelKey, row: usize) -> Option<PanelAction> {
        let bookmark = self.items.get(row)?;
        Some(match (key, &bookmark.target) {
            (PanelKey::Remove, target) => PanelAction::RemoveBookmark(target.clone()),
            (PanelKey::Open, Target::Terminal { directory, master }) => PanelAction::OpenTerminal {
                directory: directory.clone(),
                master: master.clone(),
            },
            (PanelKey::Open, Target::Web { url }) => PanelAction::OpenUrl(url.clone()),
            (PanelKey::Open, Target::Host { endpoint, port }) => {
                PanelAction::OpenHost(endpoint.clone(), *port)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn terminal(directory: &str, master: Option<&str>) -> Bookmark {
        Bookmark {
            target: Target::Terminal {
                directory: directory.into(),
                master: master.map(Into::into),
            },
            title: None,
        }
    }
    fn web(url: &str, title: Option<&str>) -> Bookmark {
        Bookmark {
            target: Target::Web { url: url.into() },
            title: title.map(Into::into),
        }
    }
    #[test]
    fn rows_abbreviate_home_and_name_the_host_and_page() {
        let tab = BookmarksTab::new(
            vec![
                terminal("/home/me", None),
                terminal("/home/me/work", None),
                terminal("/home/mellow", None),
                terminal("/srv/app", Some("me@build")),
                web("https://example.org", Some("Example")),
                web("https://example.org/x", None),
            ],
            Some("/home/me".into()),
        );
        assert_eq!(
            tab.rows(),
            [
                "~",
                "~/work",
                "/home/mellow",
                "Example",
                "https://example.org/x",
                "me@build:/srv/app"
            ]
        );
    }

    #[test]
    fn pressing_a_bookmark_opens_or_removes_exactly_that_bookmark() {
        let tab = BookmarksTab::new(
            vec![
                terminal("/srv/app", Some("me@build")),
                web("https://example.org", None),
            ],
            None,
        );
        // The page is this machine's, so it is listed first.
        assert_eq!(
            tab.press(PanelKey::Open, 1),
            Some(PanelAction::OpenTerminal {
                directory: "/srv/app".into(),
                master: Some("me@build".into())
            })
        );
        assert_eq!(
            tab.press(PanelKey::Open, 0),
            Some(PanelAction::OpenUrl("https://example.org".into()))
        );
        assert_eq!(
            tab.press(PanelKey::Remove, 0),
            Some(PanelAction::RemoveBookmark(Target::Web {
                url: "https://example.org".into()
            }))
        );
        assert_eq!(tab.press(PanelKey::Open, 2), None);
    }

    fn host(endpoint: &str, title: Option<&str>) -> Bookmark {
        Bookmark {
            target: Target::Host {
                endpoint: endpoint.into(),
                port: None,
            },
            title: title.map(Into::into),
        }
    }

    #[test]
    fn a_server_row_says_ssh_unless_it_has_a_title_and_opens_as_a_host() {
        let tab = BookmarksTab::new(
            vec![
                host("digitize@Luna", None),
                host("10.0.0.7", Some("Build box")),
            ],
            None,
        );
        assert_eq!(tab.rows(), ["ssh digitize@Luna", "Build box"]);
        assert_eq!(
            tab.press(PanelKey::Open, 1),
            Some(PanelAction::OpenHost("10.0.0.7".into(), None))
        );
        assert_eq!(
            tab.press(PanelKey::Remove, 0),
            Some(PanelAction::RemoveBookmark(Target::Host {
                endpoint: "digitize@Luna".into(),
                port: None
            }))
        );
    }

    #[test]
    fn this_machines_bookmarks_come_first_and_a_separator_marks_where_the_remote_ones_start() {
        let tab = BookmarksTab::new(
            vec![
                host("me@build", None),
                terminal("/srv/app", Some("me@build")),
                terminal("/home/me", None),
                web("https://example.org", None),
                host("me@other", None),
            ],
            None,
        );
        assert_eq!(
            tab.rows(),
            [
                "/home/me",
                "https://example.org",
                "ssh me@build",
                "me@build:/srv/app",
                "ssh me@other"
            ]
        );
        assert_eq!(tab.separator(), Some((2, "Remote")));
        // Only one kind: nothing to separate.
        let local = BookmarksTab::new(vec![terminal("/a", None), web("https://a.org", None)], None);
        assert_eq!(local.separator(), None);
        let remote = BookmarksTab::new(vec![host("me@build", None)], None);
        assert_eq!(remote.separator(), None);
        assert_eq!(BookmarksTab::new(Vec::new(), None).separator(), None);
    }

    #[test]
    fn typed_servers_are_added_only_when_they_are_valid_endpoints() {
        let tab = BookmarksTab::new(Vec::new(), None);
        assert!(tab.add_prompt().is_some());
        assert_eq!(
            tab.add("  me@build  "),
            Ok(PanelAction::AddBookmark(host("me@build", None)))
        );
        assert_eq!(
            tab.add("[::1]"),
            Ok(PanelAction::AddBookmark(host("[::1]", None)))
        );
        for bad in [
            "",
            "   ",
            "a b",
            "-oProxyCommand=x",
            "host;reboot",
            "me@",
            "$(id)",
        ] {
            assert!(tab.add(bad).is_err(), "{bad:?} was accepted");
        }
        // A tab with nothing to add keeps the trait's defaults.
        struct Fixed;
        impl PanelTab for Fixed {
            fn title(&self) -> &str {
                "Fixed"
            }
            fn rows(&self) -> Vec<String> {
                Vec::new()
            }
            fn empty(&self) -> &str {
                ""
            }
            fn press(&self, _: PanelKey, _: usize) -> Option<PanelAction> {
                None
            }
        }
        assert!(Fixed.add_prompt().is_none());
        assert!(Fixed.add("me@build").is_err());
    }

    #[test]
    fn any_bookmark_can_be_named_and_a_name_replaces_what_the_row_shows() {
        let tab = BookmarksTab::new(
            vec![
                terminal("/srv/app", None),
                web("https://example.org", None),
                host("me@build", None),
            ],
            None,
        );
        assert_eq!(
            tab.rows(),
            ["/srv/app", "https://example.org", "ssh me@build"]
        );
        assert_eq!(tab.name_of(2), Some(String::new()));
        assert_eq!(tab.name_of(9), None);
        assert_eq!(
            tab.rename(2, "  Build box "),
            Ok(PanelAction::RenameBookmark {
                target: host("me@build", None).target,
                title: Some("Build box".into())
            })
        );
        // A blank name clears it.
        assert_eq!(
            tab.rename(0, "  "),
            Ok(PanelAction::RenameBookmark {
                target: terminal("/srv/app", None).target,
                title: None
            })
        );
        assert!(tab.rename(1, &"x".repeat(300)).is_err());
        assert!(tab.rename(9, "x").is_err());
        let named = BookmarksTab::new(
            vec![
                Bookmark {
                    title: Some("Work".into()),
                    ..terminal("/srv/app", None)
                },
                Bookmark {
                    title: Some("Luna".into()),
                    ..host("digitize@Luna", None)
                },
            ],
            None,
        );
        assert_eq!(named.rows(), ["Work", "Luna"]);
        assert_eq!(named.name_of(1), Some("Luna".into()));
    }
}
