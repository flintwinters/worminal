use super::*;
use worminal_protocol::worp::events::FileEntry;

fn listing(directory: &[u8], flags: u32) -> FileList {
    FileList {
        directory: directory.to_vec(),
        flags,
        entries: vec![
            FileEntry {
                directory: true,
                expanded: true,
                depth: 0,
                style: FileStyle {
                    attributes: ATTR_BOLD,
                    foreground: 4,
                    ..FileStyle::default()
                },
                name: b"src".to_vec(),
            },
            FileEntry {
                directory: true,
                expanded: false,
                depth: 1,
                style: FileStyle::default(),
                name: b"inner".to_vec(),
            },
            FileEntry {
                directory: false,
                expanded: false,
                depth: 1,
                style: FileStyle::default(),
                name: b"lib.rs".to_vec(),
            },
            FileEntry {
                directory: false,
                expanded: false,
                depth: 0,
                style: FileStyle::default(),
                name: b"README".to_vec(),
            },
        ],
        commands: Vec::new(),
    }
}

#[test]
fn page_offsets_follow_the_directory_through_unmount_and_refresh() {
    let mut page = FilePage::default();
    let mut other = FilePage::default();
    let files = listing(b"/same", 0);
    page.update(&files);
    page.scroll.top.set(2);
    page.scroll.command_top.set(1);
    page.list = None;
    other.update(&files);
    assert_eq!(other.scroll.top.get(), 0);
    page.update(&files);
    assert_eq!(page.scroll.top.get(), 2);
    assert_eq!(page.scroll.command_top.get(), 1);
    page.update(&listing(b"/other", 0));
    assert_eq!(page.scroll.top.get(), 0);
    assert_eq!(page.scroll.command_top.get(), 0);
}

#[test]
fn folders_are_marked_nested_entries_indented_and_unseen_entries_are_announced() {
    let plain = lines(&listing(b"/home/user", 0));
    let folder = listing(b"/", 0).entries[0].style;
    assert_eq!(
        plain,
        [
            (folder, "src/".to_owned()),
            (FileStyle::default(), " inner/".to_owned()),
            (FileStyle::default(), " lib.rs".to_owned()),
            (FileStyle::default(), "README".to_owned())
        ]
    );
    assert_eq!(
        lines(&listing(b"/", FILES_TRUNCATED)).last().unwrap().1,
        "…"
    );
    assert_eq!(
        lines(&listing(b"/", FILES_UNREADABLE | FILES_TRUNCATED))
            .last()
            .unwrap()
            .1,
        "(unreadable)"
    );
}

#[test]
fn clicking_an_entry_opens_or_toggles_its_absolute_path_and_a_marker_does_nothing() {
    let folder = |path: &str, expanded| {
        Some(Target::Folder {
            path: path.into(),
            expanded,
        })
    };
    assert_eq!(
        targets(&listing(b"/home/user", FILES_TRUNCATED)),
        [
            folder("/home/user/src", true),
            folder("/home/user/src/inner", false),
            Some(Target::File("/home/user/src/lib.rs".into())),
            Some(Target::File("/home/user/README".into())),
            None
        ]
    );
    assert_eq!(targets(&listing(b"/", 0))[0], folder("/src", true));
}

#[test]
fn each_button_acts_on_files_folders_and_the_header() {
    let file = Target::File("/a/f".into());
    let folder = Target::Folder {
        path: "/a/b".into(),
        expanded: true,
    };
    let listed = Target::Listed("/a".into());
    let cases = [
        (&file, Click::Primary, Some(Action::Open("/a/f".into()))),
        (&file, Click::Middle, None),
        (&file, Click::Secondary, None),
        (
            &folder,
            Click::Primary,
            Some(Action::Expand("/a/b".into(), false)),
        ),
        (
            &folder,
            Click::Middle,
            Some(Action::Terminal("/a/b".into())),
        ),
        (
            &folder,
            Click::Secondary,
            Some(Action::Browse("/a/b".into())),
        ),
        (&listed, Click::Primary, None),
        (&listed, Click::Middle, Some(Action::Terminal("/a".into()))),
        (&listed, Click::Secondary, Some(Action::Browse("/".into()))),
        (&Target::Listed("/".into()), Click::Secondary, None),
    ];
    for (target, click, expected) in cases {
        assert_eq!(action(target, click), expected, "{target:?} {click:?}");
    }
}

#[test]
fn images_html_and_pdf_open_in_a_browser_tab_and_other_files_do_not() {
    for shown in [
        "/a/b.png",
        "/a/b.JPG",
        "/a/b.svg",
        "/a/b.webp",
        "/a/index.html",
        "/a/paper.pdf",
    ] {
        assert!(browser_shows(Path::new(shown)), "{shown}");
    }
    for other in [
        "/a/b.rs",
        "/a/b.txt",
        "/a/Makefile",
        "/a/b.tar.gz",
        "/a/dir",
    ] {
        assert!(!browser_shows(Path::new(other)), "{other}");
    }
}

#[test]
fn terminal_applications_get_the_clicked_path_for_their_field_codes() {
    let path = Path::new("/a/b c.txt");
    let expand = |exec| {
        expand_exec(exec, path)
            .unwrap()
            .into_iter()
            .map(|word| word.into_string().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(expand("micro %F"), ["micro", "/a/b c.txt"]);
    assert_eq!(expand("vim -- %u"), ["vim", "--", "/a/b c.txt"]);
    assert_eq!(expand("htop %i %c %k"), ["htop"]);
    assert_eq!(
        expand("'sh' -c 'echo 100%%' sh %f"),
        ["sh", "-c", "echo 100%", "sh", "/a/b c.txt"]
    );
    assert!(expand_exec("", path).is_none());
    assert!(expand_exec("'unterminated", path).is_none());
}

#[test]
fn worminal_entries_run_their_executed_program() {
    let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
    assert_eq!(
        executed(&words(&["x-terminal-emulator", "-e", "micro", "/a b"])),
        Some(words(&["micro", "/a b"]))
    );
    assert_eq!(
        executed(&words(&["worminal", "-T", "t", "--", "vim", "-e"])),
        Some(words(&["vim", "-e"]))
    );
    assert_eq!(executed(&words(&["worminal", "/a"])), None);
    assert_eq!(executed(&words(&["worminal", "-e"])), None);
    assert!(is_worminal(std::env::current_exe().unwrap().as_os_str()));
    assert!(!is_worminal(OsStr::new("sh")));
}

#[test]
fn the_header_names_the_directory_itself() {
    assert_eq!(header(&listing(b"/home/user/project", 0)), "project");
    assert_eq!(header(&listing(b"/home/user/", 0)), "user");
    assert_eq!(header(&listing(b"/", 0)), "/");
}

#[test]
fn commands_yield_at_least_half_the_view_to_the_listing() {
    assert_eq!(command_rows(3, 20), 3);
    assert_eq!(command_rows(30, 20), 10);
    assert_eq!(command_rows(5, 1), 0);
    assert_eq!(command_rows(0, 20), 0);
}
