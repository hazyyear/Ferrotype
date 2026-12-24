//! GPU acceleration through wgpu: Vulkan (AMD, NVIDIA, Intel, integrated and APUs), Metal (Apple), DX12 (Windows).
//! Runs the per-pixel tone and colour stage. Any problem, or no usable GPU, and the CPU path runs instead.
//! FERROTYPE_GPU=off turns it off; FERROTYPE_GPU=force also accepts software adapters (for testing).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    name: String,
    /// Largest storage buffer we may bind, in bytes.
    max_bind: u64,
    lock: Mutex<()>,
}

static BROKEN: AtomicBool = AtomicBool::new(false);
/// Switched off in Settings.
static OFF: AtomicBool = AtomicBool::new(false);

/// Render on the CPU from now on (or on the GPU again), for a graphics driver that shows wrong pictures.
pub fn switch_off(off: bool) {
    OFF.store(off, Ordering::Relaxed);
}
/// Successful GPU passes, so tests can tell the GPU really ran.
static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Below this many pixels, the copy to and from the GPU costs more than it saves.
pub const MIN_PIXELS: usize = 250_000;

thread_local! {
    static CPU_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with the GPU off on this thread (to compare against the CPU).
#[cfg(test)]
pub fn on_cpu<R>(f: impl FnOnce() -> R) -> R {
    CPU_ONLY.with(|c| c.set(true));
    let r = f();
    CPU_ONLY.with(|c| c.set(false));
    r
}

static G: OnceLock<Option<Gpu>> = OnceLock::new();
/// Set while `warm_up` is finding the GPU in the background; renders use the CPU until it is ready.
static WARMING: AtomicBool = AtomicBool::new(false);

/// Find and set up the GPU on a background thread (it can take seconds, most of all when there is none),
/// so the first preview doesn't wait for it. Renders started meanwhile run on the CPU.
pub fn warm_up() {
    if G.get().is_some() || WARMING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        let _ = setup();
        WARMING.store(false, Ordering::Release);
    });
}

fn gpu() -> Option<&'static Gpu> {
    if BROKEN.load(Ordering::Relaxed) || OFF.load(Ordering::Relaxed) || CPU_ONLY.with(|c| c.get()) {
        return None;
    }
    if let Some(g) = G.get() {
        return g.as_ref();
    }
    if WARMING.load(Ordering::Acquire) {
        return None;
    }
    setup()
}

fn setup() -> Option<&'static Gpu> {
    G.get_or_init(|| {
        let mode = std::env::var("FERROTYPE_GPU").unwrap_or_default().to_lowercase();
        if mode == "off" || mode == "0" {
            return None;
        }
        // A driver crash during setup must not take the app down.
        let g = std::panic::catch_unwind(|| pollster::block_on(init(mode == "force"))).ok().flatten();
        match &g {
            Some(g) => eprintln!("ferrotype: GPU acceleration on {}", g.name),
            None => eprintln!("ferrotype: no usable GPU, rendering on the CPU"),
        }
        g
    })
    .as_ref()
}

async fn init(allow_software: bool) -> Option<Gpu> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })
        .await
        .ok()?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu && !allow_software {
        return None;
    }
    if !adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
        return None;
    }
    let al = adapter.limits();
    let limits = wgpu::Limits {
        max_storage_buffer_binding_size: al.max_storage_buffer_binding_size,
        max_buffer_size: al.max_buffer_size,
        max_storage_buffers_per_shader_stage: 3,
        ..wgpu::Limits::downlevel_defaults()
    };
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor { label: Some("ferrotype"), required_limits: limits, ..Default::default() })
        .await
        .ok()?;
    device.on_uncaptured_error(std::sync::Arc::new(|e: wgpu::Error| {
        eprintln!("ferrotype: GPU error, switching to the CPU: {e}");
        BROKEN.store(true, Ordering::Relaxed);
    }));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(include_str!("gpu.wgsl").into()) });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("tone"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let max_bind = (al.max_storage_buffer_binding_size as u64).min(al.max_buffer_size).min(256 << 20);
    Some(Gpu { device, queue, pipeline, name: format!("{} ({:?})", info.name, info.backend), max_bind, lock: Mutex::new(()) })
}

/// What renders, for display; doesn't start the GPU (it starts with the first big render).
pub fn status() -> String {
    match G.get() {
        _ if BROKEN.load(Ordering::Relaxed) => "CPU (the GPU reported an error)".into(),
        _ if OFF.load(Ordering::Relaxed) => "CPU (the GPU is switched off in Settings)".into(),
        Some(Some(g)) => format!("GPU: {}", g.name),
        Some(None) => "CPU (no usable GPU)".into(),
        None => "Not started yet".into(),
    }
}

/// Run the tone and colour stage on `img` (packed RGB, `w` wide) in place. `aux` holds the optional
/// per-pixel inputs (lp, big blur, small blur, haze) and `prm` the settings from develop::gpu_params,
/// with indices 0..=3 filled in here. Returns false if the GPU is unavailable; `img` is then unchanged.
pub fn tone_stage(img: &mut [f32], w: usize, y_off: f32, aux: [Option<&[f32]>; 4], mut prm: Vec<f32>) -> bool {
    let Some(g) = gpu() else { return false };
    let h = img.len() / 3 / w.max(1);
    if w == 0 || h == 0 {
        return false;
    }
    let _guard = g.lock.lock().unwrap_or_else(|e| e.into_inner());
    // Rows per pass, so every buffer fits the adapter's binding limit (aux: four floats a pixel).
    let band = ((g.max_bind / (w as u64 * 16)) as usize).clamp(1, h);
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if band >= h {
            // The whole picture in one pass (up to 16 MP): straight from `img` and back into it. A pass writes
            // its result only once it is through, so a failed one leaves `img` as it was.
            (prm[0], prm[1], prm[3]) = (w as f32, h as f32, y_off);
            return pass(g, img, w, h, 0, &aux, &prm);
        }
        // In bands: into a copy, so a pass failing half way down leaves `img` whole for the CPU.
        let mut out = img.to_vec();
        for y in (0..h).step_by(band) {
            let rows = band.min(h - y);
            prm[0] = w as f32;
            prm[1] = rows as f32;
            prm[3] = y_off + y as f32;
            let px = &mut out[y * w * 3..(y + rows) * w * 3];
            if !pass(g, px, w, rows, y, &aux, &prm) {
                return false;
            }
        }
        img.copy_from_slice(&out);
        true
    }))
    .unwrap_or(false);
    if ok {
        RUNS.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        BROKEN.store(true, Ordering::Relaxed);
        false
    }
}

/// Floats as the bytes a GPU buffer holds: little-endian, which every machine we build for already is, so
/// nothing is converted. (This used to build a byte vector a float at a time, twice a pass, which cost more
/// than a fast GPU takes for the stage itself.)
fn bytes(v: &[f32]) -> std::borrow::Cow<'_, [u8]> {
    if cfg!(target_endian = "little") {
        std::borrow::Cow::Borrowed(bytemuck::cast_slice(v))
    } else {
        std::borrow::Cow::Owned(v.iter().flat_map(|f| f.to_le_bytes()).collect())
    }
}

/// A buffer's bytes back into floats, on every core.
fn take(dst: &mut [f32], src: &[u8]) {
    use rayon::prelude::*;
    dst.par_chunks_mut(1 << 16).zip(src.par_chunks(4 << 16)).for_each(|(f, b)| {
        for (f, b) in f.iter_mut().zip(b.chunks_exact(4)) {
            *f = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
    });
}

/// Time spent waiting for the GPU itself rather than handing data over, for the benchmark.
#[cfg(test)]
pub static WAITED_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn pass(g: &Gpu, px: &mut [f32], w: usize, rows: usize, y: usize, aux: &[Option<&[f32]>; 4], prm: &[f32]) -> bool {
    let d = &g.device;
    let n = w * rows;
    // Storage buffers, filled through the queue: one copy, straight from our memory. A buffer starts out as
    // zeros, so a plane that isn't there (and isn't read) needs nothing written.
    let storage = |floats: usize, extra: wgpu::BufferUsages| d.create_buffer(&wgpu::BufferDescriptor { label: None, size: (floats * 4) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | extra, mapped_at_creation: false });
    let img_buf = storage(n * 3, wgpu::BufferUsages::COPY_SRC);
    g.queue.write_buffer(&img_buf, 0, &bytes(px));
    // The four optional planes one after the other.
    let plane = if aux.iter().any(|a| a.is_some()) { n } else { 1 };
    let aux_buf = storage(4 * plane, wgpu::BufferUsages::empty());
    for (k, a) in aux.iter().enumerate() {
        if let Some(a) = a {
            g.queue.write_buffer(&aux_buf, (k * plane * 4) as u64, &bytes(&a[y * w..y * w + n]));
        }
    }
    let prm_buf = storage(prm.len(), wgpu::BufferUsages::empty());
    g.queue.write_buffer(&prm_buf, 0, &bytes(prm));
    let size = (n * 12) as u64;
    let read = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let layout = g.pipeline.get_bind_group_layout(0);
    let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: img_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: aux_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: prm_buf.as_entire_binding() },
        ],
    });
    let mut enc = d.create_command_encoder(&Default::default());
    {
        let mut cp = enc.begin_compute_pass(&Default::default());
        cp.set_pipeline(&g.pipeline);
        cp.set_bind_group(0, &group, &[]);
        cp.dispatch_workgroups((w as u32).div_ceil(16), (rows as u32).div_ceil(16), 1);
    }
    enc.copy_buffer_to_buffer(&img_buf, 0, &read, 0, size);
    #[cfg(test)]
    let started = std::time::Instant::now();
    g.queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.map_async(wgpu::MapMode::Read, .., move |r| { let _ = tx.send(r.is_ok()); });
    let done = d.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).is_ok() && rx.recv() == Ok(true);
    #[cfg(test)]
    WAITED_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    // An error reported meanwhile means the result can't be trusted: leave the picture as it is.
    if !done || BROKEN.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(view) = read.get_mapped_range(..) else { return false };
    take(px, &view);
    true
}

#[cfg(test)]
mod tests {
    use crate::develop::{Params, render};

    #[test]
    fn gpu_matches_cpu() {
        // SAFETY: set before any GPU use; lets the test use a software GPU (lavapipe) when there is no real one.
        unsafe { std::env::set_var("FERROTYPE_GPU", "force") };
        // gpu.wgsl repeats develop::finish, and this is the only check that the two still agree, so don't pass quietly.
        if super::gpu().is_none() {
            assert!(
                std::env::var_os("FERROTYPE_SKIP_GPU_TEST").is_some(),
                "no GPU adapter: install a software one (Linux: mesa-vulkan-drivers) or set FERROTYPE_SKIP_GPU_TEST=1"
            );
            eprintln!("no GPU adapter here, skipped by FERROTYPE_SKIP_GPU_TEST");
            return;
        }
        let (w, h) = (640u32, 480u32);
        let img = image::Rgb32FImage::from_fn(w, h, |x, y| {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            image::Rgb([u * 1.4, v * v, ((u * 9.0).sin() * 0.5 + 0.5) * (1.0 - v)])
        });
        let mut p = Params::default();
        (p.exposure, p.contrast, p.highlights, p.shadows, p.whites, p.blacks) = (0.3, 30.0, -40.0, 35.0, 10.0, -15.0);
        (p.clarity, p.texture, p.dehaze, p.saturation, p.vibrance) = (25.0, 20.0, 15.0, 10.0, 20.0);
        (p.c_sh, p.c_li) = (10.0, -10.0);
        p.hsl[0] = [10.0, 20.0, -10.0];
        p.hsl[5] = [-15.0, -30.0, 15.0];
        p.grade[0] = [220.0, 30.0, 5.0];
        p.grade[2] = [40.0, 25.0, -5.0];
        p.curves[0] = vec![[0.0, 0.05], [0.5, 0.55], [1.0, 0.95]];
        (p.vig, p.vig_round, p.gr_amt) = (-30.0, 20.0, 30.0);
        let check = |p: &Params| {
            let g = render(&img, p, 1.0);
            let c = super::on_cpu(|| render(&img, p, 1.0));
            let d: Vec<f32> = g.iter().zip(c.iter()).map(|(a, b)| (a - b).abs()).collect();
            let (max, mean) = (d.iter().cloned().fold(0.0, f32::max), d.iter().sum::<f32>() / d.len() as f32);
            assert!(max < 0.03 && mean < 0.001, "GPU differs from CPU: max {max}, mean {mean}");
        };
        check(&p);
        assert!(super::RUNS.load(super::Ordering::Relaxed) > 0, "the GPU path never ran");
        p.curve_lum = true;
        p.dehaze = -20.0;
        p.vig = 25.0;
        check(&p);
        p.agx = true;
        check(&p);
        // Past white, and every slider that bends the tones at its end.
        let hard = Params { exposure: 2.0, highlights: -100.0, shadows: 100.0, whites: 60.0, blacks: -60.0, dehaze: 100.0, vibrance: 100.0, c_sh: 100.0, c_da: -100.0, c_li: 100.0, c_hi: -100.0, ..Default::default() };
        check(&hard);
        check(&Params { shadows: -100.0, dehaze: -100.0, vibrance: -100.0, ..hard });
    }
}
