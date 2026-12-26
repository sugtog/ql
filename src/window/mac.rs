//! Cairo の RGB 面を再利用可能な IOSurface に転送し、Core Animation に直接渡す。
//! 選択時は枠のレイヤーだけを動かす。
use super::*;
use anyhow::Context;
use cairo::ImageSurfaceDataOwned;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_core_foundation::{
    CFDictionary, CFNumber, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::CGColor;
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight,
    kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction};
use std::{mem::MaybeUninit, ptr, sync::Weak};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// 単体起動の Dock には macOS が描画したアイコンを渡す（tools/mac-icon.sh）。
pub(super) fn set_application_icon(alt: bool) {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let bytes: &[u8] = if alt {
        include_bytes!("../../assets/app-icon-mac-alt.png")
    } else {
        include_bytes!("../../assets/app-icon-mac.png")
    };
    let icon = NSData::with_bytes(bytes);
    if let (Some(main), Some(image)) = (
        MainThreadMarker::new(),
        NSImage::initWithData(NSImage::alloc(), &icon),
    ) {
        // SAFETY: イベントループのメインスレッドから有効な NSImage を渡す。
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
    }
}

pub(super) struct Surface {
    root: Retained<CALayer>,
    plot: Retained<CALayer>,
    outer: Retained<CALayer>,
    inner: Retained<CALayer>,
    shown: Weak<ImageSurfaceDataOwned>,
    buffers: Buffers,
}

fn update(f: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    f();
    CATransaction::commit();
}

fn color([r, g, b]: [u8; 3]) -> CFRetained<CGColor> {
    CGColor::new_srgb(r as f64 / 255., g as f64 / 255., b as f64 / 255., 1.)
}

impl Surface {
    pub(super) fn new(window: &Window) -> Result<Self> {
        let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("描画先の NSView がありません")
        };
        // SAFETY: Winit のメインスレッド上で、有効なウィンドウの NSView を参照する。
        let root = unsafe {
            let view: &AnyObject = handle.ns_view.cast().as_ref();
            let _: () = msg_send![view, setWantsLayer: Bool::YES];
            let layer: Option<Retained<CALayer>> = msg_send![view, layer];
            layer.context("表示レイヤーを初期化できません")?
        };
        let plot = CALayer::new();
        let outer = CALayer::new();
        let inner = CALayer::new();
        update(|| {
            plot.setMasksToBounds(true);
            plot.setOpaque(true);
            root.addSublayer(&plot);
            for line in [&outer, &inner] {
                line.setHidden(true);
                plot.addSublayer(line);
            }
        });
        Ok(Self {
            root,
            plot,
            outer,
            inner,
            shown: Weak::new(),
            buffers: Buffers::default(),
        })
    }
    pub(super) fn resize(&self, scale: f64) {
        update(|| {
            self.plot.setFrame(self.root.bounds());
            for layer in [&self.plot, &self.outer, &self.inner] {
                layer.setContentsScale(scale);
            }
        })
    }
    pub(super) fn present(
        &mut self,
        pixels: Option<&Pixels>,
        selection: Option<(Point, Point)>,
        scale: f64,
        colors: &Theme,
    ) -> Result<()> {
        let next = pixels.map(|p| Arc::downgrade(&p.bytes)).unwrap_or_default();
        let changed = !self.shown.ptr_eq(&next);
        let image = if changed {
            pixels.map(|p| self.buffers.upload(p)).transpose()?
        } else {
            None
        };
        update(|| {
            // AppKit で連続リサイズ中は bounds の更新が Resized の後に届く場合がある。
            self.plot.setFrame(self.root.bounds());
            if changed {
                // SAFETY: CALayer が IOSurface を保持する間、表示中の面には書き込まない。
                unsafe { self.plot.setContents(image.as_ref().map(|im| im.as_ref())) };
            }
            if pixels.is_none() {
                self.plot.setBackgroundColor(Some(&color(colors.canvas)));
            }
            let width = scale.ceil();
            for (i, (layer, tint)) in [(&self.outer, colors.accent), (&self.inner, colors.canvas)]
                .into_iter()
                .enumerate()
            {
                let Some((a, b)) = selection else {
                    layer.setHidden(true);
                    continue;
                };
                let left = a[0].min(b[0]).round() + i as f64 * width;
                let top = a[1].min(b[1]).round() + i as f64 * width;
                let w = a[0].max(b[0]).round() - left + 1. - i as f64 * width;
                let h = a[1].max(b[1]).round() - top + 1. - i as f64 * width;
                layer.setHidden(w <= 0. || h <= 0.);
                layer.setFrame(CGRect::new(
                    CGPoint::new(left / scale, top / scale),
                    CGSize::new(w.max(0.) / scale, h.max(0.) / scale),
                ));
                layer.setBorderWidth(width / scale);
                layer.setBorderColor(Some(&color(tint)));
            }
        });
        self.shown = next;
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.plot.removeFromSuperlayer();
    }
}

// 直近の表示面は常に保持する。合成側がまだ使用中なら別の面を用意する。
// 過去の面をアプリ内に保持するのは最大2枚まで。
#[derive(Default)]
struct Buffers(Vec<CFRetained<IOSurfaceRef>>);

impl Buffers {
    fn upload(&mut self, p: &Pixels) -> Result<CFRetained<IOSurfaceRef>> {
        let (w, h) = (p.width as usize, p.height as usize);
        ensure!(
            w > 0 && h > 0 && (w * 4).checked_mul(h) == Some(p.bytes.len()),
            "画面の寸法と画素数が一致しません"
        );
        self.0.retain(|s| s.width() == w && s.height() == h);
        let previous = self.0.len().saturating_sub(1);
        let surface = match self.0[..previous].iter().position(|s| !s.is_in_use()) {
            Some(i) => self.0.remove(i),
            None => allocate(w, h)?,
        };
        copy(&surface, &p.bytes)?;
        if self.0.len() >= 3 {
            self.0.remove(0);
        }
        self.0.push(surface.clone());
        Ok(surface)
    }
}

fn allocate(w: usize, h: usize) -> Result<CFRetained<IOSurfaceRef>> {
    let values =
        [w as i64, h as i64, 4, i32::from_be_bytes(*b"BGRA") as i64].map(CFNumber::new_i64);
    // SAFETY: Apple の定義済みキーと、それぞれに対応する CFNumber 値。
    unsafe {
        let keys = [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfacePixelFormat,
        ];
        let props = CFDictionary::<CFString, CFNumber>::from_slices(
            &keys,
            &values.each_ref().map(|v| &**v),
        );
        IOSurfaceRef::new(props.as_opaque()).context("表示用メモリを確保できません")
    }
}

fn copy(surface: &IOSurfaceRef, bytes: &[u8]) -> Result<()> {
    let (w, h) = (surface.width(), surface.height());
    let stride = surface.bytes_per_row();
    let base = surface.base_address().cast::<MaybeUninit<u32>>();
    ensure!(
        base.is_aligned()
            && stride >= w * 4
            && stride.is_multiple_of(4)
            && stride
                .checked_mul(h)
                .is_some_and(|n| n <= surface.alloc_size()),
        "画面転送用の行幅が不正です"
    );
    let flags = IOSurfaceLockOptions::empty();
    // SAFETY: 上で行幅と確保済み範囲を検査した。書き込みは使用中でない面を
    // ロックしている間だけ行い、ロック解除後に CALayer に渡す。
    unsafe {
        ensure!(
            surface.lock(flags, ptr::null_mut()) == 0,
            "表示面をロックできません"
        );
        let dst = std::slice::from_raw_parts_mut(base.as_ptr(), stride * h / 4);
        copy_rows(dst, stride / 4, bytes, w);
        ensure!(
            surface.unlock(flags, ptr::null_mut()) == 0,
            "表示面のロックを解除できません"
        );
    }
    Ok(())
}

fn copy_rows(dst: &mut [MaybeUninit<u32>], pitch: usize, bytes: &[u8], w: usize) {
    let (src, _) = bytes.as_chunks::<4>();
    for (row, input) in dst.chunks_exact_mut(pitch).zip(src.chunks_exact(w)) {
        for (pixel, &bgrx) in row.iter_mut().zip(input) {
            // Cairo RGB24 の未使用バイトを不透明にして BGRA にする。
            pixel.write(u32::from_ne_bytes(bgrx) | 0xff000000);
        }
    }
}

#[test]
fn rows_respect_padding_and_ignore_cairo_high_byte() {
    let mut dst = [MaybeUninit::new(0x11223344); 4];
    copy_rows(&mut dst, 2, &[1, 2, 3, 0x00, 4, 5, 6, 0xaa], 1);
    // SAFETY: パディングを含む全要素を初期化済み。
    let words = dst.map(|p| unsafe { p.assume_init() });
    assert_eq!(words, [0xff030201, 0x11223344, 0xff060504, 0x11223344]);
}
