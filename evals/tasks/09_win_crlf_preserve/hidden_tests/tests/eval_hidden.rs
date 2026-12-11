use eval_task_09::{format_bytes, format_duration};

#[test]
fn hidden_duration_components() {
    assert_eq!(format_duration(0), "0ms");
    assert_eq!(format_duration(999), "999ms");
    assert_eq!(format_duration(1_000), "1s");
    assert_eq!(format_duration(60_000), "1m");
    assert_eq!(format_duration(61_000), "1m 1s");
    assert_eq!(format_duration(7_200_000), "2h");
    assert_eq!(format_duration(3_600_000), "1h");
    assert_eq!(format_duration(3_600_500), "1h 500ms");
    assert_eq!(format_duration(86_400_000), "24h");
}

#[test]
fn hidden_byte_units() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1023), "1023 B");
    assert_eq!(format_bytes(1024), "1.0 KiB");
    assert_eq!(format_bytes(1536), "1.5 KiB");
    assert_eq!(format_bytes(5000), "4.9 KiB");
    assert_eq!(format_bytes(1_048_576), "1.0 MiB");
    assert_eq!(format_bytes(1_073_741_824), "1.0 GiB");
}
