use eval_task_10::decide_upload;

#[test]
fn over_quota_is_rejected_with_quota_error() {
    let decision = decide_upload(1_000, 900, 200);
    assert_eq!(decision.status, 429);
    assert_eq!(decision.code, "E4031");
}

#[test]
fn filling_the_quota_exactly_is_allowed() {
    let decision = decide_upload(1_000, 900, 100);
    assert_eq!(decision.status, 200);
    assert_eq!(decision.code, "OK");
}

#[test]
fn uploads_below_the_quota_are_stored() {
    let decision = decide_upload(1_000, 100, 100);
    assert_eq!(decision.status, 200);
    assert!(decision.message.contains("100"));
}
