//! Per-pass GPU timings from pass-boundary timestamp queries (works on Metal, Vulkan, DX12 when the adapter
//! exposes `TIMESTAMP_QUERY`). Opt-in: reading results back stalls, so only benchmarks enable it.

/// Fixed pass slots, in frame order. Each slot owns a begin and an end query.
pub const PASSES: [&str; 12] = [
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
}

const QUERIES: u32 = PASSES.len() as u32 * 2;

/// Timestamp query set + readback buffers.
pub struct GpuProfiler {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    period_ns: f32,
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
        Some(Self { set, resolve, readback, period_ns: queue.get_timestamp_period() })
    }

    /// Timestamp writes for a compute pass in `slot`.
    pub fn compute(&self, slot: u32) -> wgpu::ComputePassTimestampWrites<'_> {
        wgpu::ComputePassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(slot * 2),
            end_of_pass_write_index: Some(slot * 2 + 1),
        }
    }

    /// Timestamp writes for a render pass in `slot`.
    pub fn render(&self, slot: u32) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(slot * 2),
            end_of_pass_write_index: Some(slot * 2 + 1),
        }
    }

    /// Record the resolve + copy at the end of the frame's encoder.
    pub fn resolve(&self, enc: &mut wgpu::CommandEncoder) {
        enc.resolve_query_set(&self.set, 0..QUERIES, &self.resolve, 0);
        enc.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, u64::from(QUERIES) * 8);
    }

    /// Blocking read of the last frame's per-pass durations (ms). Passes that did not run report 0.
    pub fn read(&self, device: &wgpu::Device) -> Vec<(&'static str, f64)> {
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = {
            let Ok(data) = slice.get_mapped_range() else { return Vec::new() };
            let ts: &[u64] = bytemuck::cast_slice(&data);
            PASSES
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let (b, e) = (ts[i * 2], ts[i * 2 + 1]);
                    let ms = if e > b { (e - b) as f64 * f64::from(self.period_ns) * 1e-6 } else { 0.0 };
                    (*name, ms)
                })
                .collect()
        };
        self.readback.unmap();
        out
    }
}
