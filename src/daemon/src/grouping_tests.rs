use super::*;

/// Regression: groups were keyed by name alone, so a `cd` moved a tab in among another host's tabs.
#[test]
fn title_groups_never_cross_hosts() {
    let scope = format!("grouping-{}", std::process::id());
    let listener = socket::listen(process::uid(), scope.as_bytes()).unwrap();
    let (mut service, _) = create(scope.as_bytes(), listener).unwrap();
    for (id, name) in [(1, "x"), (2, "x"), (3, "y"), (4, "z")] {
        let mut tab = Tab::browser(id, Vec::new());
        tab.title = name.into();
        if id <= 2 {
            tab.remote = Some(crate::masters::RemoteTab::new(1, b"peer".to_vec(), id));
        }
        service.tabs.push(tab);
    }
    let ids = |service: &Service| -> Vec<u32> { service.tabs.iter().map(|tab| tab.id).collect() };
    service.tabs[3].title = "x".into();
    service.tabs[3].regroup = true;
    service.group_by_title();
    assert_eq!(ids(&service), [1, 2, 3, 4], "no regrouping across hosts");
    service.reorder(3, 1);
    assert_eq!(
        ids(&service),
        [1, 2, 3, 4],
        "no drop inside another host's group"
    );
    service.reorder(3, 0);
    assert_eq!(ids(&service), [4, 1, 2, 3], "beside the group is allowed");
}
