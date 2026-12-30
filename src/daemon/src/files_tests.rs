use super::*;
use std::os::unix::fs::symlink;

fn scratch(name: &str) -> std::path::PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../build/checks")
        .join(format!("files-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn names(list: &FileList) -> Vec<(bool, &str)> {
    list.entries
        .iter()
        .map(|entry| (entry.directory, std::str::from_utf8(&entry.name).unwrap()))
        .collect()
}

#[test]
fn listings_put_folders_first_hide_dotfiles_and_follow_folder_links() {
    let directory = scratch("order");
    for folder in ["src", "Build", ".git"] {
        fs::create_dir(directory.join(folder)).unwrap();
    }
    for file in ["b.txt", "A.md", ".env"] {
        fs::write(directory.join(file), b"").unwrap();
    }
    symlink(directory.join("src"), directory.join("link")).unwrap();
    symlink(directory.join("missing"), directory.join("dangling")).unwrap();
    let list = list(
        directory.as_os_str().as_bytes(),
        &FileColors::default(),
        FileSort::default(),
    );
    assert_eq!(list.flags, 0);
    assert_eq!(list.directory, directory.as_os_str().as_bytes());
    assert_eq!(
        names(&list),
        [
            (true, "Build"),
            (true, "link"),
            (true, "src"),
            (false, "A.md"),
            (false, "b.txt"),
            (false, "dangling"),
        ]
    );
    let styles: Vec<String> = list
        .entries
        .iter()
        .map(|entry| worminal_config::file_colors::format(entry.style))
        .collect();
    assert_eq!(
        styles,
        [
            "bold blue",
            "bold cyan",
            "bold blue",
            "default",
            "default",
            "bold red on black"
        ],
        "links and orphans are styled from their own mode, not their target's"
    );
    // The listing must satisfy the wire's own validation.
    v2_events::encode(&Event {
        tab: 1,
        kind: EventKind::Files(list),
    })
    .unwrap();
    fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn descending_order_preserves_folder_groups_unless_mixed() {
    let directory = scratch("sort");
    fs::create_dir(directory.join("middle")).unwrap();
    for file in ["z.md", "A.TXT", "b.txt", "plain"] {
        fs::write(directory.join(file), b"").unwrap();
    }
    let listing = |sort| {
        list(
            directory.as_os_str().as_bytes(),
            &FileColors::default(),
            sort,
        )
    };
    let sort = FileSort {
        descending: true,
        ..FileSort::default()
    };
    assert_eq!(
        names(&listing(sort)),
        [
            (true, "middle"),
            (false, "z.md"),
            (false, "plain"),
            (false, "b.txt"),
            (false, "A.TXT")
        ]
    );
    assert_eq!(
        names(&listing(FileSort {
            folders_first: false,
            ..sort
        })),
        [
            (false, "z.md"),
            (false, "plain"),
            (true, "middle"),
            (false, "b.txt"),
            (false, "A.TXT")
        ]
    );
    assert_eq!(
        names(&listing(FileSort {
            by: FileSortBy::Extension,
            ..FileSort::default()
        })),
        [
            (true, "middle"),
            (false, "plain"),
            (false, "z.md"),
            (false, "A.TXT"),
            (false, "b.txt")
        ]
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn metadata_order_tracks_writes_and_timestamp_changes() {
    use std::time::{Duration, UNIX_EPOCH};
    let directory = scratch("metadata");
    let key = directory.as_os_str().as_bytes().to_vec();
    let displayed = BTreeSet::from([key.clone()]);
    let a = directory.join("a");
    let b = directory.join("b");
    let timestamp = |path: &Path, seconds| {
        fs::File::open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    };
    for by in [FileSortBy::Size, FileSortBy::Modified] {
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"bb").unwrap();
        timestamp(&a, 100);
        timestamp(&b, 200);
        let mut files = Files::new(FileSort {
            by,
            descending: true,
            ..FileSort::default()
        })
        .unwrap();
        settle(&mut files, &displayed);
        assert_eq!(names(&files.listings[&key]), [(false, "b"), (false, "a")]);
        if by == FileSortBy::Size {
            fs::write(&a, b"aaa").unwrap();
        } else {
            timestamp(&a, 300);
        }
        files.ready = true;
        settle(&mut files, &displayed);
        assert_eq!(
            names(&files.listings[&key]),
            [(false, "a"), (false, "b")],
            "{by:?}"
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unreadable_and_oversized_directories_are_flagged() {
    let directory = scratch("bounds");
    let missing = list(
        directory.join("missing").as_os_str().as_bytes(),
        &FileColors::default(),
        FileSort::default(),
    );
    assert_eq!(missing.flags, FILES_UNREADABLE);
    assert!(missing.entries.is_empty());
    for index in 0..=MAX_FILE_ENTRIES {
        fs::write(directory.join(format!("{index:05}")), b"").unwrap();
    }
    let list = list(
        directory.as_os_str().as_bytes(),
        &FileColors::default(),
        FileSort::default(),
    );
    assert_eq!(list.flags, FILES_TRUNCATED);
    assert_eq!(list.entries.len(), MAX_FILE_ENTRIES);
    fs::remove_dir_all(&directory).unwrap();
}

/// Run update turns until every survey has handed back its result.
fn settle(files: &mut Files, displayed: &BTreeSet<Vec<u8>>) {
    let colors = FileColors::default();
    files.update(displayed, &colors).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !files.surveys.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "survey never finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        files.ready = true;
        files.woken = true;
        files.update(displayed, &colors).unwrap();
    }
}

#[test]
fn watches_report_entries_added_to_displayed_directories_only() {
    let directory = scratch("watch");
    let shown = directory.join("shown");
    let hidden = directory.join("hidden");
    fs::create_dir(&shown).unwrap();
    fs::create_dir(&hidden).unwrap();
    let key = shown.as_os_str().as_bytes().to_vec();
    let displayed = BTreeSet::from([key.clone()]);
    let mut files = Files::new(FileSort::default()).unwrap();
    settle(&mut files, &displayed);
    assert!(matches!(files.watches.get(&key), Some(Some(_))));
    assert!(files.listings.contains_key(&key));
    fs::write(hidden.join("ignored"), b"").unwrap();
    files.ready = true;
    files.drain().unwrap();
    assert!(
        files.listings.contains_key(&key),
        "unwatched directories cost nothing"
    );
    fs::write(shown.join("new"), b"").unwrap();
    files.ready = true;
    files.drain().unwrap();
    assert!(
        !files.listings.contains_key(&key),
        "a change invalidates the listing"
    );
    settle(&mut files, &displayed);
    assert!(
        files.listings.contains_key(&key),
        "a change is surveyed again"
    );
    settle(&mut files, &BTreeSet::new());
    assert!(files.watches.is_empty() && files.listings.is_empty());
    fs::remove_dir_all(&directory).unwrap();
}

fn sidebar(root: &[u8]) -> Sidebar {
    let mut sidebar = Sidebar::default();
    sidebar.follow(root);
    sidebar
}

fn expanded(sidebar: &Sidebar) -> Vec<&str> {
    sidebar
        .expanded
        .iter()
        .map(|path| std::str::from_utf8(path).unwrap())
        .collect()
}

#[test]
fn expanded_folders_stay_reachable_from_the_tab_directory() {
    let mut tree = sidebar(b"/a");
    tree.expand(b"/a/b/c".to_vec(), true);
    tree.expand(b"/elsewhere".to_vec(), true);
    assert!(expanded(&tree).is_empty(), "only a visible folder expands");
    for path in ["/a/b", "/a/b/c", "/a/b-x", "/a/b/c/d"] {
        tree.expand(path.into(), true);
    }
    tree.expand(b"/a/b".to_vec(), false);
    assert_eq!(
        expanded(&tree),
        ["/a/b-x"],
        "collapsing a folder collapses its subtree"
    );
    tree.expand(b"/a/b".to_vec(), true);
    tree.expand(b"/a/b/c".to_vec(), true);
    tree.enter(b"/a/b");
    assert_eq!(
        expanded(&tree),
        ["/a/b/c"],
        "entering a folder keeps what is still below the directory"
    );
    tree.enter(b"/a");
    assert!(expanded(&tree).is_empty());
    let mut root = sidebar(b"/");
    root.expand(b"/usr".to_vec(), true);
    root.expand(b"/usr/lib".to_vec(), true);
    assert_eq!(expanded(&root), ["/usr", "/usr/lib"]);
}

#[test]
fn a_browsed_folder_stays_listed_until_the_shell_changes_directory() {
    let mut tree = sidebar(b"/a");
    tree.expand(b"/a/b".to_vec(), true);
    tree.expand(b"/a/b/c".to_vec(), true);
    tree.browse(b"/a/b".to_vec());
    assert_eq!(tree.root, b"/a/b");
    assert_eq!(expanded(&tree), ["/a/b/c"], "browsing keeps what is below");
    tree.follow(b"/a");
    assert_eq!(
        tree.root, b"/a/b",
        "an unchanged shell leaves the browsed folder"
    );
    tree.browse(b"/".to_vec());
    assert_eq!(tree.root, b"/", "browsing may leave the shell's directory");
    tree.follow(b"/a/x");
    assert_eq!(tree.root, b"/a/x", "the shell's cd takes the sidebar along");
}

#[test]
fn expansion_stops_at_the_deepest_level_a_listing_can_carry() {
    let mut tree = sidebar(b"/r");
    let mut path = b"/r".to_vec();
    for _ in 0..=MAX_FILE_DEPTH {
        path.extend_from_slice(b"/d");
        tree.expand(path.clone(), true);
    }
    assert_eq!(tree.expanded.len(), MAX_FILE_DEPTH as usize);
}

#[test]
fn expanded_folders_nest_their_entries_and_wait_for_their_listings() {
    let directory = scratch("tree");
    fs::create_dir_all(directory.join("src/inner")).unwrap();
    fs::write(directory.join("src/lib.rs"), b"").unwrap();
    fs::write(directory.join("README"), b"").unwrap();
    let root = directory.as_os_str().as_bytes().to_vec();
    let src = child(&root, b"src");
    let mut tree = sidebar(&root);
    let mut files = Files::new(FileSort::default()).unwrap();
    settle(&mut files, &tree.directories().cloned().collect());
    let flat = tree.compose(&files.listings).unwrap();
    assert!(flat.entries.iter().all(|entry| !entry.expanded));
    tree.expand(src.clone(), true);
    assert!(
        tree.compose(&files.listings).is_none(),
        "the previous tree stays until the folder is listed"
    );
    settle(&mut files, &tree.directories().cloned().collect());
    let nested = tree.compose(&files.listings).unwrap();
    let shape: Vec<_> = nested
        .entries
        .iter()
        .map(|entry| {
            (
                entry.depth,
                entry.expanded,
                std::str::from_utf8(&entry.name).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            (0, true, "src"),
            (1, false, "inner"),
            (1, false, "lib.rs"),
            (0, false, "README")
        ]
    );
    assert!(v2_events::encode(&Event {
        tab: 0,
        kind: EventKind::Files(nested)
    })
    .is_ok());
    fs::remove_dir_all(&directory).unwrap();
}
