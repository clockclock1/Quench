use eval_task_09::{format_bytes, format_duration};

#[test]
fn durations_skip_zero_components() {
    assert_eq!(format_duration(0), "0ms");
    assert_eq!(format_duration(3_600_000), "1h");
    assert_eq!(format_duration(3_600_500), "1h 500ms");
    assert_eq!(format_duration(90_000), "1m 30s");
}

#[test]
fn bytes_respect_unit_boundaries() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(1024), "1.0 KiB");
    assert_eq!(format_bytes(1_048_576), "1.0 MiB");
}

#[test]
fn small_durations_keep_milliseconds() {
    assert_eq!(format_duration(500), "500ms");
    assert_eq!(format_duration(1_500), "1s 500ms");
    assert_eq!(format_bytes(1536), "1.5 KiB");
}
