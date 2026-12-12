//! In-process video decoder on Windows via Media Foundation: a hardware
//! decoder MFT when the GPU driver provides one, otherwise the Microsoft
//! software decoder. Packets are handed to the decoder one at a time on the
//! receiving thread, so there is no pipe, no extra process and no internal
//! frame queue between the network and the renderer.
//!
//! Frames are read back as tightly packed NV12 (Y plane then UV plane).
//! Every `unsafe` block is a COM/D3D11 call on objects we own; the
//! invariants relied on are stated at each site.

use crate::{DecodedFrame, FrameSink, Packet, PacketDecoder, PixelFormat};
use ac_protocol::{Codec, VideoConfig, MAX_DIMENSION, MAX_PIXELS};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::ptr::null_mut;
use std::sync::{Arc, OnceLock};
use windows::core::{IUnknown, Interface, HRESULT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

/// MF_E_TRANSFORM_NEED_MORE_OUTPUT (not exported by the windows crate).
/// Value from mferror.h.
const NEED_MORE_OUTPUT: HRESULT = HRESULT(0xC00D5212_u32 as i32);
/// RPC_E_CHANGED_MODE: COM was already initialised with another model; the
/// existing apartment is still usable, so this is not an error for us.
const RPC_E_CHANGED_MODE: HRESULT = HRESULT(0x80010106u32 as i32);

/// Process-wide COM + Media Foundation initialisation (done once).
fn ensure_runtime() -> Result<(), String> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        // SAFETY: standard process initialisation; no pointers are passed.
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() && hr != RPC_E_CHANGED_MODE {
                return Err(format!("CoInitializeEx failed: {hr}"));
            }
            MFStartup(MF_VERSION, 0).map_err(|e| format!("MFStartup failed: {e}"))
        }
    })
    .clone()
}

fn subtype(codec: Codec) -> windows::core::GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::H265 => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

/// Enumerate decoder MFTs for a compressed subtype and activate the first.
fn find_decoder(
    subtype: windows::core::GUID,
    hardware: bool,
) -> Result<(IMFTransform, String), String> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let flags = if hardware {
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER
    } else {
        // Sync only: async MFTs need an IMFAsyncCallback event loop, which
        // we deliberately do not implement (the ffmpeg path covers those).
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
    };
    let mut activates: *mut Option<IMFActivate> = null_mut();
    let mut count = 0u32;
    // SAFETY: all out-pointers are valid for the duration of the call, and
    // `input` outlives it.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut activates,
            &mut count,
        )
        .map_err(|e| format!("MFTEnumEx failed: {e}"))?;
    }
    if activates.is_null() || count == 0 {
        return Err(format!(
            "no {} decoder MFT for this codec",
            if hardware { "hardware" } else { "software" }
        ));
    }
    let mut result = Err("decoder activation failed".to_string());
    // SAFETY: MFTEnumEx returned an array of `count` interface pointers
    // allocated with CoTaskMemAlloc. We move each pointer out of the array
    // (Option::take) before freeing the array memory itself.
    unsafe {
        for i in 0..count as usize {
            if let Some(activate) = (*activates.add(i)).take() {
                let mut name = String::new();
                let mut pw = windows::core::PWSTR(null_mut());
                let mut len = 0u32;
                if activate
                    .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pw, &mut len)
                    .is_ok()
                {
                    name = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0.cast()));
                }
                if let Ok(t) = activate.ActivateObject::<IMFTransform>() {
                    // Reject async MFTs (need an event callback loop) but
                    // keep looking: a later candidate may be synchronous.
                    let is_async = t
                        .GetAttributes()
                        .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK))
                        .is_ok();
                    if !is_async {
                        result = Ok((t, name));
                        let _ = activate.ShutdownObject();
                        break;
                    }
                }
                let _ = activate.ShutdownObject();
                continue;
            }
        }
        CoTaskMemFree(Some(activates.cast()));
    }
    result
}

/// Copy `rows` rows of `width` bytes with a possibly negative source pitch.
///
/// SAFETY: `src` must address a region of at least `rows * |src_pitch|` bytes
/// (for negative pitches, `src` is the first scanline in memory order) and
/// `dst` must hold `rows * width` bytes.
unsafe fn copy_plane(dst: &mut [u8], src: *const u8, src_pitch: isize, width: usize, rows: usize) {
    for r in 0..rows {
        let src_row = if src_pitch >= 0 {
            src.offset(src_pitch * r as isize)
        } else {
            src.offset(src_pitch * (rows - 1 - r) as isize)
        };
        // SAFETY: source row holds `width` readable bytes (see function
        // contract) and the destination slice is `width` bytes long.
        std::ptr::copy_nonoverlapping(
            src_row,
            dst[r * width..r * width + width].as_mut_ptr(),
            width,
        );
    }
}

pub struct MfDecoder {
    mft: IMFTransform,
    /// Kept alive: its pointer was handed to the MFT.
    _device_manager: Option<IMFDXGIDeviceManager>,
    device: Option<ID3D11Device>,
    context: Option<ID3D11DeviceContext>,
    staging: Option<ID3D11Texture2D>,
    staging_size: (u32, u32),
    /// Capture times of packets fed to the decoder but not yet output.
    pending: VecDeque<i64>,
    /// True when the MFT allocates its own output samples.
    provides_samples: bool,
    out_buffer_size: u32,
    sink: Arc<dyn FrameSink>,
    width: u32,
    height: u32,
}

// SAFETY: COM interface pointers are not `Send` by default. This decoder is
// created on the thread that receives video packets and every call on it is
// made from that same thread (the pipeline's decoder mutex serialises the
// few calls that can come from elsewhere, e.g. drop). No COM object in this
// struct is ever touched by two threads at once.
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    /// Try the hardware decoder first (when allowed), then software.
    pub fn new(
        cfg: &VideoConfig,
        try_hw: bool,
        sink: Arc<dyn FrameSink>,
    ) -> Result<(Self, String, bool), String> {
        ensure_runtime()?;
        let mut last = String::new();
        let attempts: &[bool] = if try_hw { &[true, false] } else { &[false] };
        for &hardware in attempts {
            match Self::create(cfg, hardware, sink.clone()) {
                Ok((d, name)) => {
                    let label = if hardware { "hardware" } else { "software" };
                    eprintln!("ac: decoder: Media Foundation {label} MFT \"{name}\"");
                    return Ok((d, format!("Media Foundation {label}: {name}"), hardware));
                }
                Err(e) => {
                    eprintln!("ac: MF {hardware} decoder unavailable: {e}");
                    last = e;
                }
            }
        }
        Err(last)
    }

    fn create(
        cfg: &VideoConfig,
        hardware: bool,
        sink: Arc<dyn FrameSink>,
    ) -> Result<(Self, String), String> {
        let (width, height) = (cfg.width as u32, cfg.height as u32);
        // Defence in depth (the protocol layer already rejects these): never
        // let device-announced dimensions drive unbounded allocations.
        if width == 0
            || height == 0
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || width * height > MAX_PIXELS
        {
            return Err(format!("invalid capture size {width}x{height}"));
        }
        let (mft, name) = find_decoder(subtype(cfg.codec), hardware)?;

        let mut device_manager = None;
        let mut device = None;
        let mut context = None;
        let provides_samples: bool;
        let out_buffer_size: u32;
        // SAFETY: every call below uses only objects created in this
        // function, with valid out-pointers; errors are propagated.
        unsafe {
            let media_type = MFCreateMediaType().map_err(|e| e.to_string())?;
            media_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            media_type
                .SetGUID(&MF_MT_SUBTYPE, &subtype(cfg.codec))
                .map_err(|e| e.to_string())?;
            mft.SetInputType(0, &media_type, MFT_SET_TYPE_TEST_ONLY.0 as u32)
                .map_err(|e| format!("input type rejected: {e}"))?;
            mft.SetInputType(0, &media_type, 0)
                .map_err(|e| format!("SetInputType failed: {e}"))?;

            // Low latency: ask the decoder not to buffer pictures.
            let attrs = mft.GetAttributes().map_err(|e| e.to_string())?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

            if hardware {
                let mut dev: Option<ID3D11Device> = None;
                let mut ctx: Option<ID3D11DeviceContext> = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    None,
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
                .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;
                let dev = dev.ok_or("D3D11CreateDevice returned no device")?;
                let ctx = ctx.ok_or("D3D11CreateDevice returned no context")?;
                let mut reset_token = 0u32;
                let mut mgr: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr)
                    .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e}"))?;
                let mgr = mgr.ok_or("no DXGI device manager")?;
                mgr.ResetDevice(&dev, reset_token)
                    .map_err(|e| format!("ResetDevice failed: {e}"))?;
                // ulParam carries an IUnknown* to the device manager; `unk`
                // is alive for the call and the MFT takes its own reference.
                let unk: IUnknown = mgr.cast().map_err(|e| e.to_string())?;
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, unk.as_raw() as usize)
                    .map_err(|e| format!("SET_D3D_MANAGER failed: {e}"))?;
                device_manager = Some(mgr);
                device = Some(dev);
                context = Some(ctx);
            }

            // Negotiate an NV12 output type. The decoder only accepts its
            // enumerated types, whose frame size may be padded to
            // macroblock multiples (e.g. 490x1080 -> 496x1088); remember
            // the real size so readback can unpack the pitch correctly.
            let mut chosen = None;
            for idx in 0..32u32 {
                match mft.GetOutputAvailableType(0, idx) {
                    Ok(t) => {
                        if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                            chosen = Some(t);
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let out_type = chosen.ok_or("decoder offers no NV12 output type")?;
            mft.SetOutputType(0, &out_type, 0)
                .map_err(|e| format!("SetOutputType failed: {e}"))?;

            // Does the MFT allocate its own output samples, or must the
            // caller supply them? (Passing none to one that expects one
            // fails with E_INVALIDARG "Null output sample".)
            let stream_info = mft
                .GetOutputStreamInfo(0)
                .map_err(|e| format!("GetOutputStreamInfo failed: {e}"))?;
            let provides = stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            provides_samples = provides;
            out_buffer_size = stream_info.cbSize;

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| e.to_string())?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| e.to_string())?;
        }

        Ok((
            Self {
                mft,
                _device_manager: device_manager,
                device,
                context,
                staging: None,
                staging_size: (0, 0),
                pending: VecDeque::new(),
                provides_samples,
                out_buffer_size,
                sink,
                width,
                height,
            },
            name,
        ))
    }

    /// Match an output sample time (100 ns units) with the capture time of
    /// the packet that produced it.
    fn take_capture_time(&mut self, sample_time_100ns: i64) -> i64 {
        if sample_time_100ns != 0 {
            let ns = sample_time_100ns * 100;
            // Drain the packets this frame completes.
            while self.pending.front().is_some_and(|&t| t <= ns) {
                self.pending.pop_front();
            }
            return ns;
        }
        self.pending.pop_front().unwrap_or(0)
    }

    fn ensure_staging(&mut self, w: u32, h: u32) -> Result<(), String> {
        if self.staging.is_some() && self.staging_size == (w, h) {
            return Ok(());
        }
        let device = self.device.as_ref().ok_or("no D3D11 device")?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        // SAFETY: `desc` is a valid descriptor and `tex` a valid out-pointer.
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(|e| format!("CreateTexture2D(staging) failed: {e}"))?;
        }
        self.staging = tex;
        self.staging_size = (w, h);
        Ok(())
    }

    /// Copy one decoder output buffer into tightly packed NV12.
    fn read_nv12(&mut self, sample: &IMFSample) -> Result<Vec<u8>, String> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out = vec![0u8; PixelFormat::Nv12.frame_size(self.width, self.height)];
        // SAFETY: `sample` is a live decoder output sample.
        let buffer =
            unsafe { sample.GetBufferByIndex(0) }.map_err(|e| format!("GetBufferByIndex: {e}"))?;

        // SAFETY: QueryInterface on a live interface; no raw pointers kept.
        let dxgi: Result<IMFDXGIBuffer, _> = buffer.cast();
        if let Ok(dxgi) = dxgi {
            // GPU surface: copy to a staging texture and map it.
            let mut raw: *mut core::ffi::c_void = null_mut();
            // SAFETY: `raw` receives an ID3D11Texture2D pointer with a new
            // reference owned by the caller.
            unsafe {
                dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)
                    .map_err(|e| format!("GetResource: {e}"))?;
            }
            // SAFETY: `raw` is a valid, AddRef'd ID3D11Texture2D pointer per
            // the contract of GetResource with that IID; from_raw takes
            // ownership of that reference.
            let texture = unsafe { ID3D11Texture2D::from_raw(raw as *mut _) };
            // SAFETY: simple getters on live interfaces.
            let (subresource, desc) = unsafe {
                let sub = dxgi
                    .GetSubresourceIndex()
                    .map_err(|e| format!("GetSubresourceIndex: {e}"))?;
                let mut d = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut d);
                (sub, d)
            };
            if desc.Format != DXGI_FORMAT_NV12 {
                return Err(format!(
                    "unexpected decoder output format {}",
                    desc.Format.0
                ));
            }
            // F1: the copies below use the *config* size (w x h) for rows and
            // row width, so the decoder's actual texture must be at least
            // that large in both dimensions (padding above it is fine and
            // skipped via the pitch); anything smaller would read past the
            // mapped staging texture.
            let (dw, dh) = (desc.Width as usize, desc.Height as usize);
            if dw < w || dh < h {
                return Err(format!(
                    "decoder output {dw}x{dh} smaller than config {w}x{h}"
                ));
            }
            self.ensure_staging(desc.Width, desc.Height)?;
            let context = self.context.as_ref().ok_or("no D3D11 context")?;
            let staging = self.staging.as_ref().ok_or("no staging texture")?;
            // SAFETY: both resources are alive and owned by us; the source
            // subresource index comes from the decoder's own buffer. The
            // mapped pointer is only used between Map and Unmap, and the
            // mapped NV12 image holds `desc.Height` Y rows followed by half
            // as many UV rows, each `RowPitch` bytes apart.
            unsafe {
                context.CopySubresourceRegion(staging, 0, 0, 0, 0, &texture, subresource, None);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| format!("Map failed: {e}"))?;
                if mapped.pData.is_null() {
                    context.Unmap(staging, 0);
                    return Err("Map returned a null pointer".into());
                }
                let pitch = mapped.RowPitch as isize;
                // RowPitch must cover a full source row; with dw >= w checked
                // above and pitch >= dw, every copied byte is inside the
                // mapped texture (Y: pitch*h, UV: pitch*(dh + h/2) total).
                if mapped.RowPitch < desc.Width {
                    context.Unmap(staging, 0);
                    return Err(format!(
                        "staging RowPitch {} smaller than decoder width {dw}",
                        mapped.RowPitch
                    ));
                }
                let base = mapped.pData as *const u8;
                copy_plane(&mut out[..w * h], base, pitch, w, h);
                copy_plane(
                    &mut out[w * h..],
                    base.offset(pitch * desc.Height as isize),
                    pitch,
                    w,
                    h / 2,
                );
                context.Unmap(staging, 0);
            }
            return Ok(out);
        }

        // System-memory buffer with 2D layout (pitch may differ from width).
        // SAFETY: QueryInterface on a live interface.
        let b2: Result<IMF2DBuffer, _> = buffer.cast();
        if let Ok(b2) = b2 {
            // SAFETY: the buffer stays locked until Unlock2D below, so
            // `scanline0` remains valid for the copies in between.
            unsafe {
                let mut scanline0: *mut u8 = null_mut();
                let mut pitch: i32 = 0;
                b2.Lock2D(&mut scanline0, &mut pitch)
                    .map_err(|e| format!("Lock2D: {e}"))?;
                // F1: validate the *actual* buffer geometry before copying
                // with the config size: pitch must cover a full frame row
                // (this also rejects negative pitches) and the buffer must
                // be at least pitch * (h + h/2) bytes, which bounds the
                // last copied byte at pitch*(h + h/2 - 1) + w <= that size.
                let max_len = buffer.GetMaxLength().unwrap_or(0) as usize;
                let checked = (|| -> Result<(), String> {
                    if pitch < w as i32 {
                        return Err(format!(
                            "buffer pitch {pitch} smaller than config width {w}"
                        ));
                    }
                    let need = pitch as usize * (h + h / 2);
                    if max_len != 0 && max_len < need {
                        return Err(format!(
                            "buffer too small for {w}x{h} at pitch {pitch}: {max_len} < {need} bytes"
                        ));
                    }
                    copy_plane(&mut out[..w * h], scanline0, pitch as isize, w, h);
                    // In NV12 the UV plane starts right after the last Y row.
                    copy_plane(
                        &mut out[w * h..],
                        scanline0.offset(pitch as isize * h as isize),
                        pitch as isize,
                        w,
                        h / 2,
                    );
                    Ok(())
                })();
                b2.Unlock2D().map_err(|e| format!("Unlock2D: {e}"))?;
                checked?;
            }
            return Ok(out);
        }

        // Plain linear buffer: assume tightly packed NV12.
        // SAFETY: Lock gives a pointer valid until Unlock; we read at most
        // `len` bytes, which is the buffer's current length.
        unsafe {
            let mut data: *mut u8 = null_mut();
            let mut len = 0u32;
            buffer
                .Lock(&mut data, None, Some(&mut len))
                .map_err(|e| format!("Lock: {e}"))?;
            if len as usize == out.len() {
                // SAFETY: `len` bytes are readable at `data` until Unlock.
                std::ptr::copy_nonoverlapping(data, out.as_mut_ptr(), out.len());
            } else if len as usize > out.len() {
                // Padded buffer (e.g. 496x1088 for a 490x1080 picture) with
                // no 2D interface and an unreliable negotiated frame size:
                // find the (pitch, padded_height) pair that exactly
                // accounts for the buffer length (pitch multiple of 8
                // preferred, as decoders align rows).
                let mut found: Option<(usize, usize)> = None;
                let mut fallback: Option<(usize, usize)> = None;
                for ph in (h..=h + 64).step_by(2) {
                    let num = len as usize * 2;
                    if !num.is_multiple_of(3 * ph) {
                        continue;
                    }
                    let pitch = num / (3 * ph);
                    if pitch < w {
                        continue;
                    }
                    if fallback.is_none() {
                        fallback = Some((pitch, ph));
                    }
                    if pitch.is_multiple_of(8) {
                        found = Some((pitch, ph));
                        break;
                    }
                }
                if let Some((pitch, ph)) = found.or(fallback) {
                    copy_plane(&mut out[..w * h], data, pitch as isize, w, h);
                    copy_plane(
                        &mut out[w * h..],
                        data.offset(pitch as isize * ph as isize),
                        pitch as isize,
                        w,
                        h / 2,
                    );
                } else {
                    let n = out.len().min(len as usize);
                    std::ptr::copy_nonoverlapping(data, out.as_mut_ptr(), n);
                }
            }
            let _ = buffer.Unlock();
        }
        Ok(out)
    }

    fn deliver(&mut self, sample: &IMFSample) -> Result<(), String> {
        // SAFETY: simple getter on a live sample.
        let t = unsafe { sample.GetSampleTime() }.unwrap_or(0);
        let capture_ns = self.take_capture_time(t);
        let data = self.read_nv12(sample)?;
        self.sink.on_frame(DecodedFrame {
            data,
            width: self.width,
            height: self.height,
            format: PixelFormat::Nv12,
            capture_ns,
            decoded_local_ns: crate::local_now_ns(),
        });
        Ok(())
    }

    fn drain_output(&mut self) -> Result<(), String> {
        loop {
            // MFTs that do not provide samples require the caller to hand
            // in a sample with a buffer of cbSize bytes.
            let mut supplied: Option<IMFSample> = None;
            if !self.provides_samples {
                // SAFETY: objects created here; the buffer is sized for one
                // NV12 frame (or the reported cbSize, whichever is larger).
                unsafe {
                    let size = self
                        .out_buffer_size
                        .max(PixelFormat::Nv12.frame_size(self.width, self.height) as u32);
                    let s = MFCreateSample().map_err(|e| e.to_string())?;
                    let b = MFCreateMemoryBuffer(size).map_err(|e| e.to_string())?;
                    s.AddBuffer(&b).map_err(|e| e.to_string())?;
                    supplied = Some(s);
                }
            }
            let mut out = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(supplied.clone()),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            // SAFETY: we pass one valid MFT_OUTPUT_DATA_BUFFER and a valid
            // status pointer.
            let hr = unsafe {
                self.mft
                    .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status)
            };
            // SAFETY: ProcessOutput filled these slots with owned
            // references (or None); taking them out here is the documented
            // way to receive them, and the slots are never used again.
            let sample = unsafe { ManuallyDrop::take(&mut out.pSample) };
            let _events = unsafe { ManuallyDrop::take(&mut out.pEvents) };
            match hr {
                Ok(()) => {}
                Err(e)
                    if e.code() == NEED_MORE_OUTPUT
                        || e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT
                        || e.code() == MF_E_TRANSFORM_STREAM_CHANGE =>
                {
                    return Ok(())
                }
                Err(e) => return Err(format!("ProcessOutput failed: {e}")),
            }
            let Some(sample) = sample.or(supplied) else {
                return Err("ProcessOutput returned no sample".into());
            };
            self.deliver(&sample)?;
        }
    }
}

impl PacketDecoder for MfDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<(), String> {
        if packet.data.is_empty() {
            return Ok(());
        }
        let len = packet.data.len() as u32;
        // SAFETY: the sample/buffer are created here; the buffer is locked
        // only for the copy of exactly `len` bytes into storage that was
        // just allocated with maximum length `len`, then unlocked.
        let sample = unsafe {
            let sample = MFCreateSample().map_err(|e| e.to_string())?;
            let buffer = MFCreateMemoryBuffer(len).map_err(|e| e.to_string())?;
            let mut dst: *mut u8 = null_mut();
            let mut max_len = 0u32;
            buffer
                .Lock(&mut dst, Some(&mut max_len), None)
                .map_err(|e| format!("Lock(input) failed: {e}"))?;
            if dst.is_null() || max_len < len {
                let _ = buffer.Unlock();
                return Err("input buffer too small".into());
            }
            std::ptr::copy_nonoverlapping(packet.data.as_ptr(), dst, len as usize);
            buffer.Unlock().map_err(|e| e.to_string())?;
            buffer.SetCurrentLength(len).map_err(|e| e.to_string())?;
            sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
            // Sample times are in 100 ns units.
            sample
                .SetSampleTime(packet.capture_ns / 100)
                .map_err(|e| e.to_string())?;
            sample
        };
        if !packet.config && packet.capture_ns != 0 {
            self.pending.push_back(packet.capture_ns);
        }
        // SAFETY: the sample holds exactly one fully-filled buffer.
        let input = unsafe { self.mft.ProcessInput(0, &sample, 0) };
        match input {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {}
            Err(e) => return Err(format!("ProcessInput failed: {e}")),
        }
        self.drain_output()
    }
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        // SAFETY: message on our own transform; Shutdown is only called on
        // an IMFShutdown interface queried from that same live transform.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.mft.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}
