use eval_task_05::cache::TtlCache;

#[test]
fn hidden_returns_values_within_ttl() {
    let mut cache = TtlCache::new(4);
    cache.insert("a", 1, 1_000, 500);
    assert_eq!(cache.get(&"a", 1_000), Some(1));
    assert_eq!(cache.get(&"a", 1_499), Some(1));
    assert_eq!(cache.get(&"a", 1_500), None);
}

#[test]
fn hidden_expired_entry_is_purged() {
    let mut cache: TtlCache<&str, i32> = TtlCache::new(2);
    cache.insert("a", 7, 100, 50);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.get(&"a", 200), None);
    assert_eq!(cache.len(), 0);
    assert!(cache.is_empty());
}

#[test]
fn hidden_zero_ttl_expires_immediately() {
    let mut cache = TtlCache::new(2);
    cache.insert("a", 1, 42, 0);
    assert_eq!(cache.get(&"a", 42), None);
}

#[test]
fn hidden_lru_evicts_least_recently_used() {
    let mut cache = TtlCache::new(2);
    cache.insert("a", 1, 0, 10_000);
    cache.insert("b", 2, 0, 10_000);
    assert_eq!(cache.get(&"a", 1), Some(1));
    cache.insert("c", 3, 2, 10_000);
    assert_eq!(cache.get(&"b", 3), None);
    assert_eq!(cache.get(&"a", 3), Some(1));
    assert_eq!(cache.get(&"c", 3), Some(3));
    assert_eq!(cache.len(), 2);
}

#[test]
fn hidden_overwrite_refreshes_value_and_expiry() {
    let mut cache = TtlCache::new(4);
    cache.insert("a", 1, 0, 1_000);
    cache.insert("a", 9, 500, 1_000);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.get(&"a", 1_400), Some(9));
    assert_eq!(cache.get(&"a", 1_500), None);
    assert_eq!(cache.len(), 0);
}

#[test]
fn hidden_capacity_zero_holds_one_entry() {
    let mut cache = TtlCache::new(0);
    cache.insert("a", 1, 0, 1_000);
    cache.insert("b", 2, 0, 1_000);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.get(&"a", 1), None);
    assert_eq!(cache.get(&"b", 1), Some(2));
}

#[test]
fn hidden_remove_returns_and_drops() {
    let mut cache = TtlCache::new(2);
    cache.insert("a", 1, 0, 1_000);
    assert_eq!(cache.remove(&"a"), Some(1));
    assert_eq!(cache.remove(&"a"), None);
    assert!(cache.is_empty());
}
