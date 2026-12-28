#[cfg(windows)]
mod win_curtain {
    use std::ffi::c_void;
    use std::mem::zeroed;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread::JoinHandle;
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
        SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER,
        FW_NORMAL, PAINTSTRUCT, TRANSPARENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage, RegisterClassW, ShowWindow,
        SetWindowDisplayAffinity, TranslateMessage, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_PAINT,
        WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT, WS_POPUP, WINDOW_DISPLAY_AFFINITY,
    };
    use windows::Win32::UI::WindowsAndMessaging::SetLayeredWindowAttributes;
    use windows::Win32::UI::WindowsAndMessaging::LWA_ALPHA;

    const WDA_EXCLUDEFROMCAPTURE_VAL: u32 = 0x0000_0011;

    unsafe extern "system" fn curtain_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = zeroed();
                let _ = GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(COLORREF(0x0000_0000));
                let _ = FillRect(hdc, &rc, brush);
                let _ = DeleteObject(brush);

                // Subtle dim message so the physical desk owner knows why the screen is dark
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, COLORREF(0x0036_3636)); // subtle muted charcoal
                let font = CreateFontW(
                    22,
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    w!("Segoe UI"),
                );
                let old_font = SelectObject(hdc, font);
                let text = w!("Screen hidden by LyDesk  ·  Press Ctrl+Alt+Shift+Q to restore");
                let mut wide: Vec<u16> = text.as_wide().to_vec();
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
                );
                SelectObject(hdc, old_font);
                let _ = DeleteObject(font);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub struct PrivacyCurtain {
        hwnd: Arc<AtomicIsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl PrivacyCurtain {
        pub fn activate() -> Result<Self, String> {
            let hwnd_slot = Arc::new(AtomicIsize::new(0));
            let hwnd_child = hwnd_slot.clone();
            let (tx, rx) = mpsc::channel::<Result<(), String>>();

            let handle = std::thread::Builder::new()
                .name("lydesk-curtain".into())
                .spawn(move || unsafe {
                    let class_name = w!("LyDeskPrivacyCurtain");
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(curtain_wnd_proc),
                        hInstance: HINSTANCE::default(),
                        lpszClassName: class_name,
                        ..zeroed()
                    };
                    let _ = RegisterClassW(&wc);

                    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

                    let ex_style = WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW
                        | WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_NOACTIVATE;

                    let hwnd_res = CreateWindowExW(
                        ex_style,
                        class_name,
                        w!("LyDesk Privacy Curtain"),
                        WS_POPUP,
                        vx,
                        vy,
                        vw,
                        vh,
                        HWND::default(),
                        None,
                        HINSTANCE::default(),
                        None::<*const c_void>,
                    );

                    let hwnd = match hwnd_res {
                        Ok(h) if !h.0.is_null() => h,
                        _ => {
                            let _ = tx.send(Err("Failed to create privacy curtain window".into()));
                            return;
                        }
                    };

                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);

                    // CRITICAL: exclude curtain from DXGI/GDI screen capture so the remote viewer
                    // keeps seeing the full desktop while the physical monitor goes black!
                    if SetWindowDisplayAffinity(
                        hwnd,
                        WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE_VAL),
                    )
                    .is_err()
                    {
                        let _ = DestroyWindow(hwnd);
                        let _ = tx.send(Err(
                            "Windows 10 2004+ or Windows 11 is required for capture-excluded screen hiding"
                                .into(),
                        ));
                        return;
                    }

                    hwnd_child.store(hwnd.0 as isize, Ordering::SeqCst);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = tx.send(Ok(()));

                    let mut msg: MSG = zeroed();
                    while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    hwnd_child.store(0, Ordering::SeqCst);
                })
                .map_err(|e| format!("Failed to spawn curtain thread: {e}"))?;

            match rx.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(Self {
                    hwnd: hwnd_slot,
                    thread: Some(handle),
                }),
                Ok(Err(e)) => {
                    let _ = handle.join();
                    Err(e)
                }
                Err(_) => Err("Timed out initializing privacy curtain".into()),
            }
        }
    }

    impl Drop for PrivacyCurtain {
        fn drop(&mut self) {
            let raw = self.hwnd.load(Ordering::SeqCst);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut c_void), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(windows)]
pub use win_curtain::PrivacyCurtain;

#[cfg(not(windows))]
pub struct PrivacyCurtain;
#[cfg(not(windows))]
impl PrivacyCurtain {
    pub fn activate() -> Result<Self, String> {
        Err("Host screen hiding is only supported on Windows 10 2004+ / Windows 11".into())
    }
}
