use anyhow::{ensure, Result};
use icopy::i18n;
use std::{
    mem::{size_of, zeroed},
    ptr::null_mut,
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{DataExchange::AddClipboardFormatListener, LibraryLoader::GetModuleHandleW},
    UI::{Shell::*, WindowsAndMessaging::*},
};

const TRAY_MESSAGE: u32 = WM_APP + 1;
const CMD_OPEN_LINK: u32 = 1;
const CMD_OPEN_HANDOFF: u32 = 2;
const CMD_SEND_HANDOFF: u32 = 3;
const CMD_QUIT: u32 = 4;
const CMD_OPEN_UI: u32 = 5;
const CMD_LANG_BASE: u32 = 100;

static ACTION: AtomicU32 = AtomicU32::new(0);
static LANG_CODES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub enum Action {
    OpenUi,
    Open,
    OpenHandoff,
    SendHandoff,
    SetLanguage(String),
    Quit,
}

pub struct Tray {
    data: NOTIFYICONDATAW,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn copy_wide(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let encoded: Vec<u16> = text.encode_utf16().collect();
    let max_len = dst.len().saturating_sub(1);
    let count = encoded.len().min(max_len);
    dst[..count].copy_from_slice(&encoded[..count]);
}

impl Tray {
    pub fn new() -> Result<Self> {
        unsafe {
            let class = wide("ICOPYTray");
            let instance = GetModuleHandleW(std::ptr::null());
            let mut definition: WNDCLASSW = zeroed();
            definition.lpfnWndProc = Some(window_proc);
            definition.hInstance = instance;
            definition.lpszClassName = class.as_ptr();
            ensure!(
                RegisterClassW(&definition) != 0,
                "registering ICOPY tray window failed"
            );
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                std::ptr::null(),
            );
            ensure!(!window.is_null(), "creating ICOPY tray window failed");
            AddClipboardFormatListener(window);
            let mut data: NOTIFYICONDATAW = zeroed();
            data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = window;
            data.uID = 1;
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = TRAY_MESSAGE;
            let embedded = LoadIconW(instance, 1usize as *const u16);
            data.hIcon = if embedded.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                embedded
            };
            copy_wide(&mut data.szTip, "ICOPY");
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                DestroyWindow(window);
                anyhow::bail!("creating ICOPY tray icon failed");
            }
            Ok(Self { data })
        }
    }

    pub fn window(&self) -> HWND {
        self.data.hWnd
    }

    /// Shows a Windows tray notification balloon (e.g. when a Safari Handoff URL arrives).
    /// Clicking the notification triggers `Action::OpenHandoff`.
    pub fn notify(&mut self, title: &str, body: &str) {
        unsafe {
            self.data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_INFO;
            self.data.dwInfoFlags = NIIF_INFO;
            copy_wide(&mut self.data.szInfoTitle, title);
            copy_wide(&mut self.data.szInfo, body);
            Shell_NotifyIconW(NIM_MODIFY, &self.data);
            self.data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        }
    }

    pub fn poll(&self) -> Option<Action> {
        unsafe {
            let mut message: MSG = zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        match ACTION.swap(0, Ordering::Relaxed) {
            CMD_OPEN_UI => Some(Action::OpenUi),
            CMD_OPEN_LINK => Some(Action::Open),
            CMD_OPEN_HANDOFF => Some(Action::OpenHandoff),
            CMD_SEND_HANDOFF => Some(Action::SendHandoff),
            CMD_QUIT => Some(Action::Quit),
            cmd if cmd >= CMD_LANG_BASE => {
                let idx = (cmd - CMD_LANG_BASE) as usize;
                let codes = LANG_CODES.lock().ok()?;
                codes.get(idx).cloned().map(Action::SetLanguage)
            }
            _ => None,
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data);
            DestroyWindow(self.data.hWnd);
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == TRAY_MESSAGE {
            let event = lparam as u32;
            if event == NIN_BALLOONUSERCLICK {
                ACTION.store(CMD_OPEN_HANDOFF, Ordering::Relaxed);
                return 0;
            }
            if event == WM_LBUTTONDBLCLK {
                ACTION.store(CMD_OPEN_UI, Ordering::Relaxed);
                return 0;
            }
            if event == WM_RBUTTONUP {
                let menu = CreatePopupMenu();
                if !menu.is_null() {
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        CMD_OPEN_UI as usize,
                        wide(&i18n::t("tray.open_ui")).as_ptr(),
                    );
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        CMD_OPEN_HANDOFF as usize,
                        wide(&i18n::t("tray.open_handoff")).as_ptr(),
                    );
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        CMD_OPEN_LINK as usize,
                        wide(&i18n::t("tray.open_link")).as_ptr(),
                    );
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        CMD_SEND_HANDOFF as usize,
                        wide(&i18n::t("tray.send_handoff")).as_ptr(),
                    );

                    let lang_menu = CreatePopupMenu();
                    if !lang_menu.is_null() {
                        let locales = i18n::available();
                        let active = i18n::current();
                        if let Ok(mut guard) = LANG_CODES.lock() {
                            guard.clear();
                            for (idx, locale) in locales.iter().enumerate() {
                                guard.push(locale.code.clone());
                                let flags = if locale.code == active.code {
                                    MF_STRING | MF_CHECKED
                                } else {
                                    MF_STRING
                                };
                                let label = format!("{} ({})", locale.name, locale.code);
                                AppendMenuW(
                                    lang_menu,
                                    flags,
                                    (CMD_LANG_BASE as usize) + idx,
                                    wide(&label).as_ptr(),
                                );
                            }
                        }
                        AppendMenuW(
                            menu,
                            MF_POPUP,
                            lang_menu as usize,
                            wide(&i18n::t("tray.language")).as_ptr(),
                        );
                    }

                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        CMD_QUIT as usize,
                        wide(&i18n::t("tray.quit")).as_ptr(),
                    );
                    SetForegroundWindow(window);
                    let mut point = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut point);
                    let command = TrackPopupMenu(
                        menu,
                        TPM_RETURNCMD | TPM_NONOTIFY,
                        point.x,
                        point.y,
                        0,
                        window,
                        std::ptr::null(),
                    );
                    DestroyMenu(menu);
                    if command != 0 {
                        ACTION.store(command as u32, Ordering::Relaxed);
                    }
                }
                return 0;
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}
