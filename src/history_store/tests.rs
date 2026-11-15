//! The history buffer: recording, decimation as it fills, and reading it
//! back. Nothing here waits on time, so each async call is run to
//! completion on the spot.

use embassy_futures::block_on;

use super::*;

/// Records a sample whose grill set temperature is `marker`, to tell the
/// samples apart.
fn record_marked(marker: f32) {
    let mut state = DeviceState::idle();
    state.set_temp = Some(marker);
    state.fan_speed = (marker as u32 % 101) as u8;
    block_on(record(&state));
}

/// Every sample in the buffer, newest first, as their markers.
fn markers() -> Vec<f32> {
    let snapshot = block_on(snapshot());
    read_markers(&snapshot)
}

fn read_markers(snapshot: &Snapshot) -> Vec<f32> {
    let mut markers = Vec::new();
    let mut buf = [HistorySample::default(); 7];
    loop {
        let n = snapshot.read_batch(markers.len(), &mut buf);
        if n == 0 {
            return markers;
        }
        markers.extend(buf[..n].iter().map(|s| s.grill_set_temp));
    }
}

fn interval_secs() -> u64 {
    current_interval().as_secs()
}

#[freefall_test::test]
fn samples_read_back_newest_first() {
    assert!(markers().is_empty());
    for i in 0..10 {
        record_marked(i as f32);
    }
    assert_eq!(
        markers(),
        [9.0, 8.0, 7.0, 6.0, 5.0, 4.0, 3.0, 2.0, 1.0, 0.0]
    );

    // Reading from an offset, and past the end.
    let snapshot = block_on(snapshot());
    let mut buf = [HistorySample::default(); 4];
    assert_eq!(snapshot.read_batch(8, &mut buf), 2);
    assert_eq!(buf[0].grill_set_temp, 1.0);
    assert_eq!(snapshot.read_batch(10, &mut buf), 0);
}

#[freefall_test::test]
fn a_full_buffer_is_decimated_and_the_interval_doubles() {
    assert_eq!(interval_secs(), 5);
    for i in 0..CAPACITY {
        record_marked(i as f32);
    }
    assert_eq!(markers().len(), CAPACITY);
    assert_eq!(interval_secs(), 5);

    // The next sample finds the buffer full: pairs are averaged, oldest
    // first, and the sample itself is dropped, being at the old spacing.
    record_marked(-1.0);
    let after = markers();
    assert_eq!(after.len(), CAPACITY / 2);
    assert_eq!(interval_secs(), 10);
    assert_eq!(after.last(), Some(&0.5), "oldest pair 0 and 1");
    assert_eq!(after.first(), Some(&(CAPACITY as f32 - 1.5)), "newest pair");
    assert!(!after.contains(&-1.0));

    // Fan speeds average too (rounded down).
    let snapshot = block_on(snapshot());
    let mut oldest = [HistorySample::default(); 1];
    snapshot.read_batch(CAPACITY / 2 - 1, &mut oldest);
    assert_eq!(oldest[0].fan_speed, 0, "(0 + 1) / 2");
}

#[freefall_test::test]
fn the_interval_stops_at_60_s_and_then_the_oldest_rotates_out() {
    for i in 0..CAPACITY {
        record_marked(i as f32);
    }
    for expected in [10, 20, 40, 60] {
        // Decimate, then fill the freed half.
        record_marked(-1.0);
        assert_eq!(interval_secs(), expected);
        assert_eq!(markers().len(), CAPACITY / 2);
        for i in 0..CAPACITY / 2 {
            record_marked(1000.0 + i as f32);
        }
    }

    // At the longest interval, a full buffer drops its oldest sample.
    let before = markers();
    assert_eq!(before.len(), CAPACITY);
    record_marked(-2.0);
    let after = markers();
    assert_eq!(interval_secs(), 60);
    assert_eq!(after.len(), CAPACITY);
    assert_eq!(after[0], -2.0);
    assert_eq!(after[1..], before[..CAPACITY - 1]);
}

#[freefall_test::test]
fn a_snapshot_reads_its_own_samples_across_rotations() {
    // Get to the longest interval, full.
    for i in 0..CAPACITY {
        record_marked(i as f32);
    }
    for _ in 0..4 {
        record_marked(-1.0);
        for i in 0..CAPACITY / 2 {
            record_marked(i as f32);
        }
    }
    let snapshot = block_on(snapshot());
    let expected = read_markers(&snapshot);

    // New samples arriving while a response is being written rotate the
    // oldest out. The snapshot still reads what it saw, newest first, minus
    // what has gone.
    for i in 0..3 {
        record_marked(5000.0 + i as f32);
    }
    let read = read_markers(&snapshot);
    assert_eq!(read, expected[..CAPACITY - 3]);
}

#[freefall_test::test]
fn clearing_empties_the_buffer_and_resets_the_interval() {
    for i in 0..CAPACITY + 1 {
        record_marked(i as f32);
    }
    assert_eq!(interval_secs(), 10);
    block_on(clear());
    assert!(markers().is_empty());
    assert_eq!(interval_secs(), 5);
}

#[freefall_test::test]
fn averaging_keeps_a_reading_its_pair_lacks() {
    assert_eq!(avg_f32(10.0, 20.0), 15.0);
    assert_eq!(avg_f32(f32::NAN, 20.0), 20.0);
    assert_eq!(avg_f32(10.0, f32::NAN), 10.0);
    assert!(avg_f32(f32::NAN, f32::NAN).is_nan());

    let mut a = HistorySample::default();
    a.probe_temp[1] = 60.0;
    a.fan_speed = 100;
    let mut b = HistorySample::default();
    b.probe_temp[1] = 70.0;
    b.probe_temp[2] = 80.0;
    b.fan_speed = 51;
    let avg = average(&a, &b);
    assert_eq!(avg.probe_temp[1], 65.0);
    assert_eq!(avg.probe_temp[2], 80.0);
    assert!(avg.probe_temp[0].is_nan());
    assert_eq!(avg.fan_speed, 75);
}

#[freefall_test::test]
fn a_sample_records_missing_readings_as_nan() {
    let mut state = DeviceState::idle();
    state.current_temp = Some(100.0);
    state.probe_temp = [Some(60.0), None, None, None];
    state.probe_set_temp = [None, Some(70.0), None, None];
    let sample = HistorySample::from(&state);
    assert_eq!(sample.grill_temp, 100.0);
    assert!(sample.thermocouple_temp.is_nan());
    assert!(sample.grill_set_temp.is_nan());
    assert_eq!(sample.probe_temp[0], 60.0);
    assert!(sample.probe_temp[1].is_nan());
    assert_eq!(sample.probe_set_temp[1], 70.0);
}
