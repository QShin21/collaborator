//! Win32 binding for the settings form. Window handles stay on the message-loop thread.

use super::form::{Action, Backend, Event, Field, Form, Secret, services};
use super::live::Live;
use collab_platform::{Paths, win::wide};
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tokio::runtime::{Builder, Handle};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{COLOR_BTNFACE, CreateFontIndirectW, DeleteObject, GetSysColorBrush, HFONT, InvalidateRect},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Controls::{
            EM_GETPASSWORDCHAR, EM_SETPASSWORDCHAR, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TASKDIALOG_BUTTON, TASKDIALOGCONFIG,
            TDF_ALLOW_DIALOG_CANCELLATION, TDF_POSITION_RELATIVE_TO_WINDOW, TaskDialogIndirect,
        },
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi},
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};

const TITLE: &str = "Collaborator - 模型密钥";
const CLASS: &str = "Collaborator.KeyWindow";
const STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
const NOTE: &str = "密钥保存在 Windows 凭据管理器里，只有当前 Windows 用户能读取。Collaborator 不会把密钥写进任何文件。";
const FOLLOW: i32 = 3;
const SERVICE: i32 = 10;
const ADDRESS: i32 = 11;
const KEY: i32 = 12;
const TOGGLE: i32 = 13;
const TEST: i32 = 14;
const WARNING: i32 = 15;
const RESULT: i32 = 16;
const ADDRESS_LABEL: i32 = 17;
const KEY_LABEL: i32 = 18;
const SECOND: i32 = 20;

// A synchronous SetWindowText can send another WM_COMMAND. Only notifications originating
// outside a render pass may change the draft.
thread_local! {
    static UI: RefCell<Option<Window>> = const { RefCell::new(None) };
    // Focus changes can query the default button while dispatch already borrows UI.
    static DEFAULT_BUTTON: Cell<u16> = const { Cell::new(IDOK as u16) };
}

pub fn run(paths: Paths) -> i32 {
    // SAFETY: the name is terminated and the mutex has default security and no initial owner.
    let (mutex, existing) = unsafe {
        let name = wide(r"Local\Collaborator.KeyWindow");
        let mutex = CreateMutexW(null(), 0, name.as_ptr());
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if mutex.is_null() {
        return 1;
    }
    let code = if existing { activate_existing() } else { open(paths).unwrap_or(1) };
    // SAFETY: this is our single reference from CreateMutexW.
    unsafe { CloseHandle(mutex) };
    code
}

fn activate_existing() -> i32 {
    // A second click can arrive while the first process is still reading settings.
    for _ in 0..110 {
        // SAFETY: FindWindow borrows the terminated class name. No pointers cross processes.
        unsafe {
            let hwnd = FindWindowW(wide(CLASS).as_ptr(), null());
            if !hwnd.is_null() && IsWindowVisible(hwnd) != 0 {
                if IsIconic(hwnd) != 0 {
                    ShowWindowAsync(hwnd, SW_RESTORE);
                }
                bring_forward(GetLastActivePopup(hwnd));
                return 0;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    1
}

fn bring_forward(hwnd: HWND) {
    // Windows may deny a background worker's foreground request. Raise the
    // window once without keeping it above the user's other work.
    // SAFETY: the window is identified by handle only. FlashWindowEx borrows
    // a fully initialized structure for the duration of the call.
    unsafe {
        if SetForegroundWindow(hwnd) == 0 {
            let flags = SWP_NOMOVE | SWP_NOSIZE;
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            FlashWindowEx(&FLASHWINFO { cbSize: size_of::<FLASHWINFO>() as u32, hwnd, dwFlags: FLASHW_ALL, uCount: 3, dwTimeout: 0 });
        }
    }
}

fn open(paths: Paths) -> Option<i32> {
    let runtime = Builder::new_multi_thread().worker_threads(2).enable_all().build().ok()?;
    let Some(backend) = Live::new(paths) else {
        message(null_mut(), "密钥设置窗口只能使用 Windows 凭据管理器。", MB_ICONERROR);
        return None;
    };
    let form = match runtime.block_on(Form::open(&backend)) {
        Ok(form) => form,
        Err(reason) => {
            message(null_mut(), &reason, MB_ICONERROR);
            return None;
        }
    };
    let hwnd = create_window()?;
    let (tx, rx) = mpsc::channel();
    let mut window =
        Window { hwnd, form, backend: Arc::new(backend), runtime: runtime.handle().clone(), tx, rx, controls: Vec::new(), font: null_mut(), masks: [0; 2] };
    window.create_controls()?;
    // SAFETY: hwnd and its children are live on this thread until the message loop ends.
    unsafe {
        window.layout(GetDpiForWindow(hwnd), None)?;
        window.render();
        if SetTimer(hwnd, 1, 80, None) == 0 {
            return None;
        }
        UI.set(Some(window));
        ShowWindow(hwnd, SW_SHOW);
        bring_forward(hwnd);
        SetFocus(GetDlgItem(hwnd, SERVICE));
    }
    let result = messages(hwnd);
    UI.take();
    runtime.shutdown_background();
    Some(result)
}

fn create_window() -> Option<HWND> {
    let name = wide(CLASS);
    let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES };
    // SAFETY: the class name and title live through registration and creation. The procedure
    // has static lifetime and does not require a creation parameter.
    unsafe {
        if InitCommonControlsEx(&controls) == 0 {
            return None;
        }
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: GetModuleHandleW(null()),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return None;
        }
        let hwnd = CreateWindowExW(0, name.as_ptr(), wide(TITLE).as_ptr(), STYLE, 0, 0, 1, 1, null_mut(), null_mut(), class.hInstance, null());
        (!hwnd.is_null()).then_some(hwnd)
    }
}

fn messages(hwnd: HWND) -> i32 {
    let mut msg = MSG::default();
    // SAFETY: GetMessage initializes msg on success and the message is consumed on this thread.
    unsafe {
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return 1,
                0 => return 0,
                _ => {}
            }
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == DM_GETDEFID {
        return ((DC_HASDEFID << 16) | u32::from(DEFAULT_BUTTON.get())) as LRESULT;
    }
    if msg == DM_SETDEFID {
        let id = w as u16;
        let old = DEFAULT_BUTTON.replace(id);
        if old != id {
            // SAFETY: these synchronous style changes use only child handles and integer parameters.
            unsafe {
                SendMessageW(GetDlgItem(hwnd, i32::from(old)), BM_SETSTYLE, BS_PUSHBUTTON as usize, 1);
                SendMessageW(GetDlgItem(hwnd, i32::from(id)), BM_SETSTYLE, BS_DEFPUSHBUTTON as usize, 1);
            }
        }
        return 1;
    }
    if matches!(msg, WM_CLOSE | WM_COMMAND | WM_TIMER | WM_DPICHANGED) {
        UI.with(|slot| {
            let Ok(mut state) = slot.try_borrow_mut() else { return };
            let Some(window) = state.as_mut() else { return };
            match msg {
                WM_CLOSE => window.dispatch(Event::Cancel),
                WM_COMMAND => window.command((w & 0xffff) as i32, (w >> 16) as u32),
                WM_TIMER => {
                    if let Ok(event) = window.rx.try_recv() {
                        window.dispatch(event);
                    }
                }
                WM_DPICHANGED if l != 0 => {
                    // SAFETY: Windows provides a suggested RECT valid for this WM_DPICHANGED.
                    let rect = unsafe { *(l as *const RECT) };
                    window.layout((w & 0xffff) as u32, Some(rect));
                }
                _ => {}
            }
        });
        return 0;
    }
    // SAFETY: unhandled messages retain the original HWND and parameters supplied by Windows.
    unsafe {
        if msg == WM_DESTROY {
            PostQuitMessage(0);
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

struct Window {
    hwnd: HWND,
    form: Form,
    backend: Arc<Live>,
    runtime: Handle,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    controls: Vec<(HWND, [i32; 4])>,
    font: HFONT,
    masks: [usize; 2],
}

impl Window {
    fn add(&mut self, id: i32, class: &str, label: &str, style: u32, bounds: [i32; 4]) -> Option<HWND> {
        let edge = if class == "EDIT" && style & WS_TABSTOP != 0 { WS_EX_CLIENTEDGE } else { 0 };
        // SAFETY: Windows copies both strings synchronously. A child menu argument is an integer ID.
        let child = unsafe {
            CreateWindowExW(
                edge,
                wide(class).as_ptr(),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                1,
                1,
                self.hwnd,
                id as _,
                GetModuleHandleW(null()),
                null(),
            )
        };
        if child.is_null() {
            return None;
        }
        self.controls.push((child, bounds));
        Some(child)
    }

    fn create_controls(&mut self) -> Option<()> {
        let edit = WS_TABSTOP | ES_AUTOHSCROLL as u32;
        self.add(0, "STATIC", NOTE, 0, [20, 16, 530, 44])?;
        for (i, title) in ["监督方 1", "监督方 2（可选）"].into_iter().enumerate() {
            let offset = i as i32 * SECOND;
            let top = 66 + i as i32 * 197;
            self.add(0, "STATIC", title, 0, [20, top, 300, 22])?;
            self.add(0, "STATIC", "服务", 0, [38, top + 32, 48, 22])?;
            let combo = self.add(SERVICE + offset, "COMBOBOX", "", WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL, [88, top + 28, 460, 160])?;
            for service in services(i) {
                // SAFETY: a standard dropdown list copies each terminated string during CB_ADDSTRING.
                if unsafe { SendMessageW(combo, CB_ADDSTRING, 0, wide(service).as_ptr() as isize) } < 0 {
                    return None;
                }
            }
            let y = if i == 1 {
                self.add(FOLLOW, "BUTTON", "使用监督方 1 的连接配置", WS_TABSTOP | BS_AUTOCHECKBOX as u32, [88, top + 57, 410, 23])?;
                top + 88
            } else {
                top + 62
            };
            self.add(ADDRESS_LABEL + offset, "STATIC", "地址", 0, [38, y + 4, 48, 22])?;
            self.add(ADDRESS + offset, "EDIT", "", edit, [88, y, 460, 25])?;
            self.add(WARNING + offset, "STATIC", "", 0, [88, y + 28, 460, 21])?;
            self.add(KEY_LABEL + offset, "STATIC", "密钥", 0, [38, y + 54, 48, 22])?;
            let key = self.add(KEY + offset, "EDIT", "", edit | ES_PASSWORD as u32, [88, y + 50, 376, 25])?;
            // Whatever the system answers, a hidden key is never drawn in the clear.
            self.masks[i] = match send(key, EM_GETPASSWORDCHAR, 0) as usize {
                0 => '*' as usize,
                mask => mask,
            };
            self.add(TOGGLE + offset, "BUTTON", "", WS_TABSTOP, [472, y + 48, 76, 29])?;
            self.add(TEST + offset, "BUTTON", "", WS_TABSTOP, [88, y + 85, 102, 30])?;
            self.add(RESULT + offset, "EDIT", "", (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32, [202, y + 88, 346, 42])?;
        }
        self.add(IDOK, "BUTTON", "保存", WS_TABSTOP | BS_DEFPUSHBUTTON as u32, [352, 496, 94, 32])?;
        self.add(IDCANCEL, "BUTTON", "取消", WS_TABSTOP, [454, 496, 94, 32])?;
        Some(())
    }

    fn layout(&mut self, dpi: u32, suggested: Option<RECT>) -> Option<()> {
        let px = |n: i32| (n * dpi as i32 + 48) / 96;
        let mut rect = RECT { right: px(568), bottom: px(548), ..Default::default() };
        let size = size_of::<NONCLIENTMETRICSW>() as u32;
        let mut metrics = NONCLIENTMETRICSW { cbSize: size, ..Default::default() };
        // SAFETY: all buffers are sized to the corresponding system structure. Children use
        // the replacement font before the previous GDI object is released.
        unsafe {
            if AdjustWindowRectExForDpi(&mut rect, STYLE, 0, 0, dpi) == 0
                || SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, size, (&mut metrics as *mut NONCLIENTMETRICSW).cast(), 0, dpi) == 0
            {
                return None;
            }
            let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
            let (x, y) = if let Some(area) = suggested {
                (area.left, area.top)
            } else {
                let mut area = RECT::default();
                if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) == 0 {
                    return None;
                }
                ((area.left + area.right - width) / 2, (area.top + area.bottom - height) / 2)
            };
            let flags = SWP_NOACTIVATE | SWP_NOZORDER;
            if SetWindowPos(self.hwnd, null_mut(), x, y, width, height, flags) == 0 {
                return None;
            }
            let font = CreateFontIndirectW(&metrics.lfMessageFont);
            if font.is_null() {
                return None;
            }
            for &(child, [x, y, w, h]) in &self.controls {
                SendMessageW(child, WM_SETFONT, font as usize, 1);
                SetWindowPos(child, null_mut(), px(x), px(y), px(w), px(h), flags);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            self.font = font;
        }
        Some(())
    }

    fn child(&self, id: i32) -> HWND {
        // SAFETY: child IDs refer to controls of the current top-level window.
        unsafe { GetDlgItem(self.hwnd, id) }
    }

    fn command(&mut self, id: i32, notification: u32) {
        let (i, field) = if id >= SECOND { (1, id - SECOND) } else { (0, id) };
        let control = self.child(id);
        let event = match (field, notification) {
            (IDOK, BN_CLICKED) => Event::Save,
            (IDCANCEL, BN_CLICKED) => Event::Cancel,
            (FOLLOW, BN_CLICKED) => Event::Follow(send(control, BM_GETCHECK, 0) != 0),
            (SERVICE, CBN_SELCHANGE) => Event::Service(i, send(control, CB_GETCURSEL, 0) as usize),
            (ADDRESS, EN_CHANGE) => Event::Address(i, read_text(control)),
            (KEY, EN_CHANGE) => Event::Key(i, Secret(read_text(control))),
            (TOGGLE, BN_CLICKED) => Event::ToggleKey(i),
            (TEST, BN_CLICKED) => Event::StartTest(i),
            _ => return,
        };
        self.dispatch(event);
    }

    fn dispatch(&mut self, event: Event) {
        let action = self.form.event(event);
        if matches!(action, Action::Close) {
            // SAFETY: these controls still belong to this thread. Clear edit and undo buffers
            // before DestroyWindow releases them and posts WM_QUIT.
            unsafe {
                for id in [KEY, KEY + SECOND] {
                    SetWindowTextW(self.child(id), wide("").as_ptr());
                }
                DestroyWindow(self.hwnd);
            }
            return;
        }
        self.render();
        let backend = self.backend.clone();
        let tx = self.tx.clone();
        match action {
            Action::Test(id, test) => {
                self.runtime.spawn(async move {
                    let i = usize::from(test.seat - 1);
                    let _ = tx.send(Event::Tested(i, id, backend.test(test).await));
                });
            }
            Action::Save(plan) => {
                self.runtime.spawn(async move {
                    let _ = tx.send(Event::Saved(plan.execute(&*backend).await));
                });
            }
            Action::Confirm(text) => self.dispatch(Event::Confirmed(confirm(self.hwnd, text))),
            Action::Error(reason, Some(field)) => {
                message(self.hwnd, &reason, MB_ICONWARNING);
                self.focus(field);
            }
            Action::Error(reason, None) => message(self.hwnd, &reason, MB_ICONERROR),
            Action::Focus(field) => self.focus(field),
            Action::None | Action::Close => {}
        }
    }

    fn focus(&self, field: Field) {
        let id = match field {
            Field::Address(i) => ADDRESS + i as i32 * SECOND,
            Field::Key(i) => KEY + i as i32 * SECOND,
        };
        // SAFETY: focus stays on a child of this window on its creating thread.
        unsafe { SetFocus(self.child(id)) };
    }

    fn render(&self) {
        // SAFETY: every handle is a child owned by this window. Control messages here are
        // synchronous and contain only integers or borrowed, terminated text.
        unsafe {
            for i in 0..2 {
                let view = self.form.view(i);
                let child = |id| self.child(id + i as i32 * SECOND);
                let show = |id, visible| ShowWindow(child(id), if visible { SW_SHOW } else { SW_HIDE });
                send(child(SERVICE), CB_SETCURSEL, view.selection);
                EnableWindow(child(SERVICE), view.service_enabled.into());
                for id in [ADDRESS_LABEL, ADDRESS, KEY_LABEL, KEY] {
                    show(id, view.fields_visible);
                }
                EnableWindow(child(ADDRESS), view.address_enabled.into());
                set_text(child(ADDRESS), view.address);
                show(WARNING, !view.warning.is_empty());
                set_text(child(WARNING), view.warning);
                let key = child(KEY);
                EnableWindow(key, view.key_enabled.into());
                // Clear a draft before unmasking a field that now follows the first seat.
                let mask = if view.masked { self.masks[i] } else { 0 };
                if view.key.is_empty() {
                    set_text(key, "");
                }
                if send(key, EM_GETPASSWORDCHAR, 0) as usize != mask {
                    send(key, EM_SETPASSWORDCHAR, mask);
                    InvalidateRect(key, null(), 1);
                }
                if !view.key.is_empty() {
                    set_text(key, view.key);
                }
                show(TOGGLE, view.toggle_visible);
                set_text(child(TOGGLE), view.toggle);
                EnableWindow(child(TOGGLE), (!self.form.saving).into());
                show(TEST, view.test_visible);
                set_text(child(TEST), view.test_label);
                EnableWindow(child(TEST), view.test_enabled.into());
                show(RESULT, !view.result.is_empty());
                set_text(child(RESULT), view.result);
            }
            send(self.child(FOLLOW), BM_SETCHECK, self.form.following as usize);
            for id in [FOLLOW, IDOK, IDCANCEL] {
                EnableWindow(self.child(id), (!self.form.saving).into());
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the loop has ended. Destroy any remaining children before releasing their font.
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}

fn send(hwnd: HWND, message: u32, value: usize) -> isize {
    // SAFETY: only synchronous standard-control messages with integer parameters are used.
    unsafe { SendMessageW(hwnd, message, value, 0) }
}

fn read_text(hwnd: HWND) -> String {
    // SAFETY: the same-thread edit is stable between the length and content queries.
    unsafe {
        let capacity = GetWindowTextLengthW(hwnd).saturating_add(1);
        let mut buffer = vec![0u16; capacity as usize];
        let len = GetWindowTextW(hwnd, buffer.as_mut_ptr(), capacity);
        let text = String::from_utf16_lossy(&buffer[..len as usize]);
        buffer.fill(0);
        std::hint::black_box(&buffer);
        text
    }
}

fn set_text(hwnd: HWND, text: &str) {
    // Writing an unchanged edit value would move the caret and clear undo on every keystroke.
    if Secret(read_text(hwnd)).0 == text {
        return;
    }
    let mut buffer = wide(text);
    // SAFETY: SetWindowTextW copies this terminated buffer before returning.
    unsafe { SetWindowTextW(hwnd, buffer.as_ptr()) };
    buffer.fill(0);
    std::hint::black_box(&buffer);
}

fn message(hwnd: HWND, message: &str, icon: MESSAGEBOX_STYLE) {
    // SAFETY: both terminated strings live through the modal call. A null owner is valid.
    unsafe { MessageBoxW(hwnd, wide(message).as_ptr(), wide(TITLE).as_ptr(), MB_OK | icon) };
}

fn confirm(hwnd: HWND, message: &str) -> bool {
    let (title, prompt, save, back) = (wide(TITLE), wide(message), wide("保存"), wide("返回"));
    let buttons =
        [TASKDIALOG_BUTTON { nButtonID: IDOK, pszButtonText: save.as_ptr() }, TASKDIALOG_BUTTON { nButtonID: IDCANCEL, pszButtonText: back.as_ptr() }];
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: hwnd,
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW | TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: title.as_ptr(),
        pszContent: prompt.as_ptr(),
        cButtons: 2,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCANCEL,
        ..Default::default()
    };
    let mut choice = IDCANCEL;
    // SAFETY: buttons, strings, configuration and output live through the modal call.
    unsafe { TaskDialogIndirect(&config, &mut choice, null_mut(), null_mut()) >= 0 && choice == IDOK }
}
