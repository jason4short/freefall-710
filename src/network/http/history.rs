use core::fmt;

use embassy_time::Instant;
use picoserve::response::chunked::{ChunkWriter, ChunkedResponse, Chunks, ChunksWritten};
use serde::Serialize;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::history_store::{self, HistorySample};

use super::CORS_ORIGIN;

#[derive(serde::Deserialize)]
pub(crate) struct HistoryQuery {
    seconds: Option<u64>,
}

#[derive(Clone, Serialize)]
pub struct HistoryResponseSample {
    pub age: u32,
    pub current_temp_c: Option<f32>,
    pub thermocouple_temp_c: Option<f32>,
    pub probe_temp_c: [Option<f32>; 4],
    pub set_temp_c: Option<f32>,
    pub probe_set_temp_c: [Option<f32>; 4],
    pub fan_speed_pct: u8,
}

impl HistoryResponseSample {
    fn from_sample(s: HistorySample, snapshot_time: Instant) -> Self {
        fn opt(v: f32) -> Option<f32> {
            if v.is_nan() { None } else { Some(v) }
        }
        // Age = seconds elapsed between the sample's recorded time and the
        // response snapshot time. Saturating cast to u32 (well beyond the
        // 12-hour buffer span; only a guard against pathological inputs).
        let age = (snapshot_time - s.time).as_secs().min(u32::MAX as u64) as u32;
        HistoryResponseSample {
            age,
            current_temp_c: opt(s.grill_temp),
            thermocouple_temp_c: opt(s.thermocouple_temp),
            probe_temp_c: s.probe_temp.map(opt),
            set_temp_c: opt(s.grill_set_temp),
            probe_set_temp_c: s.probe_set_temp.map(opt),
            fan_speed_pct: s.fan_speed,
        }
    }
}

// Hand-rolled JSON serialization for HistoryResponseSample.
// Using Serde serialization would force a heap allocation per sample, where as
// if we manually implement our own serialization that can operate on a the ChunkWriter
// the json data is writen directly into the reponse buffer with no allocation.
//
// Floats are formatted with `ryu` rather than `{}` (core's default float Display).
// core's shortest-round-trip formatter (grisu) reserves >1.5KB of stack per call
// for its digit-generation buffers; with only ~39KB of stack total (shared by every
// embassy task on this single-core executor) and up to 9 floats formatted per sample,
// that was enough to trip the stack guard and hang the device. ryu's formatter has a
// small, fixed-size buffer and is what picoserve's own JSON serializer uses for floats.
fn write_temp(f: &mut fmt::Formatter<'_>, t: Option<f32>) -> fmt::Result {
    match t {
        Some(t) => f.write_str(ryu::Buffer::new().format_finite(t)),
        None => f.write_str("null"),
    }
}

impl fmt::Display for HistoryResponseSample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{\"age\":{},\"current_temp_c\":", self.age)?;
        write_temp(f, self.current_temp_c)?;
        write!(f, ",\"thermocouple_temp_c\":")?;
        write_temp(f, self.thermocouple_temp_c)?;
        write!(f, ",\"probe_temp_c\":[")?;
        for (i, p) in self.probe_temp_c.iter().enumerate() {
            if i > 0 {
                write!(f, ",")?;
            }
            write_temp(f, *p)?;
        }
        write!(f, "],\"set_temp_c\":")?;
        write_temp(f, self.set_temp_c)?;
        write!(f, ",\"probe_set_temp_c\":[")?;
        for (i, p) in self.probe_set_temp_c.iter().enumerate() {
            if i > 0 {
                write!(f, ",")?;
            }
            write_temp(f, *p)?;
        }
        write!(f, "],\"fan_speed_pct\":{}}}", self.fan_speed_pct)
    }
}

// Streams the history as a JSON array of HistoryResponseSample (newest-first)
// using HTTP chunked transfer encoding. Each 16-sample read batch becomes one
// HTTP chunk, so we read each sample from HISTORY exactly once.
//
// The Snapshot holds DECIMATION_LOCK for its lifetime, blocking decimation.
struct HistoryResponse {
    snapshot: history_store::Snapshot,
    max_age_secs: Option<u64>,
}

impl HistoryResponse {
    async fn new(max_age_secs: Option<u64>) -> Self {
        Self {
            snapshot: history_store::snapshot().await,
            max_age_secs,
        }
    }
}

impl Chunks for HistoryResponse {
    fn content_type(&self) -> &'static str {
        "application/json"
    }

    async fn write_chunks<W: picoserve::io::Write>(
        self,
        mut writer: ChunkWriter<W>,
    ) -> Result<ChunksWritten, W::Error> {
        const BATCH: usize = 4;
        let mut buf = [HistorySample::default(); BATCH];
        let snapshot_time = self.snapshot.snapshot_time;
        let len = self.snapshot.len;

        let mut first = true;
        let mut start = 0;

        writer.write_chunk(b"[").await?;

        'outer: while start < len {
            let n = self.snapshot.read_batch(start, &mut buf);
            if n == 0 {
                break;
            }
            for sample in &buf[..n] {
                let s = HistoryResponseSample::from_sample(*sample, snapshot_time);
                if let Some(max_age) = self.max_age_secs
                    && (s.age as u64) > max_age
                {
                    break 'outer;
                }
                if first {
                    writer.write_fmt(format_args!("{s}")).await?;
                    first = false;
                } else {
                    writer.write_fmt(format_args!(",{s}")).await?;
                }
            }
            start += n;
        }

        writer.write_chunk(b"]").await?;
        writer.finalize().await
    }
}

pub(crate) async fn handle_history(
    picoserve::extract::Query(HistoryQuery { seconds }): picoserve::extract::Query<HistoryQuery>,
) -> impl picoserve::response::IntoResponse {
    ChunkedResponse::new(HistoryResponse::new(seconds).await)
        .into_response()
        .with_headers(CORS_ORIGIN)
}
