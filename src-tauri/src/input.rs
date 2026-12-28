use lydesk_core::{InputEvent, MonitorInfo, MouseButtonKind};
use std::collections::HashSet;

#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    VIRTUAL_KEY,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct HeldKey {
    vk: u16,
    scan: u16,
    extended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HeldButton {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

/// Safe Windows input injector that tracks all pressed keys/buttons and releases
/// them automatically on disconnect so the host never gets stuck with modifier keys held.
#[derive(Default)]
pub struct InputInjector {
    held_keys: HashSet<HeldKey>,
    held_buttons: HashSet<HeldButton>,
}

impl InputInjector {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(windows)]
    fn map_to_virtual_desktop(x_norm: u16, y_norm: u16, monitor: &MonitorInfo) -> (i32, i32) {
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

            let mon_x = monitor.x as f64 + (x_norm as f64 / 65535.0) * (monitor.width.max(1) as f64 - 1.0);
            let mon_y = monitor.y as f64 + (y_norm as f64 / 65535.0) * (monitor.height.max(1) as f64 - 1.0);

            let abs_x = (((mon_x - vx as f64) * 65535.0) / (vw - 1).max(1) as f64)
                .round()
                .clamp(0.0, 65535.0) as i32;
            let abs_y = (((mon_y - vy as f64) * 65535.0) / (vh - 1).max(1) as f64)
                .round()
                .clamp(0.0, 65535.0) as i32;
            (abs_x, abs_y)
        }
    }

    #[cfg(windows)]
    pub fn apply(&mut self, event: InputEvent, monitor: &MonitorInfo) -> Result<(), String> {
        match event {
            InputEvent::MouseMove { x_norm, y_norm } => {
                let (dx, dy) = Self::map_to_virtual_desktop(x_norm, y_norm, monitor);
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx,
                            dy,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send_one(input)
            }
            InputEvent::MouseButton {
                button,
                down,
                x_norm,
                y_norm,
            } => {
                let (dx, dy) = Self::map_to_virtual_desktop(x_norm, y_norm, monitor);
                let (flag, mouse_data, tracked) = match (button, down) {
                    (MouseButtonKind::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0u32, HeldButton::Left),
                    (MouseButtonKind::Left, false) => (MOUSEEVENTF_LEFTUP, 0, HeldButton::Left),
                    (MouseButtonKind::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0, HeldButton::Right),
                    (MouseButtonKind::Right, false) => (MOUSEEVENTF_RIGHTUP, 0, HeldButton::Right),
                    (MouseButtonKind::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0, HeldButton::Middle),
                    (MouseButtonKind::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0, HeldButton::Middle),
                    (MouseButtonKind::X1, true) => (MOUSEEVENTF_XDOWN, 1, HeldButton::X1),
                    (MouseButtonKind::X1, false) => (MOUSEEVENTF_XUP, 1, HeldButton::X1),
                    (MouseButtonKind::X2, true) => (MOUSEEVENTF_XDOWN, 2, HeldButton::X2),
                    (MouseButtonKind::X2, false) => (MOUSEEVENTF_XUP, 2, HeldButton::X2),
                };
                if down {
                    self.held_buttons.insert(tracked);
                } else {
                    self.held_buttons.remove(&tracked);
                }
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx,
                            dy,
                            mouseData: mouse_data,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK
                                | flag,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send_one(input)
            }
            InputEvent::MouseWheel { delta_x, delta_y } => {
                if delta_y != 0 {
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: delta_y as i32 as u32,
                                dwFlags: MOUSEEVENTF_WHEEL,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    send_one(input)?;
                }
                if delta_x != 0 {
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: delta_x as i32 as u32,
                                dwFlags: MOUSEEVENTF_HWHEEL,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    send_one(input)?;
                }
                Ok(())
            }
            InputEvent::Key {
                vk,
                scan,
                extended,
                down,
            } => {
                let resolved_scan = if scan != 0 {
                    scan
                } else {
                    unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
                };
                let key_id = HeldKey {
                    vk,
                    scan: resolved_scan,
                    extended,
                };
                if down {
                    self.held_keys.insert(key_id);
                } else {
                    self.held_keys.remove(&key_id);
                }
                let mut flags = windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0);
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                let input = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(vk),
                            wScan: resolved_scan,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send_one(input)
            }
            InputEvent::ReleaseAll => {
                self.release_all();
                Ok(())
            }
        }
    }

    #[cfg(windows)]
    pub fn release_all(&mut self) {
        for btn in self.held_buttons.drain() {
            let (flag, data) = match btn {
                HeldButton::Left => (MOUSEEVENTF_LEFTUP, 0),
                HeldButton::Right => (MOUSEEVENTF_RIGHTUP, 0),
                HeldButton::Middle => (MOUSEEVENTF_MIDDLEUP, 0),
                HeldButton::X1 => (MOUSEEVENTF_XUP, 1),
                HeldButton::X2 => (MOUSEEVENTF_XUP, 2),
            };
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: data,
                        dwFlags: flag,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let _ = send_one(input);
        }
        for key in self.held_keys.drain() {
            let mut flags = KEYEVENTF_KEYUP;
            if key.extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(key.vk),
                        wScan: key.scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let _ = send_one(input);
        }
    }

    #[cfg(not(windows))]
    pub fn apply(&mut self, _event: InputEvent, _monitor: &MonitorInfo) -> Result<(), String> {
        Err("Input injection is only implemented on Windows".into())
    }

    #[cfg(not(windows))]
    pub fn release_all(&mut self) {}
}

impl Drop for InputInjector {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(windows)]
fn send_one(input: INPUT) -> Result<(), String> {
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        Err("Input blocked (elevated window or secure desktop active)".into())
    } else {
        Ok(())
    }
}
