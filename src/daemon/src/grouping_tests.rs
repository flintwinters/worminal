use super::*;

/// Regression: groups were keyed by name alone, so a `cd` moved a tab in among another host's tabs.
#[test]
fn title_groups_never_cross_hosts() {
    let scope = format!("grouping-{}", std::process::id());
    let listener = socket::listen(process::uid(), scope.as_bytes()).unwrap();
    let (mut service, _) = create(scope.as_bytes(), listener).unwrap();
    for (id, name) in [(1, "y"), (2, "z"), (3, "x"), (4, "x")] {
        let mut tab = Tab::browser(id, Vec::new());
        tab.title = name.into();
        if id > 2 {
            tab.remote = Some(crate::masters::RemoteTab::new(1, b"peer".to_vec(), id));
        }
        service.tabs.push(tab);
    }
    let ids = |service: &Service| -> Vec<u32> { service.tabs.iter().map(|tab| tab.id).collect() };
    service.tabs[0].title = "x".into();
    service.tabs[0].regroup = true;
    service.group_by_title();
    assert_eq!(ids(&service), [1, 2, 3, 4], "no regrouping across hosts");
    service.reorder(2, 1);
    assert_eq!(
        ids(&service),
        [1, 2, 3, 4],
        "no drop inside another host's group"
    );
    service.reorder(1, 3);
    assert_eq!(
        ids(&service),
        [1, 2, 3, 4],
        "local tabs stay before the master"
    );
}

#[test]
fn restoring_old_slots_and_opening_local_tabs_keeps_hosts_together() {
    let mut fixture = network_tests::Fixture::sized(0, 80, 24, 1);
    let service = &mut fixture.service;
    let path = service.masters_path.as_ref().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let saved = serde_json::json!({"masters":["a","b"],"tabs":[
        {"id":4,"host":"b","remote":1,"after":0},
        {"id":3,"host":"a","remote":2,"after":1},
        {"id":5,"host":"b","remote":2,"after":3}
    ]});
    std::fs::write(path, saved.to_string()).unwrap();
    service.restore_masters(true);
    service.clients.get_mut(&1).unwrap().focused_tab = Some(4);
    let focused = service.open_browser(Vec::new(), Some(1)).unwrap();
    let detached = service.open_browser(Vec::new(), None).unwrap();
    let ids: Vec<_> = service.tabs.iter().map(|tab| tab.id).collect();
    assert_eq!(ids, [1, focused, detached, 3, 4, 5]);
}
