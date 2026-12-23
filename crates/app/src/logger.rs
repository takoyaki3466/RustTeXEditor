//! エラーだけを書く記録。大きくなりすぎないよう、古い分から捨てる。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const LIMIT: u64 = 256 * 1024;

pub struct ErrorLog {
    path: Mutex<PathBuf>,
}

impl ErrorLog {
    pub fn new(path: PathBuf) -> Self {
        Self { path: Mutex::new(path) }
    }

    /// 書けなくても、アプリの動作は続ける。
    pub fn write(&self, message: &str) {
        let path = self.path.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(folder) = path.parent() {
            let _ = fs::create_dir_all(folder);
        }
        if fs::metadata(&*path).is_ok_and(|data| data.len() > LIMIT)
            && let Ok(old) = fs::read(&*path)
        {
            // 新しいほうの半分を、行の切れ目から残す。
            let half = &old[old.len() / 2..];
            let start = half.iter().position(|b| *b == b'\n').map_or(0, |index| index + 1);
            let _ = fs::write(&*path, &half[start..]);
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&*path) {
            let _ = writeln!(file, "{} {}", now(), message.replace('\n', " / "));
        }
    }
}

fn now() -> String {
    // SAFETY: 引数も副作用もない。
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

impl log::Log for ErrorLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Error
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            self.write(&format!("[{}] {}", record.target(), record.args()));
        }
    }

    fn flush(&self) {}
}

/// 以後の `log::error!` と異常終了を、ファイルに書く。
pub fn install(path: PathBuf) {
    let log: &'static ErrorLog = Box::leak(Box::new(ErrorLog::new(path)));
    if log::set_logger(log).is_ok() {
        log::set_max_level(log::LevelFilter::Error);
    }
    std::panic::set_hook(Box::new(|info| log.write(&format!("[panic] {info}"))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_under_limit() {
        let folder = std::env::temp_dir().join(format!("tm-log-{}", std::process::id()));
        let path = folder.join("error.log");
        let log = ErrorLog::new(path.clone());
        log.write("最初の行\n続き");
        assert!(fs::read_to_string(&path).unwrap().ends_with(" 最初の行 / 続き\n"));
        let long = "あ".repeat(10_000);
        for _ in 0..30 {
            log.write(&long);
        }
        log.write("最後の行");
        assert!(fs::metadata(&path).unwrap().len() <= LIMIT + 40_000);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("最後の行\n") && !text.contains("最初の行"));
        assert!(text.lines().all(|line| line.starts_with("20")));
        fs::remove_dir_all(folder).unwrap();
    }
}
