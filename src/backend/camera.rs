//! Cross-platform webcam capture for 1:1 video calls (Zero extra C libraries / zero VC++ DLLs).
//!
//! - **Linux**: Pure-Rust V4L2 (`/dev/video0..15`) via `libc::ioctl` + `mmap` + `poll`, supporting
//!   `YUYV`, `MJPEG` (decoded via `image`), `NV12`, and `RGB24`.
//! - **Windows**: Pure-Rust Windows Media Foundation (`IMFSourceReader` via `windows 0.62`),
//!   delay-loaded so the headless tray daemon never loads MF DLLs.
//!
//! All captured frames are converted to tightly packed RGBA8 with even dimensions capped to
//! `MAX_VIDEO_WIDTH x MAX_VIDEO_HEIGHT` (640×480) for OpenH264 real-time encoding.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Maximum outgoing call video width (640p / VGA fits 450 kbps H.264 cleanly).
pub const MAX_VIDEO_WIDTH: usize = 640;
/// Maximum outgoing call video height.
pub const MAX_VIDEO_HEIGHT: usize = 480;
/// Target outgoing camera capture frame interval (~20 fps).
pub const TARGET_FRAME_INTERVAL: Duration = Duration::from_millis(50);

/// Runs a live webcam capture loop until `stop` becomes `true` or `camera_on` becomes `false`,
/// invoking `on_frame(width, height, rgba8)` for each captured frame.
///
/// Returns `Ok(())` when stopped cleanly, or `Err(reason)` if no camera could be opened.
pub fn run_camera_capture_session<F>(
    stop: &AtomicBool,
    camera_on: &AtomicBool,
    on_frame: F,
) -> Result<(), String>
where
    F: FnMut(usize, usize, &[u8]),
{
    #[cfg(target_os = "linux")]
    {
        linux_v4l2::capture_loop(stop, camera_on, on_frame)
    }
    #[cfg(windows)]
    {
        windows_mf::capture_loop(stop, camera_on, on_frame)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (stop, camera_on, on_frame);
        Err("Webcam capture is not implemented for this OS".to_string())
    }
}

/// Converts a single YUYV (4:2:2 packed, `Y0 U Y1 V`) frame into tightly packed RGBA8.
pub fn yuyv_to_rgba8(src: &[u8], width: usize, height: usize, bytes_per_line: usize) -> Vec<u8> {
    let stride = bytes_per_line.max(width * 2);
    let mut out = vec![255u8; width * height * 4];
    for y in 0..height {
        let row_start = y * stride;
        if row_start + width * 2 > src.len() {
            break;
        }
        let row = &src[row_start..row_start + width * 2];
        let dst_row = &mut out[y * width * 4..(y + 1) * width * 4];
        let pairs = width / 2;
        for p in 0..pairs {
            let s = p * 4;
            let y0 = row[s] as i32;
            let u = row[s + 1] as i32 - 128;
            let y1 = row[s + 2] as i32;
            let v = row[s + 3] as i32 - 128;

            let (r0, g0, b0) = yuv_to_rgb(y0, u, v);
            let (r1, g1, b1) = yuv_to_rgb(y1, u, v);

            let d0 = p * 8;
            dst_row[d0] = r0;
            dst_row[d0 + 1] = g0;
            dst_row[d0 + 2] = b0;
            dst_row[d0 + 3] = 255;

            dst_row[d0 + 4] = r1;
            dst_row[d0 + 5] = g1;
            dst_row[d0 + 6] = b1;
            dst_row[d0 + 7] = 255;
        }
    }
    out
}

/// Converts a planar NV12 (`Y` plane + interleaved `UV` plane) frame into tightly packed RGBA8.
pub fn nv12_to_rgba8(src: &[u8], width: usize, height: usize, bytes_per_line: usize) -> Vec<u8> {
    let stride = bytes_per_line.max(width);
    let uv_offset = stride * height;
    let mut out = vec![255u8; width * height * 4];
    if uv_offset + stride * (height / 2) > src.len() {
        return out;
    }
    for y in 0..height {
        let y_row = &src[y * stride..y * stride + width];
        let uv_row = &src[uv_offset + (y / 2) * stride..uv_offset + (y / 2) * stride + width];
        let dst_row = &mut out[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let yv = y_row[x] as i32;
            let uv_idx = (x & !1).min(width.saturating_sub(2));
            let u = uv_row[uv_idx] as i32 - 128;
            let v = uv_row[uv_idx + 1] as i32 - 128;
            let (r, g, b) = yuv_to_rgb(yv, u, v);
            let d = x * 4;
            dst_row[d] = r;
            dst_row[d + 1] = g;
            dst_row[d + 2] = b;
            dst_row[d + 3] = 255;
        }
    }
    out
}

/// Converts a Windows RGB32 / BGRA buffer (supporting both top-down positive stride and
/// bottom-up negative stride) into tightly packed RGBA8.
pub fn bgra_strided_to_rgba8(src: &[u8], width: usize, height: usize, stride: i32) -> Vec<u8> {
    let abs_stride = stride.unsigned_abs() as usize;
    let row_bytes = width * 4;
    let effective_stride = abs_stride.max(row_bytes);
    let mut out = vec![255u8; width * height * 4];
    if src.len() < effective_stride * height {
        return out;
    }
    let bottom_up = stride < 0;
    for y in 0..height {
        let src_y = if bottom_up { height - 1 - y } else { y };
        let s_row = &src[src_y * effective_stride..src_y * effective_stride + row_bytes];
        let d_row = &mut out[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..width {
            let i = x * 4;
            d_row[i] = s_row[i + 2]; // R
            d_row[i + 1] = s_row[i + 1]; // G
            d_row[i + 2] = s_row[i]; // B
            d_row[i + 3] = 255; // Opaque A
        }
    }
    out
}

/// Ensures an RGBA8 frame has even dimensions and fits within `(max_w, max_h)` using fast
/// nearest-neighbor box sampling (keeps CPU negligible at 20 fps for 720p/1080p webcams).
pub fn fit_video_frame_rgba(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    max_w: usize,
    max_h: usize,
) -> Option<(usize, usize, Vec<u8>)> {
    if src_w < 2 || src_h < 2 || src.len() < src_w.checked_mul(src_h)?.checked_mul(4)? {
        return None;
    }
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    let dst_w = (((src_w as f64 * scale).round() as usize) & !1).max(2);
    let dst_h = (((src_h as f64 * scale).round() as usize) & !1).max(2);

    if dst_w == src_w && dst_h == src_h {
        return Some((src_w, src_h, src[..src_w * src_h * 4].to_vec()));
    }

    let mut out = vec![255u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        let sy = (y * src_h / dst_h).min(src_h - 1);
        let src_row = sy * src_w * 4;
        let dst_row = y * dst_w * 4;
        for x in 0..dst_w {
            let sx = (x * src_w / dst_w).min(src_w - 1);
            let s = src_row + sx * 4;
            let d = dst_row + x * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Some((dst_w, dst_h, out))
}

#[inline]
fn yuv_to_rgb(y: i32, u: i32, v: i32) -> (u8, u8, u8) {
    // BT.601 integer approximation (standard for UVC/V4L2 webcams).
    let c = (y - 16).max(0);
    let r = (298 * c + 409 * v + 128) >> 8;
    let g = (298 * c - 100 * u - 208 * v + 128) >> 8;
    let b = (298 * c + 516 * u + 128) >> 8;
    (
        r.clamp(0, 255) as u8,
        g.clamp(0, 255) as u8,
        b.clamp(0, 255) as u8,
    )
}

// ============================================================================
// Linux V4L2 pure-Rust capture (`libc::ioctl` + `mmap` + `poll`)
// ============================================================================

#[cfg(target_os = "linux")]
mod linux_v4l2 {
    use super::*;
    use std::ffi::CString;
    use std::mem::{size_of, zeroed};
    use std::os::unix::io::RawFd;
    use std::ptr;

    const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
    const V4L2_MEMORY_MMAP: u32 = 1;
    const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
    const V4L2_CAP_STREAMING: u32 = 0x0400_0000;
    const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;

    const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
        (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
    }

    const PIX_FMT_YUYV: u32 = fourcc(b'Y', b'U', b'Y', b'V');
    const PIX_FMT_MJPEG: u32 = fourcc(b'M', b'J', b'P', b'G');
    const PIX_FMT_NV12: u32 = fourcc(b'N', b'V', b'1', b'2');
    const PIX_FMT_RGB24: u32 = fourcc(b'R', b'G', b'B', b'3');

    // Standard Linux ioctl encoding (identical across x86_64/aarch64/riscv64/arm).
    const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
        (((dir as u64) << 30) | (((size as u64) & 0x3FFF) << 16) | ((ty as u64) << 8) | (nr as u64))
            as libc::Ioctl
    }

    const VIDIOC_QUERYCAP: libc::Ioctl = ioc(2, b'V', 0, size_of::<V4l2Capability>());
    const VIDIOC_S_FMT: libc::Ioctl = ioc(3, b'V', 5, size_of::<V4l2Format>());
    const VIDIOC_REQBUFS: libc::Ioctl = ioc(3, b'V', 8, size_of::<V4l2RequestBuffers>());
    const VIDIOC_QUERYBUF: libc::Ioctl = ioc(3, b'V', 9, size_of::<V4l2Buffer>());
    const VIDIOC_QBUF: libc::Ioctl = ioc(3, b'V', 15, size_of::<V4l2Buffer>());
    const VIDIOC_DQBUF: libc::Ioctl = ioc(3, b'V', 17, size_of::<V4l2Buffer>());
    const VIDIOC_STREAMON: libc::Ioctl = ioc(1, b'V', 18, size_of::<u32>());
    const VIDIOC_STREAMOFF: libc::Ioctl = ioc(1, b'V', 19, size_of::<u32>());

    #[repr(C)]
    pub(super) struct V4l2Capability {
        driver: [u8; 16],
        card: [u8; 32],
        bus_info: [u8; 32],
        version: u32,
        capabilities: u32,
        device_caps: u32,
        reserved: [u32; 3],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct V4l2PixFormat {
        width: u32,
        height: u32,
        pixelformat: u32,
        field: u32,
        bytesperline: u32,
        sizeimage: u32,
        colorspace: u32,
        priv_: u32,
        flags: u32,
        ycbcr_enc: u32,
        quantization: u32,
        xfer_func: u32,
    }

    #[repr(C)]
    pub(super) union V4l2FormatUnion {
        pix: V4l2PixFormat,
        raw_data: [u8; 200],
        // `struct v4l2_window` in `<linux/videodev2.h>` contains pointers, forcing pointer
        // alignment (8 bytes on 64-bit Linux -> `offsetof(fmt) == 8`, `sizeof == 208`).
        _align: *mut libc::c_void,
    }

    #[repr(C)]
    pub(super) struct V4l2Format {
        type_: u32,
        fmt: V4l2FormatUnion,
    }

    #[repr(C)]
    pub(super) struct V4l2RequestBuffers {
        count: u32,
        type_: u32,
        memory: u32,
        capabilities: u32,
        flags: u8,
        reserved: [u8; 3],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2Timecode {
        type_: u32,
        flags: u32,
        frames: u8,
        seconds: u8,
        minutes: u8,
        hours: u8,
        userbits: [u8; 4],
    }

    #[repr(C)]
    pub(super) union V4l2BufferM {
        offset: u32,
        userptr: libc::c_ulong,
        planes: *mut libc::c_void,
        fd: i32,
    }

    #[repr(C)]
    pub(super) struct V4l2Buffer {
        index: u32,
        type_: u32,
        bytesused: u32,
        flags: u32,
        field: u32,
        timestamp: libc::timeval,
        timecode: V4l2Timecode,
        sequence: u32,
        memory: u32,
        m: V4l2BufferM,
        length: u32,
        reserved2: u32,
        request_fd: i32,
    }

    struct MappedBuffer {
        ptr: *mut libc::c_void,
        len: usize,
    }

    struct V4l2Device {
        fd: RawFd,
        buffers: Vec<MappedBuffer>,
        streaming: bool,
        width: usize,
        height: usize,
        pixelformat: u32,
        bytes_per_line: usize,
    }

    impl Drop for V4l2Device {
        fn drop(&mut self) {
            unsafe {
                if self.streaming {
                    let mut ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
                    let _ = libc::ioctl(self.fd, VIDIOC_STREAMOFF, &mut ty);
                }
                for buf in &self.buffers {
                    if !buf.ptr.is_null() && buf.ptr != libc::MAP_FAILED {
                        libc::munmap(buf.ptr, buf.len);
                    }
                }
                libc::close(self.fd);
            }
        }
    }

    unsafe fn xioctl<T>(fd: RawFd, req: libc::Ioctl, arg: *mut T) -> Result<(), std::io::Error> {
        loop {
            let rc = libc::ioctl(fd, req, arg);
            if rc != -1 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EINTR) {
                return Err(err);
            }
        }
    }

    fn open_first_camera() -> Result<V4l2Device, String> {
        let mut last_err = "No V4L2 capture device found under /dev/video0..15".to_string();
        for idx in 0..16 {
            let path = format!("/dev/video{idx}");
            match open_device(&path) {
                Ok(dev) => {
                    tracing::info!(
                        "Opened Linux V4L2 webcam {path} ({}x{}, fourcc=0x{:08x})",
                        dev.width,
                        dev.height,
                        dev.pixelformat
                    );
                    return Ok(dev);
                }
                Err(err) => {
                    if std::path::Path::new(&path).exists() {
                        last_err = format!("{path}: {err}");
                    }
                }
            }
        }
        Err(last_err)
    }

    fn open_device(path: &str) -> Result<V4l2Device, String> {
        let cpath = CString::new(path).map_err(|_| "Invalid device path".to_string())?;
        let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(format!("open failed: {}", std::io::Error::last_os_error()));
        }

        let mut dev = V4l2Device {
            fd,
            buffers: Vec::new(),
            streaming: false,
            width: 0,
            height: 0,
            pixelformat: 0,
            bytes_per_line: 0,
        };

        let mut cap: V4l2Capability = unsafe { zeroed() };
        unsafe { xioctl(dev.fd, VIDIOC_QUERYCAP, &mut cap) }
            .map_err(|e| format!("VIDIOC_QUERYCAP failed: {e}"))?;
        let caps = if (cap.capabilities & V4L2_CAP_DEVICE_CAPS) != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        if (caps & V4L2_CAP_VIDEO_CAPTURE) == 0 || (caps & V4L2_CAP_STREAMING) == 0 {
            return Err("Not a streaming video capture node".to_string());
        }

        // Prefer YUYV (zero-CPU decode) -> MJPEG -> NV12 -> RGB24.
        let mut negotiated = None;
        for &fourcc_pref in &[PIX_FMT_YUYV, PIX_FMT_MJPEG, PIX_FMT_NV12, PIX_FMT_RGB24] {
            let mut fmt: V4l2Format = unsafe { zeroed() };
            fmt.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            fmt.fmt.pix.width = MAX_VIDEO_WIDTH as u32;
            fmt.fmt.pix.height = MAX_VIDEO_HEIGHT as u32;
            fmt.fmt.pix.pixelformat = fourcc_pref;
            fmt.fmt.pix.field = 1; // V4L2_FIELD_NONE
            if unsafe { xioctl(dev.fd, VIDIOC_S_FMT, &mut fmt) }.is_ok() {
                let pix = unsafe { fmt.fmt.pix };
                if matches!(
                    pix.pixelformat,
                    PIX_FMT_YUYV | PIX_FMT_MJPEG | PIX_FMT_NV12 | PIX_FMT_RGB24
                ) && pix.width >= 2
                    && pix.height >= 2
                {
                    negotiated = Some(pix);
                    break;
                }
            }
        }
        let pix = negotiated.ok_or_else(|| "Camera has no supported pixel format (YUYV/MJPEG/NV12/RGB24)".to_string())?;
        dev.width = pix.width as usize;
        dev.height = pix.height as usize;
        dev.pixelformat = pix.pixelformat;
        dev.bytes_per_line = pix.bytesperline as usize;

        let mut req: V4l2RequestBuffers = unsafe { zeroed() };
        req.count = 4;
        req.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        req.memory = V4L2_MEMORY_MMAP;
        unsafe { xioctl(dev.fd, VIDIOC_REQBUFS, &mut req) }
            .map_err(|e| format!("VIDIOC_REQBUFS failed: {e}"))?;
        if req.count == 0 {
            return Err("Driver allocated 0 capture buffers".to_string());
        }

        for i in 0..req.count {
            let mut buf: V4l2Buffer = unsafe { zeroed() };
            buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.memory = V4L2_MEMORY_MMAP;
            buf.index = i;
            unsafe { xioctl(dev.fd, VIDIOC_QUERYBUF, &mut buf) }
                .map_err(|e| format!("VIDIOC_QUERYBUF failed: {e}"))?;
            let offset = unsafe { buf.m.offset } as libc::off_t;
            let len = buf.length as usize;
            let mapped = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    dev.fd,
                    offset,
                )
            };
            if mapped == libc::MAP_FAILED {
                return Err(format!("mmap failed: {}", std::io::Error::last_os_error()));
            }
            dev.buffers.push(MappedBuffer { ptr: mapped, len });
        }

        for i in 0..dev.buffers.len() {
            let mut buf: V4l2Buffer = unsafe { zeroed() };
            buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.memory = V4L2_MEMORY_MMAP;
            buf.index = i as u32;
            unsafe { xioctl(dev.fd, VIDIOC_QBUF, &mut buf) }
                .map_err(|e| format!("VIDIOC_QBUF failed: {e}"))?;
        }

        let mut ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        unsafe { xioctl(dev.fd, VIDIOC_STREAMON, &mut ty) }
            .map_err(|e| format!("VIDIOC_STREAMON failed: {e}"))?;
        dev.streaming = true;
        Ok(dev)
    }

    pub(super) fn capture_loop<F>(
        stop: &AtomicBool,
        camera_on: &AtomicBool,
        mut on_frame: F,
    ) -> Result<(), String>
    where
        F: FnMut(usize, usize, &[u8]),
    {
        let dev = open_first_camera()?;
        let mut last_emit = Instant::now() - TARGET_FRAME_INTERVAL;

        while !stop.load(Ordering::Acquire) && camera_on.load(Ordering::Acquire) {
            let mut pfd = libc::pollfd {
                fd: dev.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let prc = unsafe { libc::poll(&mut pfd, 1, 100) };
            if prc < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(format!("V4L2 poll failed: {err}"));
            }
            if prc == 0 || (pfd.revents & libc::POLLIN) == 0 {
                continue;
            }

            let mut buf: V4l2Buffer = unsafe { zeroed() };
            buf.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            buf.memory = V4L2_MEMORY_MMAP;
            match unsafe { xioctl(dev.fd, VIDIOC_DQBUF, &mut buf) } {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => continue,
                Err(e) => return Err(format!("VIDIOC_DQBUF failed: {e}")),
            }

            let idx = buf.index as usize;
            let should_decode = last_emit.elapsed() >= TARGET_FRAME_INTERVAL;
            if should_decode && idx < dev.buffers.len() {
                let mapped = &dev.buffers[idx];
                let used = (buf.bytesused as usize).min(mapped.len);
                let raw = unsafe { std::slice::from_raw_parts(mapped.ptr as *const u8, used) };

                let decoded = match dev.pixelformat {
                    PIX_FMT_YUYV => Some((
                        dev.width,
                        dev.height,
                        yuyv_to_rgba8(raw, dev.width, dev.height, dev.bytes_per_line),
                    )),
                    PIX_FMT_NV12 => Some((
                        dev.width,
                        dev.height,
                        nv12_to_rgba8(raw, dev.width, dev.height, dev.bytes_per_line),
                    )),
                    PIX_FMT_RGB24 => {
                        let stride = dev.bytes_per_line.max(dev.width * 3);
                        let mut rgba = vec![255u8; dev.width * dev.height * 4];
                        for y in 0..dev.height {
                            if y * stride + dev.width * 3 > raw.len() {
                                break;
                            }
                            let s = &raw[y * stride..y * stride + dev.width * 3];
                            let d = &mut rgba[y * dev.width * 4..(y + 1) * dev.width * 4];
                            for x in 0..dev.width {
                                d[x * 4] = s[x * 3];
                                d[x * 4 + 1] = s[x * 3 + 1];
                                d[x * 4 + 2] = s[x * 3 + 2];
                                d[x * 4 + 3] = 255;
                            }
                        }
                        Some((dev.width, dev.height, rgba))
                    }
                    PIX_FMT_MJPEG => image::load_from_memory_with_format(raw, image::ImageFormat::Jpeg)
                        .ok()
                        .map(|img| {
                            let rgba = img.to_rgba8();
                            let (w, h) = rgba.dimensions();
                            (w as usize, h as usize, rgba.into_raw())
                        }),
                    _ => None,
                };

                if let Some((w, h, rgba)) = decoded {
                    if let Some((fw, fh, fitted)) =
                        fit_video_frame_rgba(&rgba, w, h, MAX_VIDEO_WIDTH, MAX_VIDEO_HEIGHT)
                    {
                        on_frame(fw, fh, &fitted);
                        last_emit = Instant::now();
                    }
                }
            }

            if let Err(e) = unsafe { xioctl(dev.fd, VIDIOC_QBUF, &mut buf) } {
                return Err(format!("VIDIOC_QBUF re-queue failed: {e}"));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod abi_tests {
        use super::*;
        use std::mem::offset_of;

        #[test]
        fn v4l2_structs_match_linux_kernel_abi() {
            assert_eq!(size_of::<V4l2Capability>(), 104);
            assert_eq!(size_of::<V4l2PixFormat>(), 48);
            assert_eq!(size_of::<V4l2RequestBuffers>(), 20);
            #[cfg(target_pointer_width = "64")]
            {
                assert_eq!(size_of::<V4l2Format>(), 208);
                assert_eq!(offset_of!(V4l2Format, fmt), 8);
                assert_eq!(size_of::<V4l2Buffer>(), 88);
                assert_eq!(offset_of!(V4l2Buffer, m), 64);
                assert_eq!(offset_of!(V4l2Buffer, length), 72);
            }
        }
    }
}

// ============================================================================
// Windows Media Foundation pure-Rust capture (`windows 0.62`, delay-loaded)
// ============================================================================

#[cfg(windows)]
mod windows_mf {
    use super::*;
    use std::ptr;
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFAttributes, IMFMediaSource, IMFSourceReader, MFCreateAttributes,
        MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
        MFShutdown, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_LITE,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_STREAMTICK,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
    };

    struct ComMfGuard {
        com_ok: bool,
        mf_ok: bool,
    }

    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            unsafe {
                if self.mf_ok {
                    let _ = MFShutdown();
                }
                if self.com_ok {
                    CoUninitialize();
                }
            }
        }
    }

    pub(super) fn capture_loop<F>(
        stop: &AtomicBool,
        camera_on: &AtomicBool,
        mut on_frame: F,
    ) -> Result<(), String>
    where
        F: FnMut(usize, usize, &[u8]),
    {
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(|e| format!("MFStartup failed: {e}"))?;
        let _guard = ComMfGuard {
            com_ok,
            mf_ok: true,
        };

        let mut enum_attrs: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut enum_attrs, 1) }
            .map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
        let enum_attrs = enum_attrs.ok_or_else(|| "MFCreateAttributes returned null".to_string())?;
        unsafe {
            enum_attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .map_err(|e| format!("SetGUID(VIDCAP) failed: {e}"))?;
        }

        let mut devices_ptr: *mut Option<IMFActivate> = ptr::null_mut();
        let mut device_count: u32 = 0;
        unsafe { MFEnumDeviceSources(&enum_attrs, &mut devices_ptr, &mut device_count) }
            .map_err(|e| format!("MFEnumDeviceSources failed: {e}"))?;
        if device_count == 0 || devices_ptr.is_null() {
            return Err("No Windows webcam device found".to_string());
        }

        // Activate the first available webcam and free the COM array cleanly.
        let mut media_source: Option<IMFMediaSource> = None;
        unsafe {
            let slice = std::slice::from_raw_parts_mut(devices_ptr, device_count as usize);
            for slot in slice.iter_mut() {
                if media_source.is_none() {
                    if let Some(act) = slot.as_ref() {
                        if let Ok(src) = act.ActivateObject::<IMFMediaSource>() {
                            media_source = Some(src);
                        }
                    }
                }
                // Drop each IMFActivate COM pointer before freeing the array.
                let _ = slot.take();
            }
            CoTaskMemFree(Some(devices_ptr as *const _));
        }
        let media_source =
            media_source.ok_or_else(|| "Failed to activate any Windows webcam".to_string())?;

        let mut reader_attrs: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut reader_attrs, 1) }
            .map_err(|e| format!("MFCreateAttributes(reader) failed: {e}"))?;
        if let Some(ref attrs) = reader_attrs {
            let _ = unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) };
        }

        let reader: IMFSourceReader =
            unsafe { MFCreateSourceReaderFromMediaSource(&media_source, reader_attrs.as_ref()) }
                .map_err(|e| format!("MFCreateSourceReaderFromMediaSource failed: {e}"))?;

        let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        if let Ok(out_type) = unsafe { MFCreateMediaType() } {
            let _ = unsafe { out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) };
            let _ = unsafe { out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32) };
            let _ = unsafe { reader.SetCurrentMediaType(video_stream, None, &out_type) };
        }

        let cur_type = unsafe { reader.GetCurrentMediaType(video_stream) }
            .map_err(|e| format!("GetCurrentMediaType failed: {e}"))?;
        let packed_size = unsafe { cur_type.GetUINT64(&MF_MT_FRAME_SIZE) }
            .map_err(|e| format!("GetUINT64(MF_MT_FRAME_SIZE) failed: {e}"))?;
        let width = (packed_size >> 32) as usize;
        let height = (packed_size & 0xFFFF_FFFF) as usize;
        if width < 2 || height < 2 {
            return Err(format!("Invalid webcam frame size {width}x{height}"));
        }
        let stride = unsafe { cur_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|v| v as i32)
            .unwrap_or((width * 4) as i32);

        tracing::info!("Opened Windows Media Foundation webcam ({width}x{height}, stride={stride})");
        let mut last_emit = Instant::now() - TARGET_FRAME_INTERVAL;

        while !stop.load(Ordering::Acquire) && camera_on.load(Ordering::Acquire) {
            let mut flags: u32 = 0;
            let mut sample = None;
            unsafe {
                reader.ReadSample(video_stream, 0, None, Some(&mut flags), None, Some(&mut sample))
            }
            .map_err(|e| format!("MF ReadSample failed: {e}"))?;

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
            if (flags & MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                continue;
            }
            let Some(sample) = sample else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            if last_emit.elapsed() < TARGET_FRAME_INTERVAL {
                continue;
            }

            if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                let mut ptr_data: *mut u8 = ptr::null_mut();
                let mut cur_len: u32 = 0;
                if unsafe { buf.Lock(&mut ptr_data, None, Some(&mut cur_len)) }.is_ok() {
                    if !ptr_data.is_null() && cur_len > 0 {
                        let raw =
                            unsafe { std::slice::from_raw_parts(ptr_data, cur_len as usize) };
                        let rgba = bgra_strided_to_rgba8(raw, width, height, stride);
                        if let Some((fw, fh, fitted)) =
                            fit_video_frame_rgba(&rgba, width, height, MAX_VIDEO_WIDTH, MAX_VIDEO_HEIGHT)
                        {
                            on_frame(fw, fh, &fitted);
                            last_emit = Instant::now();
                        }
                    }
                    let _ = unsafe { buf.Unlock() };
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuyv_to_rgba8_converts_two_pixel_macropixel() {
        // Pure neutral white-ish Y=235, U=128, V=128 -> R≈G≈B≈255.
        let yuyv = [235u8, 128, 16, 128];
        let rgba = yuyv_to_rgba8(&yuyv, 2, 1, 4);
        assert_eq!(rgba.len(), 8);
        assert!(rgba[0] > 240 && rgba[1] > 240 && rgba[2] > 240 && rgba[3] == 255);
        assert!(rgba[4] < 15 && rgba[5] < 15 && rgba[6] < 15 && rgba[7] == 255);
    }

    #[test]
    fn bgra_strided_handles_bottom_up_negative_stride() {
        // 2x2 image, bottom-up (row 0 in buffer is bottom row of image).
        let buf = [
            10, 20, 30, 0, 40, 50, 60, 0, // bottom row (y=1)
            70, 80, 90, 0, 100, 110, 120, 0, // top row (y=0)
        ];
        let rgba = bgra_strided_to_rgba8(&buf, 2, 2, -8);
        // Top-left pixel (y=0, x=0) should be B=70,G=80,R=90 -> RGBA=(90,80,70,255).
        assert_eq!(&rgba[0..4], &[90, 80, 70, 255]);
        // Bottom-left pixel (y=1, x=0) should be B=10,G=20,R=30 -> RGBA=(30,20,10,255).
        assert_eq!(&rgba[8..12], &[30, 20, 10, 255]);
    }

    #[test]
    fn fit_video_frame_downscales_1080p_to_even_vga_bounds() {
        let src = vec![128u8; 1920 * 1080 * 4];
        let (w, h, out) = fit_video_frame_rgba(&src, 1920, 1080, 640, 480).unwrap();
        assert_eq!(w, 640);
        assert_eq!(h, 360);
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert_eq!(out.len(), w * h * 4);
    }
}
