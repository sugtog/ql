//! Optional OpenCL path for large projected rasters.
//!
//! The library and all OpenCL entry points are loaded at run time.  A missing
//! ICD, an old driver, or a kernel error therefore leaves the normal Cairo/Rust
//! path untouched.  The first eligible frame only starts a background warm-up;
//! it is deliberately never made to wait for the GPU.

use super::{Band, Bands, Location, Samples, pixel};
use anyhow::{Result, bail, ensure};
use cairo::ImageSurface;
use libloading::Library;
use rayon::prelude::*;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
#[path = "metal.rs"]
mod metal;

type ClInt = i32;
type ClUint = u32;
type ClUlong = u64;
type ClSize = usize;
type ClBool = ClUint;
type ClPlatform = *mut c_void;
type ClDevice = *mut c_void;
type ClContext = *mut c_void;
type ClQueue = *mut c_void;
type ClProgram = *mut c_void;
type ClKernel = *mut c_void;
type ClMem = *mut c_void;

const CL_SUCCESS: ClInt = 0;
const CL_DEVICE_NOT_FOUND: ClInt = -1;
const CL_DEVICE_TYPE_GPU: ClUlong = 1 << 2;
const CL_MEM_READ_ONLY: ClUlong = 1 << 0;
const CL_MEM_WRITE_ONLY: ClUlong = 1 << 1;
const CL_MEM_COPY_HOST_PTR: ClUlong = 1 << 5;
const CL_TRUE: ClBool = 1;
const CL_DEVICE_NAME: ClUint = 0x102b;
const CL_PROGRAM_BUILD_LOG: ClUint = 0x1183;
#[cfg(test)]
const OUT: u32 = u32::MAX;

type GetPlatformIds = unsafe extern "C" fn(ClUint, *mut ClPlatform, *mut ClUint) -> ClInt;
type GetDeviceIds =
    unsafe extern "C" fn(ClPlatform, ClUlong, ClUint, *mut ClDevice, *mut ClUint) -> ClInt;
type GetDeviceInfo =
    unsafe extern "C" fn(ClDevice, ClUint, ClSize, *mut c_void, *mut ClSize) -> ClInt;
type CreateContext = unsafe extern "C" fn(
    *const isize,
    ClUint,
    *const ClDevice,
    Option<unsafe extern "C" fn(*const c_char, *const c_void, ClSize, *mut c_void)>,
    *mut c_void,
    *mut ClInt,
) -> ClContext;
type CreateCommandQueue = unsafe extern "C" fn(ClContext, ClDevice, ClUlong, *mut ClInt) -> ClQueue;
type CreateProgramWithSource = unsafe extern "C" fn(
    ClContext,
    ClUint,
    *const *const c_char,
    *const ClSize,
    *mut ClInt,
) -> ClProgram;
type BuildProgram = unsafe extern "C" fn(
    ClProgram,
    ClUint,
    *const ClDevice,
    *const c_char,
    Option<unsafe extern "C" fn(ClProgram, *mut c_void)>,
    *mut c_void,
) -> ClInt;
type GetProgramBuildInfo =
    unsafe extern "C" fn(ClProgram, ClDevice, ClUint, ClSize, *mut c_void, *mut ClSize) -> ClInt;
type CreateKernel = unsafe extern "C" fn(ClProgram, *const c_char, *mut ClInt) -> ClKernel;
type CreateBuffer =
    unsafe extern "C" fn(ClContext, ClUlong, ClSize, *mut c_void, *mut ClInt) -> ClMem;
type SetKernelArg = unsafe extern "C" fn(ClKernel, ClUint, ClSize, *const c_void) -> ClInt;
type EnqueueNdRangeKernel = unsafe extern "C" fn(
    ClQueue,
    ClKernel,
    ClUint,
    *const ClSize,
    *const ClSize,
    *const ClSize,
    ClUint,
    *const *mut c_void,
    *mut *mut c_void,
) -> ClInt;
type EnqueueReadBuffer = unsafe extern "C" fn(
    ClQueue,
    ClMem,
    ClBool,
    ClSize,
    ClSize,
    *mut c_void,
    ClUint,
    *const *mut c_void,
    *mut *mut c_void,
) -> ClInt;
type EnqueueWriteBuffer = unsafe extern "C" fn(
    ClQueue,
    ClMem,
    ClBool,
    ClSize,
    ClSize,
    *const c_void,
    ClUint,
    *const *mut c_void,
    *mut *mut c_void,
) -> ClInt;
type ReleaseMem = unsafe extern "C" fn(ClMem) -> ClInt;
type ReleaseKernel = unsafe extern "C" fn(ClKernel) -> ClInt;
type ReleaseProgram = unsafe extern "C" fn(ClProgram) -> ClInt;
type ReleaseQueue = unsafe extern "C" fn(ClQueue) -> ClInt;
type ReleaseContext = unsafe extern "C" fn(ClContext) -> ClInt;

struct Api {
    // Keep the library alive for as long as any function pointer can be used.
    _library: Library,
    get_platform_ids: GetPlatformIds,
    get_device_ids: GetDeviceIds,
    get_device_info: GetDeviceInfo,
    create_context: CreateContext,
    create_command_queue: CreateCommandQueue,
    create_program_with_source: CreateProgramWithSource,
    build_program: BuildProgram,
    get_program_build_info: GetProgramBuildInfo,
    create_kernel: CreateKernel,
    create_buffer: CreateBuffer,
    set_kernel_arg: SetKernelArg,
    enqueue_nd_range_kernel: EnqueueNdRangeKernel,
    enqueue_read_buffer: EnqueueReadBuffer,
    enqueue_write_buffer: EnqueueWriteBuffer,
    release_mem: ReleaseMem,
    release_kernel: ReleaseKernel,
    release_program: ReleaseProgram,
    release_queue: ReleaseQueue,
    release_context: ReleaseContext,
}

impl Api {
    unsafe fn load_symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T> {
        // SAFETY: OpenCL symbols have the ABI declared above and the library is
        // retained by `Api` for the lifetime of every copied function pointer.
        Ok(*unsafe { library.get::<T>(name) }?)
    }

    fn load() -> Result<Self> {
        #[cfg(target_os = "macos")]
        let names: &[&[u8]] = &[
            b"/System/Library/Frameworks/OpenCL.framework/OpenCL\0",
            b"/System/Library/Frameworks/OpenCL.framework/Versions/Current/OpenCL\0",
            b"libOpenCL.dylib\0",
        ];
        #[cfg(not(target_os = "macos"))]
        let names: &[&[u8]] = &[b"libOpenCL.so.1\0", b"libOpenCL.so\0", b"libOpenCL.so.0\0"];

        let mut error = None;
        let library = names.iter().find_map(|name| {
            // SAFETY: Loading a named system library is the purpose of this
            // optional path.  All symbols are checked immediately below.
            match unsafe { Library::new(std::str::from_utf8(name).unwrap().trim_end_matches('\0')) }
            {
                Ok(library) => Some(library),
                Err(e) => {
                    error = Some(e.to_string());
                    None
                }
            }
        });
        let Some(library) = library else {
            bail!(
                "OpenCL library unavailable{}",
                error.map_or(String::new(), |e| format!(": {e}"))
            );
        };
        // SAFETY: `library` is held by the returned Api; missing symbols fail
        // the optional initialization and are handled by the CPU fallback.
        unsafe {
            Ok(Self {
                get_platform_ids: Self::load_symbol(&library, b"clGetPlatformIDs\0")?,
                get_device_ids: Self::load_symbol(&library, b"clGetDeviceIDs\0")?,
                get_device_info: Self::load_symbol(&library, b"clGetDeviceInfo\0")?,
                create_context: Self::load_symbol(&library, b"clCreateContext\0")?,
                create_command_queue: Self::load_symbol(&library, b"clCreateCommandQueue\0")?,
                create_program_with_source: Self::load_symbol(
                    &library,
                    b"clCreateProgramWithSource\0",
                )?,
                build_program: Self::load_symbol(&library, b"clBuildProgram\0")?,
                get_program_build_info: Self::load_symbol(&library, b"clGetProgramBuildInfo\0")?,
                create_kernel: Self::load_symbol(&library, b"clCreateKernel\0")?,
                create_buffer: Self::load_symbol(&library, b"clCreateBuffer\0")?,
                set_kernel_arg: Self::load_symbol(&library, b"clSetKernelArg\0")?,
                enqueue_nd_range_kernel: Self::load_symbol(&library, b"clEnqueueNDRangeKernel\0")?,
                enqueue_read_buffer: Self::load_symbol(&library, b"clEnqueueReadBuffer\0")?,
                enqueue_write_buffer: Self::load_symbol(&library, b"clEnqueueWriteBuffer\0")?,
                release_mem: Self::load_symbol(&library, b"clReleaseMemObject\0")?,
                release_kernel: Self::load_symbol(&library, b"clReleaseKernel\0")?,
                release_program: Self::load_symbol(&library, b"clReleaseProgram\0")?,
                release_queue: Self::load_symbol(&library, b"clReleaseCommandQueue\0")?,
                release_context: Self::load_symbol(&library, b"clReleaseContext\0")?,
                _library: library,
            })
        }
    }
}

pub(super) struct Work<'a> {
    pub(super) samples: &'a Arc<Samples>,
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) field: &'a [f32],
    pub(super) nx: usize,
    pub(super) ny: usize,
    pub(super) mesh: bool,
    pub(super) scale: &'a crate::color::Scale,
    pub(super) canvas: [u8; 3],
    pub(super) missing: [u8; 3],
}

struct CachedMem {
    raw: ClMem,
    bytes: usize,
}

// 格子や投影を変更したときに同じアドレスが再利用されても、以前の
// 画素座標を参照しない。Weak は旧格子の配列を保持しない。
type SampleKey = std::sync::Weak<Samples>;

struct CachedSamples {
    key: SampleKey,
    a: CachedMem,
    b: CachedMem,
    x: CachedMem,
    y: CachedMem,
}

struct OpenCl {
    api: Api,
    context: ClContext,
    queue: ClQueue,
    program: ClProgram,
    kernel: ClKernel,
    name: String,
    field: Option<CachedMem>,
    samples: Option<CachedSamples>,
    cuts: Option<CachedMem>,
    colors: Option<CachedMem>,
    output: Option<CachedMem>,
    auto: AutoPolicy,
}

// OpenCL handles are process objects. Access to an OpenCl instance is always
// serialized by the Mutex in Runtime, and the initialization thread transfers
// ownership only after construction has completed.
unsafe impl Send for OpenCl {}
unsafe impl Sync for OpenCl {}

fn release_cached(api: &Api, memory: Option<&CachedMem>) {
    if let Some(memory) = memory {
        // SAFETY: each CachedMem owns one cl_mem returned by clCreateBuffer.
        unsafe { (api.release_mem)(memory.raw) };
    }
}

impl Drop for OpenCl {
    fn drop(&mut self) {
        // SAFETY: all handles were created by this Api and are released once.
        unsafe {
            release_cached(&self.api, self.field.as_ref());
            if let Some(samples) = &self.samples {
                release_cached(&self.api, Some(&samples.a));
                release_cached(&self.api, Some(&samples.b));
                release_cached(&self.api, Some(&samples.x));
                release_cached(&self.api, Some(&samples.y));
            }
            release_cached(&self.api, self.cuts.as_ref());
            release_cached(&self.api, self.colors.as_ref());
            release_cached(&self.api, self.output.as_ref());
            (self.api.release_kernel)(self.kernel);
            (self.api.release_program)(self.program);
            (self.api.release_queue)(self.queue);
            (self.api.release_context)(self.context);
        }
    }
}

enum Backend {
    OpenCl(Box<OpenCl>),
    #[cfg(target_os = "macos")]
    Metal(Box<metal::Metal>),
}

impl Backend {
    fn new() -> Result<Self> {
        #[cfg(target_os = "macos")]
        {
            match metal::Metal::new() {
                Ok(metal) => return Ok(Self::Metal(Box::new(metal))),
                Err(error) => diagnostic(&format!("Metal unavailable: {error:#}")),
            }
        }
        OpenCl::new().map(Box::new).map(Self::OpenCl)
    }

    fn name(&self) -> &str {
        match self {
            Self::OpenCl(gpu) => &gpu.name,
            #[cfg(target_os = "macos")]
            Self::Metal(gpu) => &gpu.name,
        }
    }

    fn supports(&self, work: &Work<'_>) -> bool {
        match self {
            Self::OpenCl(_) => {
                #[cfg(not(target_os = "macos"))]
                let _ = work;
                true
            }
            #[cfg(target_os = "macos")]
            Self::Metal(_) => work.mesh,
        }
    }

    fn auto_enabled(&self, work: &Work<'_>) -> bool {
        match self {
            Self::OpenCl(gpu) => gpu.auto.allows(work.samples),
            #[cfg(target_os = "macos")]
            Self::Metal(gpu) => gpu.auto.allows(work.samples),
        }
    }

    fn render(&mut self, output: &mut ImageSurface, work: &Work<'_>) -> Result<()> {
        match self {
            Self::OpenCl(gpu) => gpu.render(output, work),
            #[cfg(target_os = "macos")]
            Self::Metal(gpu) => gpu.render(output, work),
        }
    }

    fn calibrate_auto(&mut self) -> Result<bool> {
        let mut policy = AutoPolicy::disabled();
        for regular in [true, false] {
            let case = benchmark_case(regular);
            let work = case.work();
            let mut cpu_output =
                ImageSurface::create(cairo::Format::Rgb24, case.width as i32, case.height as i32)?;
            let mut gpu_output =
                ImageSurface::create(cairo::Format::Rgb24, case.width as i32, case.height as i32)?;
            // Exclude the first call: it includes device-side lazy setup and
            // cache allocation. The GUI never waits for this background probe.
            self.render(&mut gpu_output, &work)?;
            let mut cpu_times = Vec::with_capacity(3);
            let mut gpu_times = Vec::with_capacity(3);
            for _ in 0..3 {
                let start = Instant::now();
                cpu_render(&mut cpu_output, &case, &work)?;
                cpu_times.push(start.elapsed());
                let start = Instant::now();
                self.render(&mut gpu_output, &work)?;
                gpu_times.push(start.elapsed());
                ensure!(
                    same_surface(&mut cpu_output, &mut gpu_output)?,
                    "GPU/CPU mismatch during auto benchmark"
                );
            }
            let cpu_ms = median_ms(&cpu_times);
            let gpu_ms = median_ms(&gpu_times);
            let faster = gpu_ms < cpu_ms * 0.9;
            if regular {
                policy.regular = faster;
            } else {
                policy.curved = faster;
            }
            diagnostic(&format!(
                "{} auto probe: CPU {cpu_ms:.1} ms, GPU {gpu_ms:.1} ms, {}, {}",
                self.name(),
                if regular { "regular" } else { "curved mesh" },
                if faster { "enabled" } else { "CPU fallback" }
            ));
        }
        match self {
            Self::OpenCl(gpu) => gpu.auto = policy,
            #[cfg(target_os = "macos")]
            Self::Metal(gpu) => gpu.auto = policy,
        }
        Ok(policy.regular || policy.curved)
    }
}

unsafe impl Send for Backend {}
unsafe impl Sync for Backend {}

#[derive(Clone, Copy, Debug)]
struct AutoPolicy {
    regular: bool,
    curved: bool,
}

impl AutoPolicy {
    const fn disabled() -> Self {
        Self {
            regular: false,
            curved: false,
        }
    }

    fn allows(self, samples: &Samples) -> bool {
        match samples {
            Samples::Regular(_) => self.regular,
            Samples::Curved(_) => self.curved,
        }
    }
}

struct BenchmarkCase {
    frame: crate::view::Frame,
    samples: Arc<Samples>,
    scale: crate::color::Scale,
    width: usize,
    height: usize,
}

impl BenchmarkCase {
    fn work(&self) -> Work<'_> {
        Work {
            samples: &self.samples,
            width: self.width,
            height: self.height,
            field: &self.frame.layer(0).values,
            nx: self.frame.nx(),
            ny: self.frame.ny(),
            mesh: true,
            scale: &self.scale,
            canvas: [255, 255, 255],
            missing: [128, 128, 128],
        }
    }
}

fn benchmark_scale() -> crate::color::Scale {
    crate::color::Scale {
        palette: "gpu-benchmark".into(),
        levels: vec![-4., -2., -1., 0., 1., 2., 4.],
        colors: vec![
            [20, 40, 80],
            [30, 80, 130],
            [50, 120, 160],
            [100, 160, 90],
            [220, 180, 50],
            [210, 70, 40],
        ],
        ticks: vec![-4., -2., -1., 0., 1., 2., 4.],
        lines: vec![],
        cyclic: false,
        extend: [true, true],
        under: [2, 8, 20],
        over: [245, 20, 10],
    }
}

fn benchmark_case(regular: bool) -> BenchmarkCase {
    // 0.25-degree global input (1440x721) rendered to a typical 2200x1400
    // display rectangle. The same case is used for CPU and GPU timing.
    let (nx, ny, width, height) = (1440usize, 721usize, 2200usize, 1400usize);
    let field = Arc::new(
        (0..nx * ny)
            .map(|k| {
                let x = (k % nx) as f32 / nx as f32;
                let y = (k / nx) as f32 / ny as f32;
                (x * 6.0 - y * 4.0).sin()
            })
            .collect::<Vec<_>>(),
    );
    let mut frame = crate::view::Frame::default();
    frame.view.mode = crate::view::Mode::Mesh;
    frame.dims[0].values = (0..nx).map(|i| i as f64).collect();
    frame.dims[1].values = (0..ny).map(|j| j as f64).collect();
    frame.layers.push(crate::view::Layer {
        var: 0,
        values: Arc::clone(&field),
        ..crate::view::Layer::default()
    });
    let index = |v: usize, n: usize, span: usize| -> Location {
        let position = (v as f64 + 0.5) * n as f64 / span as f64;
        let index = (position.floor() as usize).min(n - 1);
        Location {
            index: index as u32,
            fraction: 0.,
        }
    };
    let samples = if regular {
        let cols = (0..width).map(|i| index(i, nx, width)).collect();
        let rows = (0..height).map(|j| index(j, ny, height)).collect();
        Samples::Regular(super::regular::Grid::new(cols, rows, &frame))
    } else {
        let mut locations = Vec::with_capacity(width * height);
        for j in 0..height {
            for i in 0..width {
                locations.push([index(i, nx, width), index(j, ny, height)]);
            }
        }
        Samples::Curved(locations)
    };
    BenchmarkCase {
        frame,
        samples: Arc::new(samples),
        scale: benchmark_scale(),
        width,
        height,
    }
}

fn cpu_render(output: &mut ImageSurface, case: &BenchmarkCase, work: &Work<'_>) -> Result<()> {
    match &*case.samples {
        Samples::Regular(grid) => grid.draw(
            output,
            [0., 0., case.width as f64, case.height as f64],
            &[],
            &case.frame,
            &case.scale,
            crate::theme::theme(false),
        ),
        Samples::Curved(locations) => {
            let bands = Bands::new(work.scale);
            let field = work.field;
            let nx = work.nx;
            let width = work.width;
            let mut bytes = output.data()?;
            bytes
                .as_chunks_mut::<4>()
                .0
                .par_chunks_mut(width)
                .enumerate()
                .for_each(|(j, row)| {
                    let mut band = Band::default();
                    for (i, pixel) in row.iter_mut().enumerate() {
                        let [a, b] = locations[j * width + i];
                        if a.index == u32::MAX || b.index == u32::MAX {
                            *pixel = super::pixel([255, 255, 255]);
                            continue;
                        }
                        let value = field[b.index as usize * nx + a.index as usize] as f64;
                        if !value.is_finite() {
                            *pixel = super::pixel([128, 128, 128]);
                        } else {
                            if !band.includes(value) {
                                band.set(&bands, value);
                            }
                            *pixel = band.color;
                        }
                    }
                });
            Ok(())
        }
    }
}

fn median_ms(times: &[Duration]) -> f64 {
    let mut values: Vec<_> = times.iter().map(Duration::as_secs_f64).collect();
    values.sort_by(f64::total_cmp);
    values[values.len() / 2] * 1e3
}

fn same_surface(a: &mut ImageSurface, b: &mut ImageSurface) -> Result<bool> {
    let a = a.data()?;
    let b = b.data()?;
    let a: &[u8] = &a;
    let b: &[u8] = &b;
    Ok(a == b)
}

fn check(code: ClInt, operation: &str) -> Result<()> {
    ensure!(
        code == CL_SUCCESS,
        "{operation} failed with OpenCL error {code}"
    );
    Ok(())
}

fn device_name(api: &Api, device: ClDevice) -> String {
    let mut size = 0;
    // SAFETY: the queried size is written by OpenCL.
    if unsafe { (api.get_device_info)(device, CL_DEVICE_NAME, 0, null_mut(), &mut size) }
        != CL_SUCCESS
        || size == 0
    {
        return "OpenCL GPU".into();
    }
    let mut bytes = vec![0; size];
    // SAFETY: `bytes` has exactly the size returned above.
    if unsafe {
        (api.get_device_info)(
            device,
            CL_DEVICE_NAME,
            bytes.len(),
            bytes.as_mut_ptr().cast(),
            null_mut(),
        )
    } != CL_SUCCESS
    {
        return "OpenCL GPU".into();
    }
    CStr::from_bytes_until_nul(&bytes).map_or_else(
        |_| "OpenCL GPU".into(),
        |s| s.to_string_lossy().into_owned(),
    )
}

impl OpenCl {
    fn new() -> Result<Self> {
        let api = Api::load()?;
        let mut platform_count = 0;
        // SAFETY: output pointers are valid and no platform array is requested.
        check(
            unsafe { (api.get_platform_ids)(0, null_mut(), &mut platform_count) },
            "clGetPlatformIDs",
        )?;
        ensure!(platform_count > 0, "OpenCL has no platform");
        let mut platforms = vec![null_mut(); platform_count as usize];
        // SAFETY: `platforms` has the count requested above.
        check(
            unsafe { (api.get_platform_ids)(platform_count, platforms.as_mut_ptr(), null_mut()) },
            "clGetPlatformIDs",
        )?;

        let mut selected = None;
        for platform in platforms {
            let mut count = 0;
            // CL_DEVICE_NOT_FOUND is normal for a platform without a GPU.
            // SAFETY: output pointers are valid and no device array is requested.
            let code = unsafe {
                (api.get_device_ids)(platform, CL_DEVICE_TYPE_GPU, 0, null_mut(), &mut count)
            };
            if code == CL_DEVICE_NOT_FOUND || count == 0 {
                continue;
            }
            check(code, "clGetDeviceIDs")?;
            let mut devices = vec![null_mut(); count as usize];
            // SAFETY: `devices` has the count returned above.
            check(
                unsafe {
                    (api.get_device_ids)(
                        platform,
                        CL_DEVICE_TYPE_GPU,
                        count,
                        devices.as_mut_ptr(),
                        null_mut(),
                    )
                },
                "clGetDeviceIDs",
            )?;
            selected = devices.into_iter().next();
            if selected.is_some() {
                break;
            }
        }
        let Some(device) = selected else {
            bail!("OpenCL has no GPU device");
        };

        let mut error = CL_SUCCESS;
        // SAFETY: one valid device is supplied; no context callback is needed.
        let context =
            unsafe { (api.create_context)(null(), 1, &device, None, null_mut(), &mut error) };
        check(error, "clCreateContext")?;
        ensure!(
            !context.is_null(),
            "clCreateContext returned a null context"
        );
        // SAFETY: context and device are valid.
        let queue = unsafe { (api.create_command_queue)(context, device, 0, &mut error) };
        if let Err(e) = check(error, "clCreateCommandQueue") {
            // SAFETY: context was created above and has no other owner.
            unsafe { (api.release_context)(context) };
            return Err(e);
        }
        ensure!(
            !queue.is_null(),
            "clCreateCommandQueue returned a null queue"
        );

        let source = KERNEL.as_ptr().cast::<c_char>();
        let length = KERNEL.len();
        // SAFETY: source and length describe the static kernel string.
        let program =
            unsafe { (api.create_program_with_source)(context, 1, &source, &length, &mut error) };
        if let Err(e) = check(error, "clCreateProgramWithSource") {
            // SAFETY: queue/context were successfully created above.
            unsafe {
                (api.release_queue)(queue);
                (api.release_context)(context);
            }
            return Err(e);
        }
        ensure!(
            !program.is_null(),
            "clCreateProgramWithSource returned a null program"
        );
        // SAFETY: the program and device are valid; no callback is needed.
        let build = unsafe { (api.build_program)(program, 1, &device, null(), None, null_mut()) };
        if let Err(e) = check(build, "clBuildProgram") {
            let log = build_log(&api, program, device);
            // SAFETY: release the program and objects created above.
            unsafe {
                (api.release_program)(program);
                (api.release_queue)(queue);
                (api.release_context)(context);
            }
            if log.is_empty() {
                return Err(e);
            }
            bail!("{e}; kernel log: {log}");
        }
        let mut kernel_error = CL_SUCCESS;
        // SAFETY: the static kernel name is NUL terminated.
        let kernel = unsafe { (api.create_kernel)(program, c"raster".as_ptr(), &mut kernel_error) };
        if let Err(e) = check(kernel_error, "clCreateKernel") {
            // SAFETY: release all objects created above.
            unsafe {
                (api.release_program)(program);
                (api.release_queue)(queue);
                (api.release_context)(context);
            }
            return Err(e);
        }
        ensure!(!kernel.is_null(), "clCreateKernel returned a null kernel");
        let name = device_name(&api, device);
        Ok(Self {
            api,
            context,
            queue,
            program,
            kernel,
            name,
            field: None,
            samples: None,
            cuts: None,
            colors: None,
            output: None,
            auto: AutoPolicy::disabled(),
        })
    }

    fn buffer<T>(&self, flags: ClUlong, values: &[T]) -> Result<CachedMem> {
        create_mem(&self.api, self.context, flags, as_bytes(values))
    }

    unsafe fn arg<T>(&self, index: ClUint, value: &T) -> Result<()> {
        // SAFETY: the value pointer and exact size are valid for this kernel
        // argument; the kernel is serialized by Runtime's Mutex.
        check(
            unsafe {
                (self.api.set_kernel_arg)(
                    self.kernel,
                    index,
                    std::mem::size_of::<T>(),
                    (value as *const T).cast(),
                )
            },
            "clSetKernelArg",
        )
    }

    fn ensure_samples(&mut self, work: &Work<'_>) -> Result<()> {
        let key = Arc::downgrade(work.samples);
        if self
            .samples
            .as_ref()
            .is_some_and(|samples| samples.key.ptr_eq(&key))
        {
            return Ok(());
        }
        let (a, b, x, y) = match &**work.samples {
            Samples::Curved(locations) => {
                ensure!(
                    locations.len() == work.width * work.height,
                    "curved sample count does not match raster"
                );
                let mut a = Vec::with_capacity(locations.len());
                let mut b = Vec::with_capacity(locations.len());
                let mut x = Vec::with_capacity(locations.len());
                let mut y = Vec::with_capacity(locations.len());
                for &[la, lb] in locations {
                    a.push(la.index);
                    b.push(lb.index);
                    x.push(f64::from(la.fraction));
                    y.push(f64::from(lb.fraction));
                }
                (a, b, x, y)
            }
            Samples::Regular(grid) => {
                ensure!(
                    grid.cols.len() == work.width && grid.rows.len() == work.height,
                    "regular sample count does not match raster"
                );
                let mut a = Vec::with_capacity(work.width);
                let mut x = Vec::with_capacity(work.width);
                for col in &grid.cols {
                    a.push(col.index);
                    x.push(f64::from(col.fraction));
                }
                let mut b = Vec::with_capacity(work.height);
                let mut y = Vec::with_capacity(work.height);
                for row in &grid.rows {
                    b.push(row.index);
                    y.push(f64::from(row.fraction));
                }
                (a, b, x, y)
            }
        };
        let cached = CachedSamples {
            key,
            a: self.buffer(CL_MEM_READ_ONLY, &a)?,
            b: self.buffer(CL_MEM_READ_ONLY, &b)?,
            x: self.buffer(CL_MEM_READ_ONLY, &x)?,
            y: self.buffer(CL_MEM_READ_ONLY, &y)?,
        };
        if let Some(old) = self.samples.take() {
            release_cached(&self.api, Some(&old.a));
            release_cached(&self.api, Some(&old.b));
            release_cached(&self.api, Some(&old.x));
            release_cached(&self.api, Some(&old.y));
        }
        self.samples = Some(cached);
        Ok(())
    }

    fn render(&mut self, output: &mut ImageSurface, work: &Work<'_>) -> Result<()> {
        let n = work
            .width
            .checked_mul(work.height)
            .ok_or_else(|| anyhow::anyhow!("raster is too large"))?;
        ensure!(
            work.field.len() >= work.nx.saturating_mul(work.ny),
            "raster field has too few values"
        );
        self.ensure_samples(work)?;
        let (a, b, x, y, regular) = {
            let samples = self.samples.as_ref().unwrap();
            (
                samples.a.raw,
                samples.b.raw,
                samples.x.raw,
                samples.y.raw,
                u32::from(matches!(**work.samples, Samples::Regular(_))),
            )
        };
        let bands = Bands::new(work.scale);
        let cuts = bands.cuts;
        let colors: Vec<u32> = bands
            .colors
            .iter()
            .map(|&bytes| u32::from_ne_bytes(bytes))
            .collect();
        // 値と配色は同じバッファ上で変更される。確保済みの容量だけを再利用する。
        for (dst, data) in [
            (&mut self.field, as_bytes(work.field)),
            (&mut self.cuts, as_bytes(&cuts)),
            (&mut self.colors, as_bytes(&colors)),
        ] {
            upload(&self.api, self.context, self.queue, dst, data)?;
        }
        ensure_output(
            &self.api,
            self.context,
            &mut self.output,
            n * std::mem::size_of::<u32>(),
        )?;
        let output_mem = self.output.as_ref().unwrap().raw;
        let field_mem = self.field.as_ref().unwrap().raw;
        let cuts_mem = self.cuts.as_ref().unwrap().raw;
        let colors_mem = self.colors.as_ref().unwrap().raw;
        for (index, mem) in [field_mem, a, b, x, y, cuts_mem, colors_mem, output_mem]
            .into_iter()
            .enumerate()
        {
            // SAFETY: each argument points to a live OpenCL memory handle.
            unsafe { self.arg(index as ClUint, &mem)? };
        }
        let nx32 = u32::try_from(work.nx)?;
        let ncuts = u32::try_from(cuts.len())?;
        let ncolors = u32::try_from(colors.len())?;
        let mesh32 = u32::from(work.mesh);
        let canvas32 = u32::from_ne_bytes(pixel(work.canvas));
        let missing32 = u32::from_ne_bytes(pixel(work.missing));
        let width32 = u32::try_from(work.width)?;
        // SAFETY: scalar values are copied into matching kernel arguments.
        unsafe {
            self.arg(8, &nx32)?;
            self.arg(9, &ncuts)?;
            self.arg(10, &ncolors)?;
            self.arg(11, &mesh32)?;
            self.arg(12, &canvas32)?;
            self.arg(13, &missing32)?;
            self.arg(14, &width32)?;
            self.arg(15, &regular)?;
        }
        let global = [n];
        check(
            unsafe {
                (self.api.enqueue_nd_range_kernel)(
                    self.queue,
                    self.kernel,
                    1,
                    null(),
                    global.as_ptr(),
                    null(),
                    0,
                    null(),
                    null_mut(),
                )
            },
            "clEnqueueNdRangeKernel",
        )?;
        ensure!(
            output.stride() as usize == work.width * 4 && output.height() as usize >= work.height,
            "invalid GPU output stride or height"
        );
        let mut bytes = output.data()?;
        // CL_TRUE は読み出し完了まで待つので、借用中の画像へ直接書き込める。
        check(
            unsafe {
                (self.api.enqueue_read_buffer)(
                    self.queue,
                    output_mem,
                    CL_TRUE,
                    0,
                    n * std::mem::size_of::<u32>(),
                    bytes.as_mut_ptr().cast(),
                    0,
                    null(),
                    null_mut(),
                )
            },
            "clEnqueueReadBuffer",
        )?;
        Ok(())
    }
}

fn as_bytes<T>(values: &[T]) -> &[u8] {
    // SAFETY: a byte slice may view any initialized Rust value and retains the
    // source lifetime. The callers use it only for synchronous OpenCL copies.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), std::mem::size_of_val(values)) }
}

fn create_mem(api: &Api, context: ClContext, flags: ClUlong, data: &[u8]) -> Result<CachedMem> {
    ensure!(!data.is_empty(), "GPU buffer cannot be empty");
    let mut error = CL_SUCCESS;
    // SAFETY: `data` remains alive until the synchronous constructor copy ends.
    let raw = unsafe {
        (api.create_buffer)(
            context,
            flags | CL_MEM_COPY_HOST_PTR,
            data.len(),
            data.as_ptr().cast_mut().cast(),
            &mut error,
        )
    };
    check(error, "clCreateBuffer")?;
    ensure!(!raw.is_null(), "clCreateBuffer returned a null buffer");
    Ok(CachedMem {
        raw,
        bytes: data.len(),
    })
}

fn write_mem(api: &Api, queue: ClQueue, memory: &CachedMem, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= memory.bytes, "GPU buffer is too small");
    // SAFETY: the buffer and source bytes are live; a blocking write completes
    // before the source slice can be changed or dropped.
    check(
        unsafe {
            (api.enqueue_write_buffer)(
                queue,
                memory.raw,
                CL_TRUE,
                0,
                data.len(),
                data.as_ptr().cast(),
                0,
                null(),
                null_mut(),
            )
        },
        "clEnqueueWriteBuffer",
    )
}

fn upload(
    api: &Api,
    context: ClContext,
    queue: ClQueue,
    slot: &mut Option<CachedMem>,
    data: &[u8],
) -> Result<()> {
    if let Some(memory) = slot.as_ref()
        && memory.bytes >= data.len()
    {
        return write_mem(api, queue, memory, data);
    }
    release_cached(api, slot.take().as_ref());
    *slot = Some(create_mem(api, context, CL_MEM_READ_ONLY, data)?);
    Ok(())
}

fn ensure_output(
    api: &Api,
    context: ClContext,
    slot: &mut Option<CachedMem>,
    bytes: usize,
) -> Result<()> {
    if slot.as_ref().is_some_and(|memory| memory.bytes >= bytes) {
        return Ok(());
    }
    if let Some(old) = slot.take() {
        release_cached(api, Some(&old));
    }
    // The output is written by the kernel; no host initialization is needed.
    let mut error = CL_SUCCESS;
    let raw =
        unsafe { (api.create_buffer)(context, CL_MEM_WRITE_ONLY, bytes, null_mut(), &mut error) };
    check(error, "clCreateBuffer")?;
    ensure!(
        !raw.is_null(),
        "clCreateBuffer returned a null output buffer"
    );
    *slot = Some(CachedMem { raw, bytes });
    Ok(())
}

fn build_log(api: &Api, program: ClProgram, device: ClDevice) -> String {
    let mut size = 0;
    // SAFETY: output size is written by OpenCL.
    if unsafe {
        (api.get_program_build_info)(
            program,
            device,
            CL_PROGRAM_BUILD_LOG,
            0,
            null_mut(),
            &mut size,
        )
    } != CL_SUCCESS
        || size == 0
    {
        return String::new();
    }
    let mut bytes = vec![0; size];
    // SAFETY: `bytes` has the size returned above.
    if unsafe {
        (api.get_program_build_info)(
            program,
            device,
            CL_PROGRAM_BUILD_LOG,
            bytes.len(),
            bytes.as_mut_ptr().cast(),
            null_mut(),
        )
    } != CL_SUCCESS
    {
        return String::new();
    }
    String::from_utf8_lossy(&bytes)
        .trim_end_matches('\0')
        .trim()
        .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setting {
    Off,
    Auto,
    On,
}

fn setting_value(value: Option<&str>) -> Setting {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("off") | Some("0") | Some("false") => Setting::Off,
        Some("on") | Some("1") | Some("true") => Setting::On,
        Some("") | None | Some("auto") => Setting::Auto,
        _ => Setting::Auto,
    }
}

fn setting() -> Setting {
    let value = std::env::var("VILOKA_GPU").ok();
    let parsed = setting_value(value.as_deref());
    if value.is_some_and(|v| {
        !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "off" | "0" | "false" | "on" | "1" | "true" | "auto"
        )
    }) {
        diagnostic("VILOKA_GPU must be off, auto, or on; using auto");
    }
    parsed
}

fn diagnostic(message: &str) {
    let enabled = std::env::var("VILOKA_GPU_DIAGNOSTICS")
        .ok()
        .is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        });
    if enabled {
        eprintln!("vl: gpu: {message}");
    }
}

enum State {
    Idle,
    Pending,
    Ready(Arc<Mutex<Backend>>),
    Failed,
}

struct Runtime {
    state: Mutex<State>,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| Runtime {
        state: Mutex::new(State::Idle),
    })
}

fn ready() -> Option<Arc<Mutex<Backend>>> {
    let shared = runtime();
    let mut state = shared.state.lock().ok()?;
    match &*state {
        State::Idle => {
            *state = State::Pending;
            diagnostic("starting asynchronous GPU warm-up");
            thread::spawn(|| {
                let result = Backend::new().and_then(|mut gpu| {
                    if setting() == Setting::Auto && !gpu.calibrate_auto()? {
                        // どちらの形状でも優位でない場合、試験用の GPU メモリも解放。
                        bail!("CPU selected for both raster shapes");
                    }
                    Ok(gpu)
                });
                let Ok(mut state) = runtime().state.lock() else {
                    return;
                };
                match result {
                    Ok(gpu) => {
                        diagnostic(&format!("ready on {}", gpu.name()));
                        *state = State::Ready(Arc::new(Mutex::new(gpu)));
                    }
                    Err(error) => {
                        diagnostic(&format!("disabled: {error:#}"));
                        *state = State::Failed;
                    }
                }
            });
            None
        }
        State::Pending | State::Failed => None,
        State::Ready(gpu) => Some(Arc::clone(gpu)),
    }
}

fn disable() {
    if let Ok(mut state) = runtime().state.lock() {
        *state = State::Failed;
    }
}

/// Whether this frame is worth considering for asynchronous GPU rendering.
pub(super) fn eligible(width: usize, height: usize) -> bool {
    let Some(pixels) = width.checked_mul(height) else {
        return false;
    };
    let threshold = match setting() {
        Setting::Off => return false,
        Setting::Auto => 512 * 512,
        Setting::On => 128 * 1024,
    };
    pixels >= threshold
}

/// GPU が使えるときだけ出力用メモリを確保する。初回は判定を待たない。
pub(super) fn paint(work: &Work<'_>) -> Result<Option<ImageSurface>> {
    if (cfg!(target_os = "macos") && !work.mesh)
        || work.scale.cyclic
        || work.scale.colors.is_empty()
        || !eligible(work.width, work.height)
    {
        return Ok(None);
    }
    let Some(gpu) = ready() else {
        return Ok(None);
    };
    let Ok(mut gpu) = gpu.lock() else {
        diagnostic("GPU mutex was poisoned; using CPU");
        disable();
        return Ok(None);
    };
    if !gpu.supports(work) || (setting() == Setting::Auto && !gpu.auto_enabled(work)) {
        return Ok(None);
    }
    let mut output = super::pool::screen_image(work.width as u32, work.height as u32)?;
    match gpu.render(&mut output, work) {
        Ok(()) => Ok(Some(output)),
        Err(error) => {
            diagnostic(&format!(
                "frame failed, disabling GPU and using CPU: {error:#}"
            ));
            disable();
            Ok(None)
        }
    }
}

// The kernel deliberately mirrors contour::Cell::value.  It uses fp64 so that
// comparisons at lower/upper cuts have the same f32-to-f64 conversion as Rust.
const KERNEL: &str = r#"
#pragma OPENCL EXTENSION cl_khr_fp64 : enable

inline double cell_value(double v0, double v1, double v2, double v3,
                         double x, double y) {
    double m = ((v0 + v2) + (v1 + v3)) * 0.25;
    if (x >= y) {
        if (x + y <= 1.0)
            return v0 + (x - y) * (v1 - v0) + 2.0 * y * (m - v0);
        return v1 + (x + y - 1.0) * (v2 - v1) + 2.0 * (1.0 - x) * (m - v1);
    }
    if (x + y >= 1.0)
        return v2 + (y - x) * (v3 - v2) + 2.0 * (1.0 - y) * (m - v2);
    return v3 + (1.0 - x - y) * (v0 - v3) + 2.0 * x * (m - v3);
}

inline double interpolate(float q0, float q1, float q2, float q3,
                          double x, double y) {
    double v0 = (double)q0, v1 = (double)q1, v2 = (double)q2, v3 = (double)q3;
    int missing = -1;
    if (isnan(v0) || isinf(v0)) missing = 0;
    if (isnan(v1) || isinf(v1)) { if (missing >= 0) return NAN; missing = 1; }
    if (isnan(v2) || isinf(v2)) { if (missing >= 0) return NAN; missing = 2; }
    if (isnan(v3) || isinf(v3)) { if (missing >= 0) return NAN; missing = 3; }
    if (missing < 0) return cell_value(v0, v1, v2, v3, x, y);
    int opposite = (missing + 2) & 3;
    double dx = (opposite == 1 || opposite == 2) ? (1.0 - x) : x;
    double dy = opposite >= 2 ? (1.0 - y) : y;
    if (dx + dy > 1.0) return NAN;
    double p = opposite == 0 ? v0 : (opposite == 1 ? v1 : (opposite == 2 ? v2 : v3));
    double px = opposite ^ 1;
    double py = opposite ^ 3;
    double vx = px == 0 ? v0 : (px == 1 ? v1 : (px == 2 ? v2 : v3));
    double vy = py == 0 ? v0 : (py == 1 ? v1 : (py == 2 ? v2 : v3));
    return p + dx * (vx - p) + dy * (vy - p);
}

__kernel void raster(__global const float *field,
                     __global const uint *a,
                     __global const uint *b,
                     __global const double *x,
                     __global const double *y,
                     __global const double *cuts,
                     __global const uint *colors,
                     __global uint *out,
                     uint nx,
                     uint ncuts,
                     uint ncolors,
                     uint mesh,
                     uint canvas,
                     uint missing_color,
                     uint width,
                     uint regular) {
    uint k = get_global_id(0);
    uint col = regular ? k % width : k;
    uint row = regular ? k / width : k;
    uint ia = a[col], ib = b[row];
    if (ia == 0xffffffffu || ib == 0xffffffffu) {
        out[k] = canvas;
        return;
    }
    double value;
    if (mesh) {
        value = (double)field[(size_t)ib * nx + ia];
    } else {
        uint ii = ia + 1;
        if (ii == nx) ii = 0;
        uint jj = ib + 1;
        float q0 = field[(size_t)ib * nx + ia];
        float q1 = field[(size_t)ib * nx + ii];
        float q2 = field[(size_t)jj * nx + ii];
        float q3 = field[(size_t)jj * nx + ia];
        value = interpolate(q0, q1, q2, q3,
                            regular ? x[col] : x[k], regular ? y[row] : y[k]);
    }
    if (isnan(value) || isinf(value)) {
        out[k] = missing_color;
        return;
    }
    uint index = 0;
    while (index < ncuts && cuts[index] <= value) ++index;
    if (index >= ncolors) index = ncolors - 1;
    out[k] = colors[index];
}
"#;

#[cfg(test)]
mod tests {
    use super::super::{Frame, Location, regular};
    use super::*;
    use crate::contour;
    use crate::view::Layer;
    use anyhow::Result;
    use cairo::Format;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn gpu_setting_accepts_only_documented_values() {
        assert_eq!(setting_value(None), Setting::Auto);
        assert_eq!(setting_value(Some("auto")), Setting::Auto);
        assert_eq!(setting_value(Some("OFF")), Setting::Off);
        assert_eq!(setting_value(Some("1")), Setting::On);
        assert_eq!(setting_value(Some("unexpected")), Setting::Auto);
    }

    #[test]
    fn gpu_threshold_waits_for_large_rasters() {
        assert!(!eligible(512, 511));
        assert!(eligible(512, 512) || matches!(setting(), Setting::Off));
    }

    #[test]
    fn kernel_has_the_same_boundary_contract_as_bands() {
        assert!(KERNEL.contains("cuts[index] <= value"));
        assert!(KERNEL.contains("isnan(value) || isinf(value)"));
        assert!(KERNEL.contains("dx + dy > 1.0"));
    }

    /// Opt-in hardware test.  It is intentionally
    /// skipped in ordinary offline CI where no GPU is expected.
    #[test]
    fn gpu_matches_cpu_for_missing_and_scale_boundaries() -> Result<()> {
        if std::env::var_os("VILOKA_GPU_SELFTEST").is_none_or(|value| value.is_empty()) {
            return Ok(());
        }
        let Ok(mut gpu) = Backend::new() else {
            eprintln!("Metal/OpenCL GPU unavailable; self-test skipped");
            return Ok(());
        };
        let mut scale = crate::color::Scale {
            palette: "test".into(),
            levels: vec![0., 1., 2.],
            colors: vec![[10, 20, 30], [40, 50, 60]],
            ticks: vec![0., 1., 2.],
            lines: vec![],
            cyclic: false,
            extend: [true, true],
            under: [1, 2, 3],
            over: [250, 251, 252],
        };
        let nx = 3;
        let ny = 3;
        let mut field = vec![-1., 1., 3., 0.5, f32::NAN, 1.5, 0.75, 1.25, 2.];
        let samples = Samples::Curved(
            (0..24)
                .map(|k| match k % 8 {
                    0 => [Location::OUT; 2],
                    1 => [
                        Location {
                            index: 0,
                            fraction: 0.,
                        },
                        Location {
                            index: 0,
                            fraction: 0.,
                        },
                    ],
                    2 => [
                        Location {
                            index: 0,
                            fraction: 0.25,
                        },
                        Location {
                            index: 0,
                            fraction: 0.75,
                        },
                    ],
                    3 => [
                        Location {
                            index: 1,
                            fraction: 0.5,
                        },
                        Location {
                            index: 1,
                            fraction: 0.5,
                        },
                    ],
                    4 => [
                        Location {
                            index: 1,
                            fraction: 0.1,
                        },
                        Location {
                            index: 1,
                            fraction: 0.1,
                        },
                    ],
                    5 => [
                        Location {
                            index: 2,
                            fraction: 0.9,
                        },
                        Location {
                            index: 2,
                            fraction: 0.9,
                        },
                    ],
                    6 => [
                        Location {
                            index: 1,
                            fraction: 0.2,
                        },
                        Location {
                            index: 0,
                            fraction: 0.2,
                        },
                    ],
                    _ => [
                        Location {
                            index: 2,
                            fraction: 0.8,
                        },
                        Location {
                            index: 0,
                            fraction: 0.8,
                        },
                    ],
                })
                .collect(),
        );
        let samples = Arc::new(samples);
        // 同じ領域を上書きした別の時刻と、配色だけを変更した再描画を比較。
        for step in 0..4 {
            match step {
                1 => field[0] = 0.75,
                2 => scale.colors[0] = [99, 88, 77],
                3 => scale.levels[1] = 0.5,
                _ => {}
            }
            let mesh = true;
            let mut output = ImageSurface::create(Format::Rgb24, 6, 4)?;
            let work = Work {
                samples: &samples,
                width: 6,
                height: 4,
                field: &field,
                nx,
                ny,
                mesh,
                scale: &scale,
                canvas: [91, 92, 93],
                missing: [201, 202, 203],
            };
            gpu.render(&mut output, &work)?;
            let pixels = output.take_data()?;
            let Samples::Curved(locations) = &*samples else {
                unreachable!()
            };
            for (k, &[a, b]) in locations.iter().enumerate() {
                let color = if a.index == OUT || b.index == OUT {
                    [91, 92, 93]
                } else {
                    let (i, j) = (a.index as usize, b.index as usize);
                    let value = if mesh {
                        f64::from(field[j * nx + i])
                    } else {
                        let ii = a.neighbor(nx);
                        let jj = b.neighbor(ny);
                        contour::interpolate(
                            [
                                field[j * nx + i],
                                field[j * nx + ii],
                                field[jj * nx + ii],
                                field[jj * nx + i],
                            ],
                            f64::from(a.fraction),
                            f64::from(b.fraction),
                            false,
                        )
                    };
                    if value.is_finite() {
                        scale.color(value)
                    } else {
                        [201, 202, 203]
                    }
                };
                let offset = k * 4;
                assert_eq!(
                    &pixels[offset..offset + 4],
                    &pixel(color),
                    "GPU/CPU mismatch at pixel {k}, mesh={mesh}"
                );
            }
        }
        Ok(())
    }

    /// Opt-in representative display-sized plate-carrée check.  It compares
    /// the complete Cairo image with the regular CPU painter and prints the
    /// end-to-end render times; ordinary tests never allocate this 2200x1400
    /// surface.
    #[test]
    fn gpu_large_plate_carree_matches_cpu() -> Result<()> {
        if std::env::var_os("VILOKA_GPU_SELFTEST_LARGE").is_none_or(|value| value.is_empty()) {
            return Ok(());
        }
        let Ok(mut gpu) = Backend::new() else {
            eprintln!("Metal/OpenCL GPU unavailable; large self-test skipped");
            return Ok(());
        };
        let width = 2200usize;
        let height = 1400usize;
        let field = Arc::new(vec![-1., 0.25, 1.5, 3.]);
        let mut frame = Frame::default();
        frame.view.mode = crate::view::Mode::Mesh;
        frame.dims[0].values = vec![0., 1.];
        frame.dims[1].values = vec![0., 1.];
        frame.layers.push(Layer {
            var: 0,
            values: Arc::clone(&field),
            ..Layer::default()
        });
        let cols = (0..width)
            .map(|i| Location {
                index: u32::from(i >= width / 2),
                fraction: 0.,
            })
            .collect();
        let rows = (0..height)
            .map(|j| Location {
                index: u32::from(j >= height / 2),
                fraction: 0.,
            })
            .collect();
        let samples = Arc::new(Samples::Regular(regular::Grid::new(cols, rows, &frame)));
        let scale = crate::color::Scale {
            palette: "test".into(),
            levels: vec![0., 1., 2.],
            colors: vec![[10, 20, 30], [40, 50, 60]],
            ticks: vec![0., 1., 2.],
            lines: vec![],
            cyclic: false,
            extend: [true, true],
            under: [1, 2, 3],
            over: [250, 251, 252],
        };
        let theme = crate::theme::theme(false);
        let mut cpu = ImageSurface::create(Format::Rgb24, width as i32, height as i32)?;
        let cpu_start = Instant::now();
        let Samples::Regular(grid) = &*samples else {
            unreachable!()
        };
        grid.draw(
            &mut cpu,
            [0., 0., width as f64, height as f64],
            &[],
            &frame,
            &scale,
            theme,
        )?;
        let cpu_elapsed = cpu_start.elapsed();
        let mut accelerated = ImageSurface::create(Format::Rgb24, width as i32, height as i32)?;
        let work = Work {
            samples: &samples,
            width,
            height,
            field: &field,
            nx: 2,
            ny: 2,
            mesh: true,
            scale: &scale,
            canvas: theme.canvas,
            missing: theme.missing,
        };
        let gpu_start = Instant::now();
        gpu.render(&mut accelerated, &work)?;
        let gpu_elapsed = gpu_start.elapsed();
        let cpu_pixels = cpu.take_data()?;
        let gpu_pixels = accelerated.take_data()?;
        assert_eq!(
            &*gpu_pixels, &*cpu_pixels,
            "GPU/CPU mismatch in large plate-carrée raster"
        );
        eprintln!(
            "vl: gpu large self-test {width}x{height}: CPU {:.1} ms, {} {:.1} ms, speedup {:.2}x",
            cpu_elapsed.as_secs_f64() * 1e3,
            gpu.name(),
            gpu_elapsed.as_secs_f64() * 1e3,
            cpu_elapsed.as_secs_f64() / gpu_elapsed.as_secs_f64()
        );
        Ok(())
    }

    /// Release QA opt-in for the asynchronous auto decision. The first GPU
    /// render is cold and excluded; three warm renders are pixel-checked and
    /// timed against the same regular/curved CPU painter.
    #[test]
    fn gpu_auto_benchmark_warm_matches_cpu() -> Result<()> {
        if std::env::var_os("VILOKA_GPU_AUTO_BENCHMARK").is_none_or(|value| value.is_empty()) {
            return Ok(());
        }
        let Ok(mut gpu) = Backend::new() else {
            eprintln!("Metal/OpenCL GPU unavailable; auto benchmark skipped");
            return Ok(());
        };
        gpu.calibrate_auto()?;
        Ok(())
    }
}
