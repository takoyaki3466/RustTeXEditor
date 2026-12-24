//! 窓そのものへの操作。GPUI にないものだけを、Windows API で補う。

use std::path::PathBuf;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, w};

/// このプロセスが作られてからの時間。
pub fn since_launch() -> Option<std::time::Duration> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let value =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: 自分のプロセスの時刻を受け取るだけ。
    let now = unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user)
            .ok()?;
        GetSystemTimePreciseAsFileTime()
    };
    Some(std::time::Duration::from_nanos(value(now).saturating_sub(value(created)) * 100))
}

/// 「ドキュメント」のフォルダ。OneDrive などに移してあれば、移した先。
pub fn documents() -> PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Documents, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: 返された文字列は、写してから1度だけ解放する。
    let found = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok().and_then(|text| {
            let path = text.to_string().ok();
            CoTaskMemFree(Some(text.0.cast()));
            path
        })
    };
    found
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default())
}

/// Windows の「透明効果」。読めなければ、オンと見なす。
pub fn transparency_enabled() -> bool {
    let mut on = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: DWORD だけを受け取る指定で、出力先も同じ大きさ。
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut on).cast()),
            Some(&mut size),
        )
    };
    result.is_err() || on != 0
}

/// Windows の「アニメーション効果」が有効か。
pub fn animations_enabled() -> bool {
    let mut on = BOOL::from(true);
    // SAFETY: BOOL を1つ書く指定で、出力先も BOOL。
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    result.is_err() || on.as_bool()
}
