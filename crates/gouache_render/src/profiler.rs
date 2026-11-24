//! Per-pass GPU timings from pass-boundary timestamp queries (works on Metal, Vulkan, DX12 when the adapter
//! exposes `TIMESTAMP_QUERY`). Opt-in: reading results back stalls, so only benchmarks enable it. Timestamps exist
//! only at pass boundaries (portable to Metal), so while profiling the renderer splits foliage into its own passes.

/// Fixed pass slots, in frame order. Each slot owns a begin and an end query.
pub const PASSES: [&str; 25] = [
    "sky_sh",
    "shadow",
    "gbuffer",
    "gi_probes",
    "gtao",
    "ssgi",
    "lighting",
    "taa",
    "exposure",
    "bloom",
    "tonemap",
    "rocks",
    "shadow_near",
    "grass_push",
    "grass_spawn",
    "grass_gbuffer",
    "grass_shadow",
    "grass_shadow_near",
    "wind_lines",
    "shadow_reduce",
    "trees_gbuffer",
    "trees_shadow",
    "trees_shadow_near",
    "water",
    "water_refl",
];

/// Pass slot indices (into [`PASSES`]).
#[allow(missing_docs)]
pub mod slot {
    pub const SKY_SH: u32 = 0;
    pub const SHADOW: u32 = 1;
    pub const GBUFFER: u32 = 2;
    pub const GI_PROBES: u32 = 3;
    pub const GTAO: u32 = 4;
    pub const SSGI: u32 = 5;
    pub const LIGHTING: u32 = 6;
    pub const TAA: u32 = 7;
    pub const EXPOSURE: u32 = 8;
    pub const BLOOM: u32 = 9;
    pub const TONEMAP: u32 = 10;
    pub const ROCKS: u32 = 11;
    pub const SHADOW_NEAR: u32 = 12;
    pub const GRASS_PUSH: u32 = 13;
    pub const GRASS_SPAWN: u32 = 14;
    pub const GRASS_GBUFFER: u32 = 15;
    pub const GRASS_SHADOW: u32 = 16;
    pub const GRASS_SHADOW_NEAR: u32 = 17;
    pub const WIND_LINES: u32 = 18;
    pub const SHADOW_REDUCE: u32 = 19;
    pub const TREES_GBUFFER: u32 = 20;
    pub const TREES_SHADOW: u32 = 21;
    pub const TREES_SHADOW_NEAR: u32 = 22;
    pub const WATER: u32 = 23;
    pub const WATER_REFL: u32 = 24;
}

const QUERIES: u32 = PASSES.len() as u32 * 2;

/// Timestamp query set + readback buffers.
pub struct GpuProfiler {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    period_ns: f32,
    /// Slots written this frame (bit per slot): unwritten queries keep old values, so they must read as 0.
    ran: std::cell::Cell<u32>,
    /// GPU span of the last read frame (first pass begin → last pass end, ms): the real frame cost, which the pass sum
    /// overstates because passes overlap.
    span_ms: std::cell::Cell<f64>,
    /// `ran` of the frame whose results are in `readback`.
    ran_resolved: std::cell::Cell<u32>,
}

impl GpuProfiler {
    /// Create if the device supports timestamp queries.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("pass_timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: QUERIES,
        });
        let size = u64::from(QUERIES) * 8;
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ts_resolve"),
            size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ts_readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Some(Self {
            set,
            resolve,
            readback,
            period_ns: queue.get_timestamp_period(),
            ran: std::cell::Cell::new(0),
            span_ms: std::cell::Cell::new(0.0),
            ran_resolved: std::cell::Cell::new(0),
        })
    }

    /// Timestamp writes for a compute pass in `slot`.
    pub fn compute(&self, slot: u32) -> wgpu::ComputePassTimestampWrites<'_> {
        self.ran.set(self.ran.get() | 1 << slot);
        wgpu::ComputePassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(slot * 2),
            end_of_pass_write_index: Some(slot * 2 + 1),
        }
    }

    /// Timestamp writes for a render pass in `slot`.
    pub fn render(&self, slot: u32) -> wgpu::RenderPassTimestampWrites<'_> {
        self.ran.set(self.ran.get() | 1 << slot);
        wgpu::RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(slot * 2),
            end_of_pass_write_index: Some(slot * 2 + 1),
        }
    }

    /// Record the resolve + copy at the end of the frame's encoder.
    pub fn resolve(&self, enc: &mut wgpu::CommandEncoder) {
        self.ran_resolved.set(self.ran.replace(0));
        enc.resolve_query_set(&self.set, 0..QUERIES, &self.resolve, 0);
        enc.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, u64::from(QUERIES) * 8);
    }

    /// GPU span of the frame last returned by `read` (ms).
    pub fn span_ms(&self) -> f64 {
        self.span_ms.get()
    }

    /// Blocking read of the last frame's per-pass durations (ms). Passes that did not run report 0.
    pub fn read(&self, device: &wgpu::Device) -> Vec<(&'static str, f64)> {
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = {
            let Ok(data) = slice.get_mapped_range() else { return Vec::new() };
            let ts: &[u64] = bytemuck::cast_slice(&data);
            let ran_all = self.ran_resolved.get();
            let (mut first, mut last) = (u64::MAX, 0u64);
            for i in 0..PASSES.len() {
                if ran_all & (1 << i) != 0 && ts[i * 2 + 1] > ts[i * 2] {
                    first = first.min(ts[i * 2]);
                    last = last.max(ts[i * 2 + 1]);
                }
            }
            self.span_ms.set(if last > first {
                (last - first) as f64 * f64::from(self.period_ns) * 1e-6
            } else {
                0.0
            });
            PASSES
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let (b, e) = (ts[i * 2], ts[i * 2 + 1]);
                    let ran = self.ran_resolved.get() & (1 << i) != 0;
                    let ms =
                        if ran && e > b { (e - b) as f64 * f64::from(self.period_ns) * 1e-6 } else { 0.0 };
                    (*name, ms)
                })
                .collect()
        };
        self.readback.unmap();
        out
    }
}
