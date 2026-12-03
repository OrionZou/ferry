use super::*;

#[test]
fn small_skips_are_one_segment() {
    let plan = skip::Plan {
        to: 50_000,
        replacement: b"\x1b[?1049h".to_vec(),
        alt_screen: true,
    };
    let segments = skip_segments(1000, &plan);
    assert_eq!(segments.len(), 1);
    assert_eq!((segments[0].start, segments[0].end), (1000, 50_000));
    assert!(segments[0].skip);
    assert_eq!(segments[0].data().unwrap(), plan.replacement);
}

#[test]
fn large_skips_are_split_in_order() {
    let mut replacement = Vec::new();
    for i in 0..400u32 {
        replacement.extend_from_slice(
            format!("\x1b]2;{:08x}\x07", i.wrapping_mul(2_654_435_761)).as_bytes(),
        );
    }
    let plan = skip::Plan {
        to: 90_000,
        replacement: replacement.clone(),
        alt_screen: false,
    };
    let segments = skip_segments(1000, &plan);
    assert!(segments.len() > 1);
    let mut expected_start = 1000;
    let mut joined = Vec::new();
    for segment in &segments {
        assert_eq!(segment.start, expected_start);
        assert!(segment.end > segment.start);
        assert!(segment.payload.len() <= MAX_SEGMENT_PAYLOAD);
        expected_start = segment.end;
        joined.extend(segment.data().unwrap());
    }
    assert_eq!(expected_start, 90_000);
    assert_eq!(joined, replacement);
}
