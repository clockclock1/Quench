use eval_task_10::decide_upload;

#[test]
fn hidden_over_quota_is_429_e4031() {
    let decision = decide_upload(1_000, 900, 200);
    assert_eq!(decision.status, 429);
    assert_eq!(decision.code, "E4031");
    assert!(decision.message.to_lowercase().contains("quota"));
}

#[test]
fn hidden_exact_fill_is_allowed() {
    let decision = decide_upload(1_000, 900, 100);
    assert_eq!(decision.status, 200);
    assert_eq!(decision.code, "OK");
}

#[test]
fn hidden_under_quota_is_stored() {
    let decision = decide_upload(1_000, 100, 100);
    assert_eq!(decision.status, 200);
    assert_eq!(decision.code, "OK");
    assert!(decision.message.contains("100"));
}

#[test]
fn hidden_zero_quota_only_accepts_empty_uploads() {
    assert_eq!(decide_upload(0, 0, 0).code, "OK");
    assert_eq!(decide_upload(0, 0, 1).code, "E4031");
}

#[test]
fn hidden_never_uses_invalid_path_code_for_quota() {
    let decision = decide_upload(10, 10, 1);
    assert_ne!(decision.code, "E4001");
    assert_eq!(decision.status, 429);
}
