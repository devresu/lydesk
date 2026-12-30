use lydesk_core::{CursorShape, MonitorInfo, Rect};
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug)]
pub struct CapturedFrameRef<'a> {
    pub width: u16,
    pub height: u16,
    pub bgra: &'a [u8],
    pub dirty_rects: Option<Vec<Rect>>,
    pub capture_us: u32,
    #[allow(dead_code)]
    pub backend: &'static str,
}

#[derive(Debug, Clone)]
pub struct CapturedCursor {
    pub x_norm: u16,
    pub y_norm: u16,
    pub visible: bool,
    pub shape_id: u32,
    pub shape: Option<CursorShape>,
}

#[cfg(windows)]
pub enum DxgiGpuFrame {
    /// Zero-copy GPU VRAM BGRA texture ready for direct D3D11 VideoProcessor -> H.264 encode.
    Texture {
        tex: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        width: u16,
        height: u16,
        capture_us: u32,
    },
    /// Desktop did not visually change since last frame (0 B/s idle).
    Unchanged,
    /// DXGI unavailable or needs initial GDI seed frame.
    FallbackToCpu,
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use windows::core::Interface;
    use windows::Win32::Foundation::{BOOL, HMODULE, LPARAM, POINT, RECT, TRUE};
    use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
        D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
        DXGI_OUTDUPL_MOVE_RECT,
    };
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
        GetDC, GetDIBits, GetMonitorInfoW, GetObjectW, ReleaseDC, SelectObject, BITMAP,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HMONITOR,
        MONITORINFOEXW, SRCCOPY,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, OpenProcessToken, SetThreadPriority,
        THREAD_PRIORITY_ABOVE_NORMAL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, ICONINFO,
    };

    pub fn boost_capture_thread_priority() {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }

    const MONITORINFOF_PRIMARY_FLAG: u32 = 1;

    pub fn is_process_elevated() -> bool {
        unsafe {
            let mut token = windows::Win32::Foundation::HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elev: TOKEN_ELEVATION = zeroed();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elev as *mut _ as *mut c_void),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = windows::Win32::Foundation::CloseHandle(token);
            ok && elev.TokenIsElevated != 0
        }
    }

    unsafe extern "system" fn enum_mon_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<MonitorInfo>);
        let mut info: MONITORINFOEXW = zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
            let rc = info.monitorInfo.rcMonitor;
            let w = (rc.right - rc.left).max(0) as u16;
            let h = (rc.bottom - rc.top).max(0) as u16;
            if w > 0 && h > 0 {
                let primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0;
                let end = info
                    .szDevice
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szDevice.len());
                let raw_name = String::from_utf16_lossy(&info.szDevice[..end]);
                let label = if primary {
                    format!("Display {} (Primary)", out.len() + 1)
                } else {
                    format!("Display {} ({raw_name})", out.len() + 1)
                };
                out.push(MonitorInfo {
                    index: out.len() as u16,
                    name: label,
                    width: w,
                    height: h,
                    x: rc.left,
                    y: rc.top,
                    primary,
                });
            }
        }
        TRUE
    }

    pub fn enumerate_monitors() -> Vec<MonitorInfo> {
        let mut list: Vec<MonitorInfo> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(
                HDC::default(),
                None,
                Some(enum_mon_cb),
                LPARAM(&mut list as *mut _ as isize),
            );
        }
        list.sort_by_key(|m| (!m.primary, m.x, m.y));
        for (idx, m) in list.iter_mut().enumerate() {
            m.index = idx as u16;
            if m.primary {
                m.name = format!("Display {} (Primary)", idx + 1);
            } else {
                m.name = format!("Display {}", idx + 1);
            }
        }
        list
    }

    /// RAII guard locking Windows timer resolution to 1 ms during 60 FPS capture sessions.
    pub struct HighResTimerGuard;
    impl HighResTimerGuard {
        pub fn acquire() -> Self {
            unsafe {
                let _ = timeBeginPeriod(1);
            }
            Self
        }
    }
    impl Drop for HighResTimerGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }

    struct DuplSession {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dupl: IDXGIOutputDuplication,
        staging: ID3D11Texture2D,
        last_gpu_bgra: ID3D11Texture2D,
        has_last_gpu: bool,
        width: u32,
        height: u32,
        rect_buf: Vec<u8>,
    }

    struct FrameReleaseGuard<'a>(&'a IDXGIOutputDuplication);
    impl Drop for FrameReleaseGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = self.0.ReleaseFrame();
            }
        }
    }

    impl DuplSession {
        fn create_for_monitor(target: &MonitorInfo) -> Result<Self, String> {
            unsafe {
                let factory: IDXGIFactory1 =
                    CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;

                let mut adapter_idx = 0u32;
                while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                    adapter_idx += 1;
                    let mut out_idx = 0u32;
                    while let Ok(output) = adapter.EnumOutputs(out_idx) {
                        out_idx += 1;
                        let Ok(desc) = output.GetDesc() else {
                            continue;
                        };
                        if !desc.AttachedToDesktop.as_bool() {
                            continue;
                        }
                        let rc = desc.DesktopCoordinates;
                        let matches = rc.left == target.x && rc.top == target.y;
                        if !matches {
                            continue;
                        }

                        let mut device: Option<ID3D11Device> = None;
                        let mut context: Option<ID3D11DeviceContext> = None;
                        let mut feature_level = D3D_FEATURE_LEVEL_11_0;
                        let mut res = D3D11CreateDevice(
                            &adapter,
                            D3D_DRIVER_TYPE_UNKNOWN,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            None,
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            Some(&mut feature_level),
                            Some(&mut context),
                        );
                        if res.is_err() {
                            res = D3D11CreateDevice(
                                &adapter,
                                D3D_DRIVER_TYPE_UNKNOWN,
                                HMODULE::default(),
                                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                None,
                                D3D11_SDK_VERSION,
                                Some(&mut device),
                                Some(&mut feature_level),
                                Some(&mut context),
                            );
                        }
                        if let Err(e) = res {
                            return Err(format!("D3D11CreateDevice failed: {e}"));
                        }
                        let device = device.ok_or("D3D11 device missing")?;
                        let context = context.ok_or("D3D11 context missing")?;
                        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                            let _ = mt.SetMultithreadProtected(true);
                        }

                        let output1: IDXGIOutput1 = output
                            .cast()
                            .map_err(|e| format!("IDXGIOutput1 cast failed: {e}"))?;
                        let dupl = output1
                            .DuplicateOutput(&device)
                            .map_err(|e| format!("DuplicateOutput failed: {e}"))?;

                        let width = (rc.right - rc.left).max(1) as u32;
                        let height = (rc.bottom - rc.top).max(1) as u32;

                        let staging_desc = D3D11_TEXTURE2D_DESC {
                            Width: width,
                            Height: height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_STAGING,
                            BindFlags: 0,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            MiscFlags: 0,
                        };
                        let mut staging: Option<ID3D11Texture2D> = None;
                        device
                            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                            .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
                        let staging = staging.ok_or("Staging texture missing")?;

                        // GPU VRAM copy texture so H.264 encodes zero-copy without holding DXGI ReleaseFrame
                        let gpu_bgra_desc = D3D11_TEXTURE2D_DESC {
                            Width: width,
                            Height: height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_DEFAULT,
                            BindFlags: 0,
                            CPUAccessFlags: 0,
                            MiscFlags: 0,
                        };
                        let mut last_gpu_bgra: Option<ID3D11Texture2D> = None;
                        device
                            .CreateTexture2D(&gpu_bgra_desc, None, Some(&mut last_gpu_bgra))
                            .map_err(|e| format!("CreateTexture2D gpu_bgra failed: {e}"))?;
                        let last_gpu_bgra = last_gpu_bgra.ok_or("GPU BGRA texture missing")?;

                        return Ok(Self {
                            device,
                            context,
                            dupl,
                            staging,
                            last_gpu_bgra,
                            has_last_gpu: false,
                            width,
                            height,
                            rect_buf: vec![0u8; 64 * size_of::<RECT>()],
                        });
                    }
                }
                Err("Monitor not found on DXGI adapters".into())
            }
        }

        /// Zero-copy GPU VRAM capture: copies DXGI desktop texture inside VRAM (`~0.08 ms`)
        /// and immediately releases DXGI frame so DWM never stalls and CPU reads 0 bytes!
        fn capture_gpu_only(
            &mut self,
            timeout_ms: u32,
            force_keyframe: bool,
        ) -> Result<Option<(ID3D11Texture2D, u32)>, DxgiFailure> {
            let t0 = Instant::now();
            unsafe {
                let mut info: DXGI_OUTDUPL_FRAME_INFO = zeroed();
                let mut resource = None;
                let hr = self
                    .dupl
                    .AcquireNextFrame(timeout_ms, &mut info, &mut resource);
                if let Err(e) = hr {
                    if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                        if force_keyframe && self.has_last_gpu {
                            let cap_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
                            return Ok(Some((self.last_gpu_bgra.clone(), cap_us)));
                        }
                        return Ok(None);
                    }
                    if e.code() == DXGI_ERROR_ACCESS_LOST {
                        return Err(DxgiFailure::AccessLost);
                    }
                    return Err(DxgiFailure::Other(format!("AcquireNextFrame: {e}")));
                }

                let _guard = FrameReleaseGuard(&self.dupl);

                if info.LastPresentTime == 0 {
                    if force_keyframe && self.has_last_gpu {
                        let cap_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
                        return Ok(Some((self.last_gpu_bgra.clone(), cap_us)));
                    }
                    return Ok(None);
                }

                let Some(res) = resource else {
                    return Ok(None);
                };
                let tex: ID3D11Texture2D = res
                    .cast()
                    .map_err(|e| DxgiFailure::Other(format!("Texture2D cast: {e}")))?;

                self.context.CopyResource(&self.last_gpu_bgra, &tex);
                self.has_last_gpu = true;
                let capture_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
                Ok(Some((self.last_gpu_bgra.clone(), capture_us)))
            }
        }

        fn capture(
            &mut self,
            timeout_ms: u32,
            bgra_out: &mut Vec<u8>,
            force_full_copy: bool,
        ) -> Result<Option<(Option<Vec<Rect>>, u32)>, DxgiFailure> {
            let t0 = Instant::now();
            unsafe {
                let mut info: DXGI_OUTDUPL_FRAME_INFO = zeroed();
                let mut resource = None;
                let hr = self
                    .dupl
                    .AcquireNextFrame(timeout_ms, &mut info, &mut resource);
                if let Err(e) = hr {
                    if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                        return Ok(None);
                    }
                    if e.code() == DXGI_ERROR_ACCESS_LOST {
                        return Err(DxgiFailure::AccessLost);
                    }
                    return Err(DxgiFailure::Other(format!("AcquireNextFrame: {e}")));
                }

                let _guard = FrameReleaseGuard(&self.dupl);

                // If only pointer moved and no desktop image changed, report no frame change.
                if info.LastPresentTime == 0 {
                    return Ok(None);
                }

                let dirty_rects = read_dirty_rects(
                    &self.dupl,
                    &mut self.rect_buf,
                    self.width,
                    self.height,
                    &info,
                );
                let Some(res) = resource else {
                    return Ok(None);
                };
                let tex: ID3D11Texture2D = res
                    .cast()
                    .map_err(|e| DxgiFailure::Other(format!("Texture2D cast: {e}")))?;

                let row_bytes = (self.width as usize) * 4;
                let total = row_bytes * (self.height as usize);
                let buffer_fresh = bgra_out.len() != total;
                if buffer_fresh {
                    bgra_out.resize(total, 255);
                }

                // GPU partial region copy: ONLY when dirty_rects exist, no move_rects occurred,
                // rect count is small, and buffer is already seeded. Otherwise full CopyResource
                // guarantees zero missing/black regions on scrolled or moved windows!
                let used_partial_gpu = if !force_full_copy && !buffer_fresh {
                    if let Some(ref rects) = dirty_rects {
                        if !rects.is_empty() && rects.len() <= 20 {
                            for r in rects {
                                let bx = D3D11_BOX {
                                    left: r.x.min(self.width),
                                    top: r.y.min(self.height),
                                    front: 0,
                                    right: (r.x + r.w).min(self.width),
                                    bottom: (r.y + r.h).min(self.height),
                                    back: 1,
                                };
                                if bx.right > bx.left && bx.bottom > bx.top {
                                    self.context.CopySubresourceRegion(
                                        &self.staging,
                                        0,
                                        bx.left,
                                        bx.top,
                                        0,
                                        &tex,
                                        0,
                                        Some(&bx),
                                    );
                                }
                            }
                            true
                        } else {
                            self.context.CopyResource(&self.staging, &tex);
                            false
                        }
                    } else {
                        self.context.CopyResource(&self.staging, &tex);
                        false
                    }
                } else {
                    self.context.CopyResource(&self.staging, &tex);
                    false
                };

                let mut mapped: D3D11_MAPPED_SUBRESOURCE = zeroed();
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| DxgiFailure::Other(format!("Map staging: {e}")))?;

                let src_base = mapped.pData as *const u8;
                let pitch = mapped.RowPitch as usize;

                // Copy ONLY hardware dirty rectangles when we actually did a partial GPU copy
                // (with zero move rects and an already-seeded bgra_out).
                if used_partial_gpu {
                    if let Some(ref rects) = dirty_rects {
                        for r in rects {
                            let x_off = (r.x as usize) * 4;
                            let copy_len = (r.w as usize) * 4;
                            for y in (r.y as usize)..((r.y + r.h) as usize).min(self.height as usize) {
                                let src_ptr = src_base.add(y * pitch + x_off);
                                let dst_ptr = bgra_out.as_mut_ptr().add(y * row_bytes + x_off);
                                std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, copy_len);
                            }
                        }
                        self.context.Unmap(&self.staging, 0);
                        let capture_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
                        return Ok(Some((dirty_rects, capture_us)));
                    }
                }

                for y in 0..(self.height as usize) {
                    let src_row = src_base.add(y * pitch);
                    let dst_row = bgra_out.as_mut_ptr().add(y * row_bytes);
                    std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
                }

                self.context.Unmap(&self.staging, 0);
                let capture_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
                Ok(Some((dirty_rects, capture_us)))
            }
        }
    }

    unsafe fn read_dirty_rects(
        dupl: &IDXGIOutputDuplication,
        rect_buf: &mut Vec<u8>,
        width: u32,
        height: u32,
        info: &DXGI_OUTDUPL_FRAME_INFO,
    ) -> Option<Vec<Rect>> {
        if info.TotalMetadataBufferSize == 0 {
            return None;
        }
        let buf_need = info.TotalMetadataBufferSize as usize;
        if rect_buf.len() < buf_need {
            rect_buf.resize(buf_need, 0);
        }
        // Check MoveRects FIRST: if any desktop region moved or scrolled, return None so
        // capture() performs a full CopyResource (eliminates black/stale moved-window streaks!).
        let mut move_needed = 0u32;
        let move_res = dupl.GetFrameMoveRects(
            rect_buf.len() as u32,
            rect_buf.as_mut_ptr() as *mut DXGI_OUTDUPL_MOVE_RECT,
            &mut move_needed,
        );
        if move_res.is_err() || move_needed > 0 {
            return None;
        }

        let mut needed = 0u32;
        let ok = dupl
            .GetFrameDirtyRects(
                rect_buf.len() as u32,
                rect_buf.as_mut_ptr() as *mut RECT,
                &mut needed,
            )
            .is_ok();
        if !ok || needed == 0 {
            return None;
        }
        let count = (needed as usize) / size_of::<RECT>();
        let rects_slice =
            std::slice::from_raw_parts(rect_buf.as_ptr() as *const RECT, count);
        let mut out = Vec::with_capacity(count);
        for r in rects_slice {
            let x0 = r.left.max(0) as u32;
            let y0 = r.top.max(0) as u32;
            let x1 = r.right.max(0).min(width as i32) as u32;
            let y1 = r.bottom.max(0).min(height as i32) as u32;
            if x1 > x0 && y1 > y0 {
                out.push(Rect {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                });
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    enum DxgiFailure {
        AccessLost,
        #[allow(dead_code)]
        Other(String),
    }

    struct GdiSession {
        mem_dc: HDC,
        bmp: HBITMAP,
        old_obj: windows::Win32::Graphics::Gdi::HGDIOBJ,
        bits: *mut u8,
        width: i32,
        height: i32,
    }

    impl GdiSession {
        fn new(width: i32, height: i32) -> Result<Self, String> {
            unsafe {
                let screen_dc = GetDC(windows::Win32::Foundation::HWND::default());
                let mem_dc = CreateCompatibleDC(screen_dc);
                if mem_dc.0.is_null() {
                    let _ = ReleaseDC(windows::Win32::Foundation::HWND::default(), screen_dc);
                    return Err("CreateCompatibleDC failed".into());
                }
                let mut bi: BITMAPINFO = zeroed();
                bi.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..zeroed()
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let bmp = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0)
                    .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
                let old_obj = SelectObject(mem_dc, bmp);
                let _ = ReleaseDC(windows::Win32::Foundation::HWND::default(), screen_dc);
                if bits.is_null() {
                    SelectObject(mem_dc, old_obj);
                    let _ = DeleteObject(bmp);
                    let _ = DeleteDC(mem_dc);
                    return Err("GDI DIB bits pointer null".into());
                }
                Ok(Self {
                    mem_dc,
                    bmp,
                    old_obj,
                    bits: bits as *mut u8,
                    width,
                    height,
                })
            }
        }

        fn capture_zero_copy(&mut self, mon: &MonitorInfo) -> Result<(&[u8], u32), String> {
            let t0 = Instant::now();
            unsafe {
                let screen_dc = GetDC(windows::Win32::Foundation::HWND::default());
                let ok = BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.width,
                    self.height,
                    screen_dc,
                    mon.x,
                    mon.y,
                    SRCCOPY,
                );
                let _ = ReleaseDC(windows::Win32::Foundation::HWND::default(), screen_dc);
                ok.map_err(|e| format!("GDI BitBlt failed: {e}"))?;
                let len = (self.width as usize) * (self.height as usize) * 4;
                let slice = std::slice::from_raw_parts(self.bits as *const u8, len);
                Ok((slice, t0.elapsed().as_micros().min(u32::MAX as u128) as u32))
            }
        }
    }

    impl Drop for GdiSession {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.bmp);
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }

    pub struct ScreenCapturer {
        monitor: MonitorInfo,
        force_gdi: bool,
        dxgi: Option<DuplSession>,
        dxgi_backoff: u32,
        gdi: Option<GdiSession>,
        bgra_buf: Vec<u8>,
        cursor_cache: HashMap<usize, u32>,
        next_shape_id: u32,
        last_cursor_pos: (u16, u16, bool, u32),
        need_first_frame: bool,
    }

    impl ScreenCapturer {
        #[cfg(test)]
        pub fn new(monitor: MonitorInfo) -> Self {
            Self::new_with_mode(monitor, false)
        }

        pub fn new_with_mode(monitor: MonitorInfo, force_gdi: bool) -> Self {
            let dxgi = if force_gdi {
                None
            } else {
                DuplSession::create_for_monitor(&monitor).ok()
            };
            Self {
                monitor,
                force_gdi,
                dxgi,
                dxgi_backoff: 0,
                gdi: None,
                bgra_buf: Vec::new(),
                cursor_cache: HashMap::new(),
                next_shape_id: 1,
                last_cursor_pos: (0, 0, false, 0),
                need_first_frame: true,
            }
        }

        pub fn set_monitor(&mut self, monitor: MonitorInfo) {
            self.monitor = monitor;
            self.dxgi = if self.force_gdi {
                None
            } else {
                DuplSession::create_for_monitor(&self.monitor).ok()
            };
            self.dxgi_backoff = 0;
            self.gdi = None;
            self.bgra_buf = Vec::new();
            self.need_first_frame = true;
        }

        pub fn active_backend(&self) -> &'static str {
            if self.dxgi.is_some() {
                "DXGI"
            } else {
                "GDI"
            }
        }

        /// Returns shared references to DXGI's D3D11 device & context for zero-copy GPU H.264 encode.
        pub fn shared_d3d11(&self) -> Option<(ID3D11Device, ID3D11DeviceContext)> {
            self.dxgi
                .as_ref()
                .map(|d| (d.device.clone(), d.context.clone()))
        }

        /// Attempts a pure zero-copy GPU VRAM capture via DXGI Desktop Duplication.
        pub fn capture_dxgi_gpu_frame(
            &mut self,
            timeout_ms: u32,
            force_keyframe: bool,
        ) -> DxgiGpuFrame {
            if !self.force_gdi && self.dxgi.is_none() {
                if self.dxgi_backoff == 0 {
                    if let Ok(session) = DuplSession::create_for_monitor(&self.monitor) {
                        self.dxgi = Some(session);
                        self.gdi = None;
                        self.need_first_frame = true;
                    } else {
                        self.dxgi_backoff = 90;
                    }
                } else {
                    self.dxgi_backoff -= 1;
                }
            }

            let Some(ref mut dxgi) = self.dxgi else {
                return DxgiGpuFrame::FallbackToCpu;
            };

            let need_frame = self.need_first_frame || force_keyframe;
            match dxgi.capture_gpu_only(timeout_ms, need_frame) {
                Ok(Some((tex, capture_us))) => {
                    self.need_first_frame = false;
                    DxgiGpuFrame::Texture {
                        tex,
                        width: dxgi.width as u16,
                        height: dxgi.height as u16,
                        capture_us,
                    }
                }
                Ok(None) => {
                    if need_frame {
                        DxgiGpuFrame::FallbackToCpu
                    } else {
                        DxgiGpuFrame::Unchanged
                    }
                }
                Err(DxgiFailure::AccessLost) | Err(DxgiFailure::Other(_)) => {
                    self.dxgi = None;
                    self.dxgi_backoff = 45;
                    DxgiGpuFrame::FallbackToCpu
                }
            }
        }

        #[cfg(test)]
        pub fn capture_frame(
            &mut self,
            timeout_ms: u32,
        ) -> Result<Option<CapturedFrameRef<'_>>, String> {
            self.capture_frame_ex(timeout_ms, false)
        }

        pub fn capture_frame_ex(
            &mut self,
            timeout_ms: u32,
            force_full: bool,
        ) -> Result<Option<CapturedFrameRef<'_>>, String> {
            // Try DXGI first unless user forced GDI.
            if !self.force_gdi && self.dxgi.is_none() {
                if self.dxgi_backoff == 0 {
                    if let Ok(session) = DuplSession::create_for_monitor(&self.monitor) {
                        self.dxgi = Some(session);
                        self.gdi = None;
                        self.need_first_frame = true;
                    } else {
                        self.dxgi_backoff = 90;
                    }
                } else {
                    self.dxgi_backoff -= 1;
                }
            }

            if let Some(ref mut dxgi) = self.dxgi {
                let need_full = self.need_first_frame || force_full;
                match dxgi.capture(timeout_ms, &mut self.bgra_buf, need_full) {
                    Ok(Some((dirty, capture_us))) => {
                        let dirty_rects = if need_full {
                            self.need_first_frame = false;
                            None
                        } else {
                            dirty
                        };
                        return Ok(Some(CapturedFrameRef {
                            width: dxgi.width as u16,
                            height: dxgi.height as u16,
                            bgra: &self.bgra_buf,
                            dirty_rects,
                            capture_us,
                            backend: "DXGI",
                        }));
                    }
                    Ok(None) => {
                        if !need_full {
                            return Ok(None);
                        }
                        // On initial connect with static desktop, grab 1 frame via GDI immediately.
                    }
                    Err(DxgiFailure::AccessLost) | Err(DxgiFailure::Other(_)) => {
                        self.dxgi = None;
                        self.dxgi_backoff = 45;
                    }
                }
            }

            // Zero-copy GDI BitBlt fallback (reads straight from DIB section, saves ~6 MB + memcpy!)
            let w = self.monitor.width.max(1) as i32;
            let h = self.monitor.height.max(1) as i32;
            if self
                .gdi
                .as_ref()
                .map(|g| g.width != w || g.height != h)
                .unwrap_or(true)
            {
                self.gdi = Some(GdiSession::new(w, h)?);
                self.bgra_buf = Vec::new();
            }
            let gdi = self.gdi.as_mut().unwrap();
            let (slice, capture_us) = gdi.capture_zero_copy(&self.monitor)?;
            self.need_first_frame = false;
            Ok(Some(CapturedFrameRef {
                width: w as u16,
                height: h as u16,
                bgra: slice,
                dirty_rects: None,
                capture_us,
                backend: "GDI",
            }))
        }

        pub fn capture_cursor(&mut self) -> Option<CapturedCursor> {
            unsafe {
                let mut ci: CURSORINFO = zeroed();
                ci.cbSize = size_of::<CURSORINFO>() as u32;
                if GetCursorInfo(&mut ci).is_err() {
                    return None;
                }
                let pt: POINT = ci.ptScreenPos;
                let inside = pt.x >= self.monitor.x
                    && pt.x < self.monitor.x + self.monitor.width as i32
                    && pt.y >= self.monitor.y
                    && pt.y < self.monitor.y + self.monitor.height as i32;
                let visible = (ci.flags.0 & CURSOR_SHOWING.0) != 0 && inside;
                let rx = (pt.x - self.monitor.x).clamp(0, self.monitor.width.max(1) as i32 - 1);
                let ry = (pt.y - self.monitor.y).clamp(0, self.monitor.height.max(1) as i32 - 1);
                let x_norm = ((rx as f64 / (self.monitor.width.max(2) as f64 - 1.0)) * 65535.0)
                    .round()
                    .clamp(0.0, 65535.0) as u16;
                let y_norm = ((ry as f64 / (self.monitor.height.max(2) as f64 - 1.0)) * 65535.0)
                    .round()
                    .clamp(0.0, 65535.0) as u16;

                let handle_key = ci.hCursor.0 as usize;
                let (shape_id, shape) = if handle_key == 0 || !visible {
                    (0u32, None)
                } else if let Some(&id) = self.cursor_cache.get(&handle_key) {
                    (id, None)
                } else if let Some(extracted) = extract_cursor_rgba(ci.hCursor) {
                    let id = self.next_shape_id;
                    self.next_shape_id = self.next_shape_id.wrapping_add(1).max(1);
                    if self.cursor_cache.len() > 64 {
                        self.cursor_cache.clear();
                    }
                    self.cursor_cache.insert(handle_key, id);
                    (id, Some(extracted))
                } else {
                    (0u32, None)
                };

                let cur = (x_norm, y_norm, visible, shape_id);
                if cur == self.last_cursor_pos && shape.is_none() {
                    return None;
                }
                self.last_cursor_pos = cur;
                Some(CapturedCursor {
                    x_norm,
                    y_norm,
                    visible,
                    shape_id,
                    shape,
                })
            }
        }
    }

    unsafe fn extract_cursor_rgba(
        hcursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
    ) -> Option<CursorShape> {
        let mut ii: ICONINFO = zeroed();
        if GetIconInfo(hcursor, &mut ii).is_err() {
            return None;
        }
        let result = (|| -> Option<CursorShape> {
            let screen_dc = GetDC(windows::Win32::Foundation::HWND::default());
            let mut bm: BITMAP = zeroed();
            let shape = if !ii.hbmColor.0.is_null() {
                if GetObjectW(
                    ii.hbmColor,
                    size_of::<BITMAP>() as i32,
                    Some(&mut bm as *mut _ as *mut c_void),
                ) == 0
                {
                    return None;
                }
                let w = bm.bmWidth.clamp(1, 128) as usize;
                let h = bm.bmHeight.clamp(1, 128) as usize;
                let mut bi: BITMAPINFO = zeroed();
                bi.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..zeroed()
                };
                let mut bgra = vec![0u8; w * h * 4];
                let got = GetDIBits(
                    screen_dc,
                    ii.hbmColor,
                    0,
                    h as u32,
                    Some(bgra.as_mut_ptr() as *mut c_void),
                    &mut bi,
                    DIB_RGB_COLORS,
                );
                if got == 0 {
                    return None;
                }
                let any_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0);
                let mut rgba = Vec::with_capacity(w * h * 4);
                for p in bgra.chunks_exact(4) {
                    rgba.push(p[2]);
                    rgba.push(p[1]);
                    rgba.push(p[0]);
                    rgba.push(if any_alpha { p[3] } else { 255 });
                }
                Some(CursorShape {
                    width: w as u16,
                    height: h as u16,
                    hotspot_x: ii.xHotspot.min(w as u32) as u16,
                    hotspot_y: ii.yHotspot.min(h as u32) as u16,
                    rgba,
                })
            } else {
                // Monochrome cursor (fallback: use crisp default arrow drawn client-side)
                None
            };
            let _ = ReleaseDC(windows::Win32::Foundation::HWND::default(), screen_dc);
            shape
        })();

        if !ii.hbmMask.0.is_null() {
            let _ = DeleteObject(ii.hbmMask);
        }
        if !ii.hbmColor.0.is_null() {
            let _ = DeleteObject(ii.hbmColor);
        }
        result
    }
}

#[cfg(windows)]
pub use win_impl::{
    boost_capture_thread_priority, enumerate_monitors, is_process_elevated, HighResTimerGuard,
    ScreenCapturer,
};

#[cfg(not(windows))]
pub fn boost_capture_thread_priority() {}

#[cfg(not(windows))]
pub struct HighResTimerGuard;
#[cfg(not(windows))]
impl HighResTimerGuard {
    pub fn acquire() -> Self {
        Self
    }
}

#[cfg(not(windows))]
pub fn is_process_elevated() -> bool {
    false
}

#[cfg(not(windows))]
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    vec![MonitorInfo {
        index: 0,
        name: "Display 1 (Primary)".into(),
        width: 1280,
        height: 720,
        x: 0,
        y: 0,
        primary: true,
    }]
}

#[cfg(not(windows))]
pub struct ScreenCapturer;
#[cfg(not(windows))]
impl ScreenCapturer {
    pub fn new(_m: MonitorInfo) -> Self {
        Self
    }
    pub fn set_monitor(&mut self, _m: MonitorInfo) {}
    pub fn active_backend(&self) -> &'static str {
        "NONE"
    }
    pub fn capture_frame<'a>(
        &'a mut self,
        timeout_ms: u32,
    ) -> Result<Option<CapturedFrameRef<'a>>, String> {
        let _ = timeout_ms;
        Err("Screen capture is only supported on Windows".into())
    }
    pub fn capture_cursor(&mut self) -> Option<CapturedCursor> {
        None
    }
}
