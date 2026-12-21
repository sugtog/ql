//! Minimal Metal compute backend for Apple GPUs.
//!
//! The project already depends on `objc2` for the window compositor.  Metal is
//! kept optional here: the framework is loaded at run time and all Objective-C
//! objects are opaque `AnyObject`s, so Linux builds do not acquire a graphics
//! dependency.  Mesh values are f32 samples, therefore the kernel uses f32 and
//! the host supplies the first representable f32 at every CPU color boundary.

use super::{Bands, Work, pixel};
use crate::color;
use anyhow::{Result, ensure};
use cairo::ImageSurface;
use libloading::Library;
use objc2::{
    encode::{Encode, Encoding},
    msg_send,
    rc::Retained,
    runtime::AnyObject,
};
use objc2_foundation::NSString;
use std::ffi::{CStr, c_char, c_void};

type CreateDevice = unsafe extern "C" fn() -> *mut AnyObject;

#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: usize,
    height: usize,
    depth: usize,
}

unsafe impl Encode for Size {
    // Metal declares MTLSize as an anonymous C struct typedef; Objective-C
    // reports its ABI encoding as `{?=QQQ}` on arm64.
    const ENCODING: Encoding = Encoding::Struct("?", &[usize::ENCODING; 3]);
}

struct Api {
    _library: Library,
    create_device: CreateDevice,
}

impl Api {
    fn load() -> Result<Self> {
        // SAFETY: the system Metal framework is loaded only on macOS and its
        // symbol is checked before use.
        let library = unsafe { Library::new("/System/Library/Frameworks/Metal.framework/Metal") }?;
        // SAFETY: MTLCreateSystemDefaultDevice has the declared C ABI.
        let create_device =
            unsafe { *library.get::<CreateDevice>(b"MTLCreateSystemDefaultDevice\0")? };
        Ok(Self {
            _library: library,
            create_device,
        })
    }
}

pub(super) struct Metal {
    device: Retained<AnyObject>,
    queue: Retained<AnyObject>,
    pipeline: Retained<AnyObject>,
    pub(super) name: String,
    field: Option<MetalBuffer>,
    samples: Option<MetalSamples>,
    cuts: Option<MetalBuffer>,
    colors: Option<MetalBuffer>,
    output: Option<MetalBuffer>,
    pub(super) auto: super::AutoPolicy,
}

struct MetalBuffer {
    object: Retained<AnyObject>,
    bytes: usize,
}

struct MetalSamples {
    key: super::SampleKey,
    a: MetalBuffer,
    b: MetalBuffer,
}

// Metal command objects are used serially behind the parent runtime Mutex.
unsafe impl Send for Metal {}
unsafe impl Sync for Metal {}

fn retained(value: Option<Retained<AnyObject>>, label: &str) -> Result<Retained<AnyObject>> {
    value.ok_or_else(|| anyhow::anyhow!("Metal {label} returned nil"))
}

fn error_text(error: &Option<Retained<AnyObject>>) -> String {
    let Some(error) = error else {
        return String::new();
    };
    // NSError.localizedDescription and NSString.UTF8String are stable
    // Foundation methods and avoid enabling a larger Metal binding feature set.
    let description: Option<Retained<AnyObject>> =
        unsafe { msg_send![&**error, localizedDescription] };
    let Some(description) = description else {
        return String::new();
    };
    let bytes: *const c_char = unsafe { msg_send![&*description, UTF8String] };
    if bytes.is_null() {
        String::new()
    } else {
        // SAFETY: UTF8String is NUL terminated for the lifetime of description.
        unsafe { CStr::from_ptr(bytes) }
            .to_string_lossy()
            .into_owned()
    }
}

impl Metal {
    pub(super) fn new() -> Result<Self> {
        let api = Api::load()?;
        // SAFETY: MTLCreateSystemDefaultDevice returns a +1 device reference.
        let device = unsafe { Retained::from_raw((api.create_device)()) }
            .ok_or_else(|| anyhow::anyhow!("Metal has no default device"))?;
        let queue: Option<Retained<AnyObject>> = unsafe { msg_send![&*device, newCommandQueue] };
        let queue = retained(queue, "newCommandQueue")?;
        let source = NSString::from_str(KERNEL);
        let mut error: Option<Retained<AnyObject>> = None;
        let library: Option<Retained<AnyObject>> = unsafe {
            msg_send![
                &*device,
                newLibraryWithSource: &*source,
                options: None::<&AnyObject>,
                error: &mut error
            ]
        };
        let library = retained(library, "newLibraryWithSource:error").map_err(|e| {
            let detail = error_text(&error);
            if detail.is_empty() {
                e
            } else {
                anyhow::anyhow!("{e}: {detail}")
            }
        })?;
        let function_name = NSString::from_str("raster");
        let function: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*library, newFunctionWithName: &*function_name] };
        let function = retained(function, "newFunctionWithName")?;
        error = None;
        let pipeline: Option<Retained<AnyObject>> = unsafe {
            msg_send![&*device, newComputePipelineStateWithFunction: &*function, error: &mut error]
        };
        let pipeline = retained(pipeline, "newComputePipelineState").map_err(|e| {
            let detail = error_text(&error);
            if detail.is_empty() {
                e
            } else {
                anyhow::anyhow!("{e}: {detail}")
            }
        })?;
        let name = NSString::from_str("Metal GPU");
        let name = unsafe {
            let bytes: *const c_char = msg_send![&*name, UTF8String];
            if bytes.is_null() {
                "Metal GPU".into()
            } else {
                CStr::from_ptr(bytes).to_string_lossy().into_owned()
            }
        };
        Ok(Self {
            device,
            queue,
            pipeline,
            name,
            field: None,
            samples: None,
            cuts: None,
            colors: None,
            output: None,
            auto: super::AutoPolicy::disabled(),
        })
    }

    fn ensure_samples(&mut self, work: &Work<'_>) -> Result<()> {
        let key = std::sync::Arc::downgrade(work.samples);
        if self
            .samples
            .as_ref()
            .is_some_and(|samples| samples.key.ptr_eq(&key))
        {
            return Ok(());
        }
        let (a, b) = match &**work.samples {
            super::Samples::Curved(locations) => {
                ensure!(
                    locations.len() == work.width * work.height,
                    "curved sample count does not match raster"
                );
                let mut a = Vec::with_capacity(locations.len());
                let mut b = Vec::with_capacity(locations.len());
                for &[la, lb] in locations {
                    a.push(la.index);
                    b.push(lb.index);
                }
                (a, b)
            }
            super::Samples::Regular(grid) => {
                ensure!(
                    grid.cols.len() == work.width && grid.rows.len() == work.height,
                    "regular sample count does not match raster"
                );
                let mut a = Vec::with_capacity(work.width);
                for col in &grid.cols {
                    a.push(col.index);
                }
                let mut b = Vec::with_capacity(work.height);
                for row in &grid.rows {
                    b.push(row.index);
                }
                (a, b)
            }
        };
        let cached = MetalSamples {
            key,
            a: metal_buffer(&self.device, super::as_bytes(&a))?,
            b: metal_buffer(&self.device, super::as_bytes(&b))?,
        };
        self.samples = Some(cached);
        Ok(())
    }

    pub(super) fn render(&mut self, output: &mut ImageSurface, work: &Work<'_>) -> Result<()> {
        ensure!(work.mesh, "Metal contourf is kept on the exact CPU path");
        let n = work
            .width
            .checked_mul(work.height)
            .ok_or_else(|| anyhow::anyhow!("raster is too large"))?;
        ensure!(
            work.field.len() >= work.nx.saturating_mul(work.ny),
            "raster field has too few values"
        );
        self.ensure_samples(work)?;
        let bands = Bands::new(work.scale);
        let mut cuts: Vec<f32> = work.scale.levels[..work.scale.levels.len() - 1]
            .iter()
            .map(|&value| ceil_f32(color::lower_cut(value)))
            .collect();
        let upper = *work.scale.levels.last().unwrap();
        cuts.push(next_f32(color::upper_cut(upper)));
        let colors: Vec<u32> = bands
            .colors
            .iter()
            .map(|&bytes| u32::from_ne_bytes(bytes))
            .collect();
        for (dst, data) in [
            (&mut self.field, super::as_bytes(work.field)),
            (&mut self.cuts, super::as_bytes(&cuts)),
            (&mut self.colors, super::as_bytes(&colors)),
        ] {
            if let Some(buffer) = dst.as_ref()
                && buffer.bytes >= data.len()
            {
                metal_update(buffer, data)?;
            } else {
                *dst = Some(metal_buffer(&self.device, data)?);
            }
        }
        ensure_metal_output(
            &self.device,
            &mut self.output,
            n * std::mem::size_of::<u32>(),
        )?;
        let samples = self.samples.as_ref().unwrap();
        let field = &self.field.as_ref().unwrap().object;
        let cuts_buffer = &self.cuts.as_ref().unwrap().object;
        let colors_buffer = &self.colors.as_ref().unwrap().object;
        let output_buffer = &self.output.as_ref().unwrap().object;
        let regular = u32::from(matches!(**work.samples, super::Samples::Regular(_)));
        let command: Retained<AnyObject> = unsafe { msg_send![&*self.queue, commandBuffer] };
        let encoder: Retained<AnyObject> = unsafe { msg_send![&*command, computeCommandEncoder] };
        let _: () = unsafe { msg_send![&*encoder, setComputePipelineState: &*self.pipeline] };
        for (index, buffer) in [field, &*samples.a.object, &*samples.b.object, output_buffer]
            .into_iter()
            .enumerate()
        {
            let _: () = unsafe {
                msg_send![&*encoder, setBuffer: Some(buffer), offset: 0_usize, atIndex: index]
            };
        }
        let _: () = unsafe {
            msg_send![&*encoder, setBuffer: Some(&**cuts_buffer), offset: 0_usize, atIndex: 5_usize]
        };
        let _: () = unsafe {
            msg_send![&*encoder, setBuffer: Some(&**colors_buffer), offset: 0_usize, atIndex: 6_usize]
        };
        let scalar = [
            work.nx as u32,
            cuts.len() as u32,
            colors.len() as u32,
            n as u32,
            u32::from_ne_bytes(pixel(work.canvas)),
            u32::from_ne_bytes(pixel(work.missing)),
            work.width as u32,
            regular,
        ];
        let scalar_bytes = super::as_bytes(&scalar);
        let _: () = unsafe {
            msg_send![&*encoder, setBytes: scalar_bytes.as_ptr().cast::<c_void>(), length: scalar_bytes.len(), atIndex: 7_usize]
        };
        let grid = Size {
            width: n,
            height: 1,
            depth: 1,
        };
        let group = Size {
            width: 64,
            height: 1,
            depth: 1,
        };
        let _: () =
            unsafe { msg_send![&*encoder, dispatchThreads: grid, threadsPerThreadgroup: group] };
        let _: () = unsafe { msg_send![&*encoder, endEncoding] };
        let _: () = unsafe { msg_send![&*command, commit] };
        let _: () = unsafe { msg_send![&*command, waitUntilCompleted] };
        let status: usize = unsafe { msg_send![&*command, status] };
        // MTLCommandBufferStatus: NotEnqueued=0, Enqueued=1, Committed=2,
        // Scheduled=3, Completed=4, Error=5.
        if status == 5 {
            let command_error: *mut AnyObject = unsafe { msg_send![&*command, error] };
            let detail = unsafe { object_text(command_error) };
            if detail.is_empty() {
                anyhow::bail!("Metal command buffer failed")
            }
            anyhow::bail!("Metal command buffer failed: {detail}")
        }
        let pointer: *mut c_void = unsafe { msg_send![output_buffer, contents] };
        ensure!(!pointer.is_null(), "Metal output buffer has no contents");
        ensure!(
            output.stride() as usize == work.width * 4 && output.height() as usize >= work.height,
            "invalid GPU output stride or height"
        );
        let mut bytes = output.data()?;
        // SAFETY: 共有バッファへの GPU の書き込みは完了し、両方に n 画素分がある。
        unsafe { std::ptr::copy_nonoverlapping(pointer.cast::<u8>(), bytes.as_mut_ptr(), n * 4) };
        Ok(())
    }
}

fn metal_buffer(device: &AnyObject, data: &[u8]) -> Result<MetalBuffer> {
    ensure!(!data.is_empty(), "Metal buffer cannot be empty");
    let value: Option<Retained<AnyObject>> =
        unsafe { msg_send![device, newBufferWithLength: data.len(), options: 0_u64] };
    let object = retained(value, "newBufferWithLength")?;
    let pointer: *mut c_void = unsafe { msg_send![&*object, contents] };
    ensure!(!pointer.is_null(), "Metal buffer has no shared contents");
    // SAFETY: system Metal's default storage mode is shared on macOS; the
    // allocated buffer is at least `data.len()` bytes.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), pointer.cast(), data.len()) };
    Ok(MetalBuffer {
        object,
        bytes: data.len(),
    })
}

fn metal_update(buffer: &MetalBuffer, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= buffer.bytes, "Metal buffer is too small");
    let pointer: *mut c_void = unsafe { msg_send![&*buffer.object, contents] };
    ensure!(!pointer.is_null(), "Metal buffer has no shared contents");
    // SAFETY: the shared buffer is idle between serialized command buffers.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), pointer.cast(), data.len()) };
    Ok(())
}

fn ensure_metal_output(
    device: &AnyObject,
    slot: &mut Option<MetalBuffer>,
    bytes: usize,
) -> Result<()> {
    if slot.as_ref().is_some_and(|buffer| buffer.bytes >= bytes) {
        return Ok(());
    }
    *slot = Some(metal_buffer(device, &vec![0_u8; bytes])?);
    Ok(())
}

unsafe fn object_text(object: *mut AnyObject) -> String {
    if object.is_null() {
        return String::new();
    }
    let description: *mut AnyObject = unsafe { msg_send![object, localizedDescription] };
    if description.is_null() {
        return String::new();
    }
    let bytes: *const c_char = unsafe { msg_send![description, UTF8String] };
    if bytes.is_null() {
        String::new()
    } else {
        // SAFETY: UTF8String is NUL terminated while the command is alive.
        unsafe { CStr::from_ptr(bytes) }
            .to_string_lossy()
            .into_owned()
    }
}

fn next_f32(value: f64) -> f32 {
    let value = value as f32;
    let bits = value.to_bits();
    if !value.is_finite() || value == f32::INFINITY {
        value
    } else if value == 0. {
        f32::from_bits(1)
    } else if value.is_sign_negative() {
        f32::from_bits(bits - 1)
    } else {
        f32::from_bits(bits + 1)
    }
}

fn ceil_f32(value: f64) -> f32 {
    let value32 = value as f32;
    if f64::from(value32) < value {
        next_f32(value)
    } else {
        value32
    }
}

const KERNEL: &str = r#"
#include <metal_stdlib>
using namespace metal;

kernel void raster(device const float *field [[buffer(0)]],
                   device const uint *a [[buffer(1)]],
                   device const uint *b [[buffer(2)]],
                   device uint *out [[buffer(3)]],
                   device const float *cuts [[buffer(5)]],
                   device const uint *colors [[buffer(6)]],
                   constant uint *shape [[buffer(7)]],
                   uint k [[thread_position_in_grid]]) {
    if (k >= shape[3]) return;
    uint nx = shape[0];
    uint ncuts = shape[1];
    uint ncolors = shape[2];
    uint width = shape[6];
    uint regular = shape[7];
    uint col = regular ? k % width : k;
    uint row = regular ? k / width : k;
    uint ia = a[col], ib = b[row];
    if (ia == 0xffffffffu || ib == 0xffffffffu) {
        out[k] = shape[4];
        return;
    }
    float value = field[ib * nx + ia];
    if (!isfinite(value)) {
        out[k] = shape[5];
        return;
    }
    uint index = 0;
    while (index + 1 < ncuts && cuts[index] <= value) ++index;
    if (index + 1 == ncuts && value >= cuts[index]) ++index;
    out[k] = colors[index];
}
"#;
