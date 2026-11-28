//! Low-level keyboard hook and SendInput engine for Windows.

#[cfg(windows)]
pub mod win {
    use crate::config::{SwitchShortcut, WinConfig};
    use rustype_core::telex::{Config as CoreConfig, Telex};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// Posted to the notify window when the engine changed a setting from the hook
    /// (for example the Ctrl+Shift or Alt+Z shortcut), so the window can save it and update the tray.
    pub const WM_CONFIG_CHANGED: u32 = WM_APP + 1;

    /// Tag stored in `dwExtraInfo` of every INPUT this engine sends. The hook skips events
    /// carrying this tag so our own output never re-enters the engine. Events injected by
    /// other software (AutoHotkey, on-screen keyboards, ...) carry a different value and are processed.
    const RUSTYPE_INPUT_MARKER: usize = 0x5255_5354; // "RUST"

    #[derive(Clone, Copy)]
    struct SendHHook(HHOOK);
    unsafe impl Send for SendHHook {}

    static HOOK_HANDLES: Mutex<Vec<SendHHook>> = Mutex::new(Vec::new());
    static ENGINE: Mutex<Option<HookEngine>> = Mutex::new(None);
    static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);
    pub static RUNNING: AtomicBool = AtomicBool::new(true);

    pub struct HookEngine {
        pub telex: Telex,
        pub config: WinConfig,
        ctrl_down: bool,
        shift_down: bool,
        alt_down: bool,
        /// True while Ctrl and Shift are both held and no other key has been pressed since.
        chord_candidate: bool,
        /// Foreground window seen on the previous key event; a change resets composition.
        last_foreground: isize,
    }

    impl HookEngine {
        pub fn new(config: WinConfig) -> Self {
            let core_cfg = CoreConfig {
                modern_orthography: config.modern_orthography,
                auto_restore_english: config.auto_restore_english,
                input_method: config.input_method,
                ..Default::default()
            };
            Self {
                telex: Telex::new(core_cfg),
                config,
                ctrl_down: false,
                shift_down: false,
                alt_down: false,
                chord_candidate: false,
                last_foreground: 0,
            }
        }

        pub fn reload_config(&mut self, config: WinConfig) {
            self.config = config.clone();
            self.telex.cfg.modern_orthography = config.modern_orthography;
            self.telex.cfg.auto_restore_english = config.auto_restore_english;
            self.telex.cfg.input_method = config.input_method;
        }

        pub fn toggle_enabled(&mut self) -> bool {
            self.config.enabled = !self.config.enabled;
            self.telex.reset();
            self.config.enabled
        }
    }

    /// Registers the window that receives `WM_CONFIG_CHANGED` notifications.
    pub fn set_notify_window(hwnd: HWND) {
        NOTIFY_HWND.store(hwnd as isize, Ordering::Relaxed);
    }

    /// Returns a copy of the engine's current configuration.
    pub fn snapshot_config() -> Option<WinConfig> {
        let lock = ENGINE.lock().ok()?;
        lock.as_ref().map(|engine| engine.config.clone())
    }

    /// Applies `change` to the engine's configuration, resets composition and returns the new configuration.
    pub fn modify_config(change: impl FnOnce(&mut WinConfig)) -> Option<WinConfig> {
        let mut lock = ENGINE.lock().ok()?;
        let engine = lock.as_mut()?;
        let mut cfg = engine.config.clone();
        change(&mut cfg);
        engine.reload_config(cfg.clone());
        engine.telex.reset();
        Some(cfg)
    }

    fn notify_config_changed() {
        let hwnd = NOTIFY_HWND.load(Ordering::Relaxed);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_CONFIG_CHANGED, 0, 0);
            }
        }
    }

    /// Low-level keyboard hook callback procedure.
    ///
    /// # Safety
    /// `l_param` must be a valid pointer to a `KBDLLHOOKSTRUCT` as passed by the OS hook subsystem.
    pub unsafe extern "system" fn low_level_keyboard_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code != HC_ACTION as i32 {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        }

        let kbd = *(l_param as *const KBDLLHOOKSTRUCT);

        // Skip only our own SendInput output (tagged with RUSTYPE_INPUT_MARKER) to prevent
        // recursive loops. Other injected events are processed like physical key presses.
        if kbd.dwExtraInfo == RUSTYPE_INPUT_MARKER {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        }

        let msg = w_param as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

        let mut lock = ENGINE.lock().unwrap();
        let Some(engine) = lock.as_mut() else {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        };

        // Switching to another window ends any composition in progress.
        let foreground = GetForegroundWindow() as isize;
        if foreground != engine.last_foreground {
            engine.last_foreground = foreground;
            engine.telex.reset();
        }

        let vk = kbd.vkCode;
        let is_ctrl = matches!(vk as u16, VK_LCONTROL | VK_RCONTROL | VK_CONTROL);
        let is_shift = matches!(vk as u16, VK_LSHIFT | VK_RSHIFT | VK_SHIFT);
        let is_alt = matches!(vk as u16, VK_LMENU | VK_RMENU | VK_MENU);
        let is_modifier = is_ctrl || is_shift || is_alt;

        // Track modifiers
        if is_ctrl {
            engine.ctrl_down = is_down;
        } else if is_shift {
            engine.shift_down = is_down;
        } else if is_alt {
            engine.alt_down = is_down;
        }

        // Ctrl+Shift toggle: only when both were pressed and released with no other key in between.
        if is_ctrl || is_shift {
            if is_down {
                if engine.ctrl_down && engine.shift_down {
                    engine.chord_candidate = true;
                }
            } else if is_up {
                if engine.chord_candidate
                    && engine.config.switch_shortcut == SwitchShortcut::CtrlShift
                {
                    engine.toggle_enabled();
                    notify_config_changed();
                }
                engine.chord_candidate = false;
            }
        } else if is_down {
            // Any other key press breaks a Ctrl+Shift chord.
            engine.chord_candidate = false;
        }

        // Check Alt+Z shortcut
        if is_down
            && engine.alt_down
            && vk == b'Z' as u32
            && engine.config.switch_shortcut == SwitchShortcut::AltZ
        {
            engine.toggle_enabled();
            notify_config_changed();
            return 1; // Consume key
        }

        // Ctrl/Alt shortcuts and Escape end the current composition.
        if is_down
            && !is_modifier
            && (engine.ctrl_down || engine.alt_down || vk == VK_ESCAPE as u32)
        {
            engine.telex.reset();
        }

        // If Vietnamese mode is disabled or holding Ctrl/Alt, bypass to application
        if !engine.config.enabled || engine.ctrl_down || engine.alt_down {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        }

        if is_down && !is_modifier {
            if matches!(vk as u16, VK_RETURN | VK_TAB) {
                let edit = engine.telex.finish_word();
                if edit.handled {
                    // Queue the original key down after the word edit. Its physical key up
                    // still reaches the application.
                    let flags = if kbd.flags & LLKHF_EXTENDED != 0 {
                        KEYEVENTF_EXTENDEDKEY
                    } else {
                        0
                    };
                    let boundary = make_key_input(vk as u16, kbd.scanCode as u16, flags);
                    if send_replacement(edit.backspaces, &edit.commit, Some(boundary)) {
                        return 1;
                    }
                }
                return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
            }

            // Handle Backspace
            if vk == VK_BACK as u32 {
                let res = engine.telex.backspace();
                if res.handled {
                    send_replacement(res.backspaces, &res.commit, None);
                    return 1;
                }
                return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
            }

            // Convert Virtual Key to character using active keyboard state
            if let Some(ch) = vk_to_char(vk, kbd.scanCode) {
                let res = engine.telex.key(ch);
                if res.handled {
                    send_replacement(res.backspaces, &res.commit, None);
                    return 1; // Consumed, replacement sent
                }
            } else {
                // Non-character key (arrows, Home, End, Tab, etc.) resets word
                engine.telex.reset();
            }
        }

        CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param)
    }

    /// Low-level mouse hook callback procedure. A button press moves the caret, so it ends composition.
    ///
    /// # Safety
    /// Called by the OS hook subsystem; `l_param` is not dereferenced.
    pub unsafe extern "system" fn low_level_mouse_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code == HC_ACTION as i32
            && matches!(
                w_param as u32,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            )
        {
            if let Ok(mut lock) = ENGINE.lock() {
                if let Some(engine) = lock.as_mut() {
                    engine.telex.reset();
                }
            }
        }
        CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param)
    }

    /// Builds a keyboard INPUT tagged with `RUSTYPE_INPUT_MARKER`. Every INPUT this engine
    /// sends must be built here so the hook can recognise and skip it.
    fn make_key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        // SAFETY: INPUT is a plain C struct; all-zero is a valid bit pattern before the fields are set.
        let mut input: INPUT = unsafe { std::mem::zeroed() };
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: scan,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: RUSTYPE_INPUT_MARKER,
        };
        input
    }

    /// Sends a text replacement followed by any native boundary key using SendInput.
    unsafe fn send_replacement(backspaces: usize, commit: &str, boundary: Option<INPUT>) -> bool {
        let utf16_chars: Vec<u16> = commit.encode_utf16().collect();
        let total_inputs =
            (backspaces * 2) + (utf16_chars.len() * 2) + usize::from(boundary.is_some());
        if total_inputs == 0 {
            return true;
        }

        let mut inputs: Vec<INPUT> = Vec::with_capacity(total_inputs);

        // 1. Send Backspaces (Down + Up)
        for _ in 0..backspaces {
            inputs.push(make_key_input(VK_BACK, 0, 0));
            inputs.push(make_key_input(VK_BACK, 0, KEYEVENTF_KEYUP));
        }

        // 2. Send Unicode Characters (Down + Up)
        for &u in &utf16_chars {
            inputs.push(make_key_input(0, u, KEYEVENTF_UNICODE));
            inputs.push(make_key_input(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        }
        inputs.extend(boundary);

        SendInput(
            total_inputs as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        ) == total_inputs as u32
    }

    /// Translates a virtual key code into a unicode character.
    unsafe fn vk_to_char(vk: u32, scan_code: u32) -> Option<char> {
        let mut key_state = [0u8; 256];
        if GetKeyboardState(key_state.as_mut_ptr()) == 0 {
            return None;
        }
        // A low-level hook runs on Rustype's own thread, whose keyboard state does not follow
        // the keys pressed in the foreground app, so Shift and Caps Lock would read as off and
        // a composed capital ('DD' -> 'Đ', 'AA' -> 'Â') would come out lowercase. Take Shift
        // from the async state, which is already down when the letter key reaches the hook,
        // and Caps Lock from its toggle bit.
        for shift in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT] {
            key_state[shift as usize] = if GetAsyncKeyState(shift as i32) < 0 {
                0x80
            } else {
                0
            };
        }
        key_state[VK_CAPITAL as usize] = (GetKeyState(VK_CAPITAL as i32) & 1) as u8;

        let mut buffer = [0u16; 4];
        let ret = ToUnicode(
            vk,
            scan_code,
            key_state.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            0,
        );

        if ret > 0 {
            char::decode_utf16(buffer[0..ret as usize].iter().cloned())
                .next()
                .and_then(|r| r.ok())
        } else {
            None
        }
    }

    /// Installs the low-level keyboard and mouse hooks.
    pub fn install_hook(config: WinConfig) -> bool {
        unsafe {
            let mut engine_lock = ENGINE.lock().unwrap();
            *engine_lock = Some(HookEngine::new(config));

            let h_instance =
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
            let keyboard =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), h_instance, 0);
            if keyboard.is_null() {
                *engine_lock = None;
                return false;
            }

            let mut handles = HOOK_HANDLES.lock().unwrap();
            handles.push(SendHHook(keyboard));

            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), h_instance, 0);
            if mouse.is_null() {
                eprintln!("Warning: failed to install low-level mouse hook.");
            } else {
                handles.push(SendHHook(mouse));
            }
            true
        }
    }

    /// Uninstalls the low-level keyboard and mouse hooks.
    pub fn uninstall_hook() {
        unsafe {
            let mut handles = HOOK_HANDLES.lock().unwrap();
            for hook in handles.drain(..) {
                UnhookWindowsHookEx(hook.0);
            }
            let mut engine_lock = ENGINE.lock().unwrap();
            *engine_lock = None;
        }
    }
}
