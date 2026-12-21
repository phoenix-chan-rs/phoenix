//! Native Windows OS integration:
//! - Taskbar overlay icon badge (`ITaskbarList3::SetOverlayIcon`) from a pure-Rust 16x16 icon.
//! - WinRT desktop toast notifications (`ToastNotificationManager::CreateToastNotifierWithId`).
//! - In-memory PCM WAV notification chime (`PlaySoundW` with `SND_MEMORY | SND_ASYNC`).
//!
//! Uses `windows = "0.62"` directly on Windows and clean no-op stubs on other platforms.

use crate::watcher_model::TaskbarBadgeState;

/// Windows AppUserModelID shared by the main window (`lib.rs`), notifications, and shortcuts.
pub const APP_USER_MODEL_ID: &str = "Phoenix.Desktop";

/// 3x5 pixel bitmap font for digits `0..=9`, `+`, and `!`.
fn glyph_3x5(ch: char) -> [u8; 5] {
    match ch {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '+' => [0b000, 0b010, 0b111, 0b010, 0b000],
        '!' => [0b010, 0b010, 0b010, 0b000, 0b010],
        _ => [0; 5],
    }
}

fn draw_glyph(buf: &mut [u8], ch: char, ox: i32, oy: i32, scale: i32) {
    let rows = glyph_3x5(ch);
    for (ry, &row) in rows.iter().enumerate() {
        for rx in 0..3 {
            if (row >> (2 - rx)) & 1 == 1 {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = ox + rx * scale + dx;
                        let py = oy + (ry as i32) * scale + dy;
                        if (0..16).contains(&px) && (0..16).contains(&py) {
                            let idx = ((py as usize) * 16 + (px as usize)) * 4;
                            buf[idx] = 255;
                            buf[idx + 1] = 255;
                            buf[idx + 2] = 255;
                            buf[idx + 3] = 255;
                        }
                    }
                }
            }
        }
    }
}

/// Renders a crisp 16x16 RGBA icon (`16 * 16 * 4 = 1024` bytes) for the Windows taskbar
/// overlay badge. Pure Rust so it can be unit-tested without a display or HWND.
pub fn render_badge_icon_rgba(state: TaskbarBadgeState) -> Vec<u8> {
    let mut buf = vec![0u8; 16 * 16 * 4];
    let (fill, border, count) = match state {
        TaskbarBadgeState::None => return buf,
        TaskbarBadgeState::Unread(n) => ([37u8, 99, 235], [255u8, 255, 255], n),
        TaskbarBadgeState::QuotingYou(n) => ([220u8, 38, 38], [255u8, 255, 255], n),
    };

    // Draw an anti-aliased circle with a subtle 1px border.
    let cx = 7.5_f32;
    let cy = 7.5_f32;
    let outer_r = 7.4_f32;
    let inner_r = 6.3_f32;

    for y in 0..16 {
        for x in 0..16 {
            let dx = (x as f32) - cx;
            let dy = (y as f32) - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * 16 + x) * 4;
            if dist <= inner_r {
                buf[idx] = fill[0];
                buf[idx + 1] = fill[1];
                buf[idx + 2] = fill[2];
                buf[idx + 3] = 255;
            } else if dist <= outer_r {
                let edge_alpha = ((outer_r - dist) / (outer_r - inner_r)).clamp(0.0, 1.0);
                buf[idx] = border[0];
                buf[idx + 1] = border[1];
                buf[idx + 2] = border[2];
                buf[idx + 3] = (edge_alpha * 255.0).round() as u8;
            }
        }
    }

    // Draw count / indicator in white.
    match state {
        TaskbarBadgeState::None => {}
        TaskbarBadgeState::QuotingYou(_) if count == 0 => {
            draw_glyph(&mut buf, '!', 5, 3, 2);
        }
        _ if count > 99 => {
            draw_glyph(&mut buf, '9', 3, 5, 1);
            draw_glyph(&mut buf, '9', 7, 5, 1);
            draw_glyph(&mut buf, '+', 11, 5, 1);
        }
        _ if count >= 10 => {
            let tens = char::from_digit((count / 10) as u32, 10).unwrap_or('0');
            let ones = char::from_digit((count % 10) as u32, 10).unwrap_or('0');
            draw_glyph(&mut buf, tens, 4, 5, 1);
            draw_glyph(&mut buf, ones, 9, 5, 1);
        }
        _ => {
            let digit = char::from_digit(count as u32, 10).unwrap_or('0');
            draw_glyph(&mut buf, digit, 5, 3, 2);
        }
    }

    buf
}

/// Escapes XML special characters for WinRT toast notification payloads.
pub fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Synthesizes a 16-bit mono PCM WAV notification chime in memory.
pub fn build_chime_wav(
    sample_rate: u32,
    duration_ms: u32,
    freq_hz: f32,
    volume_0_to_100: u32,
) -> Vec<u8> {
    let num_samples = ((sample_rate as u64) * (duration_ms as u64) / 1000) as usize;
    let data_bytes = (num_samples * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // 1 channel (mono)
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let amp = (volume_0_to_100.min(100) as f32 / 100.0) * 0.25 * (i16::MAX as f32);
    let fade_samples = (num_samples / 6).max(1);
    for i in 0..num_samples {
        let t = (i as f32) / (sample_rate as f32);
        let env = if i < fade_samples {
            (i as f32) / (fade_samples as f32)
        } else {
            let rem = num_samples.saturating_sub(i);
            (rem as f32) / (num_samples.saturating_sub(fade_samples).max(1) as f32)
        };
        let sample = ((2.0 * std::f32::consts::PI * freq_hz * t).sin() * amp * env)
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[cfg(windows)]
mod imp {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::Win32::Foundation::{HWND, LPARAM, RPC_E_CHANGED_MODE};
    use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ};
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, EnumWindows, GetWindowThreadProcessId, HICON, ICONINFO,
        IsWindowVisible,
    };
    use windows::core::{BOOL, HSTRING, PCWSTR};

    use super::{APP_USER_MODEL_ID, build_chime_wav, escape_xml, render_badge_icon_rgba};
    use crate::watcher_model::TaskbarBadgeState;

    struct BadgeCache {
        last_state: Option<TaskbarBadgeState>,
        last_hicon: Option<isize>,
    }

    static BADGE_CACHE: Mutex<BadgeCache> = Mutex::new(BadgeCache {
        last_state: None,
        last_hicon: None,
    });
    static BEEP_WAV: Mutex<Option<Vec<u8>>> = Mutex::new(None);
    static TOAST_ERR_LOGGED: AtomicBool = AtomicBool::new(false);
    static BADGE_ERR_LOGGED: AtomicBool = AtomicBool::new(false);

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn init_com() -> Result<ComGuard, windows::core::Error> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(ComGuard(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(ComGuard(false))
        } else {
            Err(windows::core::Error::from(hr))
        }
    }

    unsafe extern "system" fn enum_window_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == unsafe { GetCurrentProcessId() } && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let out = unsafe { &mut *(lparam.0 as *mut isize) };
            *out = hwnd.0 as isize;
            return BOOL(0);
        }
        BOOL(1)
    }

    pub fn hwnd_from_window(window: &gpui::Window) -> Option<isize> {
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            return Some(win32.hwnd.get());
        }
        let mut found = 0isize;
        let _ = unsafe {
            EnumWindows(
                Some(enum_window_cb),
                LPARAM(&mut found as *mut isize as isize),
            )
        };
        (found != 0).then_some(found)
    }

    fn create_badge_hicon(state: TaskbarBadgeState) -> Option<HICON> {
        let rgba = render_badge_icon_rgba(state);
        let mut bgra = Vec::with_capacity(rgba.len());
        for px in rgba.as_chunks::<4>().0 {
            bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        unsafe {
            let hbm_color = CreateBitmap(16, 16, 1, 32, Some(bgra.as_ptr().cast()));
            if hbm_color.is_invalid() {
                return None;
            }
            let mask_bits = [0u8; 32];
            let hbm_mask = CreateBitmap(16, 16, 1, 1, Some(mask_bits.as_ptr().cast()));
            if hbm_mask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(hbm_color.0));
                return None;
            }
            let info = ICONINFO {
                fIcon: BOOL(1),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let hicon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
            hicon
        }
    }

    pub fn set_taskbar_badge(hwnd: isize, state: TaskbarBadgeState) {
        if hwnd == 0 {
            return;
        }
        let mut cache = BADGE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if cache.last_state == Some(state) {
            return;
        }

        let res = (|| -> Result<(), windows::core::Error> {
            let _com = init_com()?;
            let taskbar: ITaskbarList3 =
                unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }?;
            unsafe { taskbar.HrInit() }?;
            let hwnd = HWND(hwnd as *mut _);
            match state {
                TaskbarBadgeState::None => {
                    unsafe { taskbar.SetOverlayIcon(hwnd, HICON::default(), PCWSTR::null()) }?;
                    if let Some(old) = cache.last_hicon.take() {
                        let _ = unsafe { DestroyIcon(HICON(old as *mut _)) };
                    }
                }
                _ => {
                    let Some(hicon) = create_badge_hicon(state) else {
                        return Ok(());
                    };
                    let desc_str = match state {
                        TaskbarBadgeState::Unread(n) => format!("{n} unread"),
                        TaskbarBadgeState::QuotingYou(n) => format!("{n} replies to (You)"),
                        TaskbarBadgeState::None => String::new(),
                    };
                    let desc: Vec<u16> =
                        desc_str.encode_utf16().chain(std::iter::once(0)).collect();
                    let set_res =
                        unsafe { taskbar.SetOverlayIcon(hwnd, hicon, PCWSTR(desc.as_ptr())) };
                    if set_res.is_err() {
                        let _ = unsafe { DestroyIcon(hicon) };
                        return set_res;
                    }
                    if let Some(old) = cache.last_hicon.replace(hicon.0 as isize) {
                        let _ = unsafe { DestroyIcon(HICON(old as *mut _)) };
                    }
                }
            }
            Ok(())
        })();

        match res {
            Ok(()) => cache.last_state = Some(state),
            Err(e) => {
                if !BADGE_ERR_LOGGED.swap(true, Ordering::Relaxed) {
                    eprintln!("[phoenix-gui] taskbar overlay badge unavailable: {e}");
                }
            }
        }
    }

    pub fn send_desktop_notification(title: &str, body: &str) {
        let title_owned = title.to_owned();
        let body_owned = body.to_owned();
        std::thread::spawn(move || {
            let res = (|| -> Result<(), windows::core::Error> {
                let _com = init_com()?;
                let xml_str = format!(
                    "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
                    escape_xml(&title_owned),
                    escape_xml(&body_owned)
                );
                let doc = XmlDocument::new()?;
                doc.LoadXml(&HSTRING::from(xml_str))?;
                let toast = ToastNotification::CreateToastNotification(&doc)?;
                let notifier = ToastNotificationManager::CreateToastNotifierWithId(
                    &HSTRING::from(APP_USER_MODEL_ID),
                )?;
                notifier.Show(&toast)?;
                Ok(())
            })();
            if let Err(e) = res
                && !TOAST_ERR_LOGGED.swap(true, Ordering::Relaxed)
            {
                eprintln!("[phoenix-gui] desktop toast notification unavailable: {e}");
            }
        });
    }

    pub fn play_notification_beep_with_volume(volume: u32) {
        let mut slot = BEEP_WAV.lock().unwrap_or_else(|p| p.into_inner());
        let wav = build_chime_wav(22050, 140, 880.0, volume);
        let stored = slot.insert(wav);
        let _ = unsafe {
            PlaySoundW(
                PCWSTR(stored.as_ptr().cast()),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
        };
    }

    pub fn play_notification_beep() {
        play_notification_beep_with_volume(100);
    }
}

#[cfg(not(windows))]
mod imp {
    use crate::watcher_model::TaskbarBadgeState;

    pub fn hwnd_from_window(_window: &gpui::Window) -> Option<isize> {
        None
    }

    pub fn set_taskbar_badge(_hwnd: isize, _state: TaskbarBadgeState) {}

    pub fn send_desktop_notification(_title: &str, _body: &str) {}

    pub fn play_notification_beep_with_volume(_volume: u32) {}

    pub fn play_notification_beep() {}
}

pub use imp::{
    hwnd_from_window, play_notification_beep, play_notification_beep_with_volume,
    send_desktop_notification, set_taskbar_badge,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_icon_dimensions_and_colors() {
        let empty = render_badge_icon_rgba(TaskbarBadgeState::None);
        assert_eq!(empty.len(), 16 * 16 * 4);
        assert!(empty.iter().all(|&b| b == 0));

        let unread = render_badge_icon_rgba(TaskbarBadgeState::Unread(4));
        assert_eq!(unread.len(), 16 * 16 * 4);
        // Corner (0,0) is transparent.
        assert_eq!(unread[3], 0);
        // Center pixel (7,7) or nearby has blue fill (or white glyph).
        let any_blue = unread
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] == 255 && p[2] > p[0] && p[2] > 200);
        assert!(any_blue);

        let you = render_badge_icon_rgba(TaskbarBadgeState::QuotingYou(2));
        assert_eq!(you.len(), 16 * 16 * 4);
        let any_red = you
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] == 255 && p[0] > p[2] && p[0] > 200);
        assert!(any_red);

        let big = render_badge_icon_rgba(TaskbarBadgeState::Unread(150));
        assert_eq!(big.len(), 16 * 16 * 4);
    }

    #[test]
    fn chime_wav_has_valid_riff_header_and_length() {
        let wav = build_chime_wav(22050, 100, 880.0, 80);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        // 22050 * 0.1s = 2205 samples * 2 bytes = 4410 bytes + 44 header bytes.
        assert_eq!(wav.len(), 44 + 4410);
    }

    #[test]
    fn xml_escaping_handles_special_chars() {
        assert_eq!(
            escape_xml(r#"<a & "b" 'c'>"#),
            "&lt;a &amp; &quot;b&quot; &apos;c&apos;&gt;"
        );
    }
}
