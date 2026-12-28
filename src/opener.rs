//! Opens links and folders with the desktop.
//!
//! Other platforms use the `open` crate. Windows uses `ShellExecuteW` because
//! the crate's PowerShell launcher can be unavailable (#107), while
//! `cmd /c start` expands percent-encoded URL segments as environment
//! variables.

use std::ffi::OsStr;
use std::io;

/// Opens a URL or a path in whatever the desktop uses for it.
#[cfg(not(windows))]
pub fn open(target: impl AsRef<OsStr>) -> io::Result<()> {
    open::that(target.as_ref())
}

/// Opens a URL or a path in whatever the desktop uses for it.
#[cfg(windows)]
pub fn open(target: impl AsRef<OsStr>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(std::iter::once(0)).collect()
    }

    // Shell extensions may require COM. Keep an existing apartment mode if
    // the worker thread was already initialized.
    unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };

    let file = wide(target.as_ref());
    let verb = wide(OsStr::new("open"));
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Anything above 32 opened. At or below it the value is one of the
    // old SE_ERR_ codes, which the thread's last error carries too.
    if result as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Opens a web page in a window of its own, in the default browser. A browser
/// not known to have a way to do so opens it as [`open`] does.
#[cfg(not(windows))]
pub fn open_in_window(url: &str) -> io::Result<()> {
    open(url)
}

/// Opens a web page in a window of its own, in the default browser. A browser
/// not known to have a way to do so opens it as [`open`] does.
#[cfg(windows)]
pub fn open_in_window(url: &str) -> io::Result<()> {
    if let Some(browser) = default_browser()
        && let Some(flag) = new_window_flag(&browser)
    {
        match std::process::Command::new(&browser)
            .arg(flag)
            .arg(url)
            .spawn()
        {
            Ok(_) => return Ok(()),
            Err(error) => log::warn!("unable to start {}: {error}", browser.display()),
        }
    }
    open(url)
}

/// The program that opens `https` links.
#[cfg(windows)]
fn default_browser() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Shell::{
        ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW,
    };

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (scheme, verb) = (wide("https"), wide("open"));
    let mut path = [0_u16; 1024];
    let mut length = path.len() as u32;
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            scheme.as_ptr(),
            verb.as_ptr(),
            path.as_mut_ptr(),
            &mut length,
        )
    };
    let end = path.iter().position(|&unit| unit == 0)?;
    (result == 0 && end > 0)
        .then(|| std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..end])))
}

/// What tells a browser, by its program's name, to open a new window.
#[cfg(any(windows, test))]
fn new_window_flag(browser: &std::path::Path) -> Option<&'static str> {
    let name = browser.file_stem()?.to_str()?.to_ascii_lowercase();
    match name.as_str() {
        "firefox" | "librewolf" | "waterfox" | "floorp" | "zen" => Some("-new-window"),
        "chrome" | "chromium" | "msedge" | "brave" | "vivaldi" | "thorium" => Some("--new-window"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn known_browsers_are_told_to_open_a_window() {
        let flag = |path: &str| new_window_flag(Path::new(path));
        assert_eq!(flag("Mozilla Firefox/firefox.exe"), Some("-new-window"));
        assert_eq!(flag("Application/Thorium.exe"), Some("--new-window"));
        assert_eq!(flag("Application/msedge.exe"), Some("--new-window"));
        assert_eq!(flag("OpenWith.exe"), None);
        assert_eq!(flag(""), None);
    }

    /// Prints the default browser. Run by hand.
    #[cfg(windows)]
    #[test]
    #[ignore = "depends on this computer's default browser"]
    fn the_default_browser_is_found() {
        let browser = default_browser().expect("a default browser");
        println!("{} {:?}", browser.display(), new_window_flag(&browser));
        assert!(browser.is_file());
    }
}
