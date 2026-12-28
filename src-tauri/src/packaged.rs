//! Microsoft Store(MSIX)로 설치된 앱에서만 달라지는 것들.
//!
//! 실행 파일은 NSIS 설치본과 같습니다. 갈라지는 자리는 넷뿐입니다.
//!
//! - **자동 시작.** MSIX 앱이 HKCU\...\Run에 쓴 값은 앱 전용 레지스트리로
//!   돌려집니다. 앱은 '켜졌다'고 읽는데 Windows는 그 값을 보지 못해 로그인할 때
//!   아무 일도 일어나지 않습니다. 매니페스트의 StartupTask로 대신합니다.
//! - **알림.** NSIS 설치본은 시작 메뉴 바로가기에 적힌 AppUserModelID로 알림을
//!   보냅니다. 패키지 앱에는 그 ID가 없으므로 패키지의 ID로 보냅니다.
//! - **업데이트.** 스토어가 합니다. lib.rs가 업데이터를 아예 붙이지 않습니다.
//! - **업데이트 뒤 다시 켜기.** 스토어는 켜져 있는 앱을 닫고 업데이트하는데,
//!   미리 등록해 둔 앱만 다시 켜 줍니다. NSIS 설치본은 설치 파일이 다시 켭니다.

use std::path::Path;
use std::sync::OnceLock;

/// 이 프로세스가 우리 MSIX 패키지에서 실행됐는지.
///
/// '패키지 정체성이 있는가'만 물으면 틀립니다. 다른 MSIX 앱이 띄운 프로세스는
/// 그 앱의 정체성을 물려받을 수 있어서, NSIS 설치본이 자기를 스토어 앱으로
/// 착각합니다. 그래서 실행 파일이 그 패키지 폴더 안에 있는지까지 봅니다.
pub fn is_packaged() -> bool {
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(|| {
        let (Some(package), Ok(exe)) = (platform::package_path(), std::env::current_exe()) else {
            return false;
        };
        is_inside(&exe, &package)
    })
}

/// 앱을 다른 드라이브에 설치하면 패키지 폴더가 연결(junction)이 되어 같은 곳을
/// 가리키는 경로가 둘이 됩니다. 풀어 본 경로끼리도 견줍니다.
fn is_inside(exe: &Path, package: &Path) -> bool {
    if exe.starts_with(package) {
        return true;
    }
    match (exe.canonicalize(), package.canonicalize()) {
        (Ok(exe), Ok(package)) => exe.starts_with(package),
        _ => false,
    }
}

pub use platform::{autostart_enabled, notify, register_restart, set_autostart};

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use windows::core::HSTRING;
    use windows::ApplicationModel::{StartupTask, StartupTaskState};
    use windows::UI::Notifications::{
        ToastNotification, ToastNotificationManager, ToastTemplateType,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackagePath;
    use windows_sys::Win32::System::Recovery::{
        RegisterApplicationRestart, RESTART_NO_CRASH, RESTART_NO_HANG, RESTART_NO_REBOOT,
    };

    /// windows/msix/AppxManifest.xml의 desktop:StartupTask TaskId와 같아야 합니다.
    const STARTUP_TASK_ID: &str = "GravityDueStartup";

    pub fn package_path() -> Option<PathBuf> {
        let mut len = 0u32;
        // 패키지가 아니면 여기서 APPMODEL_ERROR_NO_PACKAGE가 옵니다.
        if unsafe { GetCurrentPackagePath(&mut len, std::ptr::null_mut()) }
            != ERROR_INSUFFICIENT_BUFFER
        {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if unsafe { GetCurrentPackagePath(&mut len, buf.as_mut_ptr()) } != ERROR_SUCCESS {
            return None;
        }
        // 길이에는 끝의 NUL이 들어 있습니다.
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..end])))
    }

    fn startup_task() -> windows::core::Result<StartupTask> {
        StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID))?.get()
    }

    fn is_on(state: StartupTaskState) -> bool {
        state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy
    }

    /// 끝날 때까지 기다립니다. **메인 스레드에서 부르지 않습니다.**
    pub fn autostart_enabled() -> Result<bool, String> {
        let state = startup_task()
            .and_then(|task| task.State())
            .map_err(|e| e.to_string())?;
        Ok(is_on(state))
    }

    /// 끝날 때까지 기다립니다. **메인 스레드에서 부르지 않습니다.**
    ///
    /// 사용자가 작업 관리자나 Windows 설정에서 끈 것은 앱이 다시 켤 수 없습니다.
    /// 오류가 아니라 '여전히 꺼짐'으로 돌아오므로, 결과를 보고 어디서 켜야
    /// 하는지 알려 줍니다.
    pub fn set_autostart(enabled: bool) -> Result<(), String> {
        let task = startup_task().map_err(|e| e.to_string())?;
        if !enabled {
            return task.Disable().map_err(|e| e.to_string());
        }

        let state = task
            .RequestEnableAsync()
            .and_then(|pending| pending.get())
            .map_err(|e| e.to_string())?;
        if is_on(state) {
            return Ok(());
        }
        Err(if state == StartupTaskState::DisabledByPolicy {
            "이 PC의 정책이 자동 실행을 막고 있습니다.".into()
        } else {
            "Windows에서 꺼 둔 상태입니다. Windows 설정 > 앱 > 시작 프로그램에서 GravityDue를 켜 주세요."
                .into()
        })
    }

    /// 업데이트가 앱을 닫은 경우에만 다시 켭니다. 비정상 종료와 응답 없음은
    /// 되풀이될 수 있어 뺐고, PC가 다시 시작된 뒤에 켤지는 사용자가 고른 자동
    /// 실행이 정합니다. 사용자가 직접 종료한 앱은 Windows가 다시 켜지 않습니다.
    pub(super) const RESTART_FLAGS: u32 = RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT;

    /// 스토어가 업데이트하려고 앱을 닫으면 업데이트한 뒤 다시 켜 달라고 Windows에
    /// 등록합니다. 등록은 이 프로세스에만 붙어 있어 앱이 끝나면 사라집니다.
    ///
    /// 문서에는 켜진 지 60초가 안 된 앱은 다시 켜지 않는다고 나옵니다.
    /// <https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-registerapplicationrestart>
    pub fn register_restart() -> Result<(), String> {
        let result = unsafe { RegisterApplicationRestart(std::ptr::null(), RESTART_FLAGS) };
        if result < 0 {
            return Err(format!("0x{result:08X}"));
        }
        Ok(())
    }

    pub fn notify(title: &str, body: &str) -> Result<(), String> {
        show_toast(title, body).map_err(|e| e.to_string())
    }

    fn show_toast(title: &str, body: &str) -> windows::core::Result<()> {
        // 문자열을 XML에 끼워 넣지 않고 글자 노드로 붙입니다. 할 일 제목에 '<'나
        // '&'가 있어도 깨지지 않습니다.
        let xml = ToastNotificationManager::GetTemplateContent(ToastTemplateType::ToastText02)?;
        let lines = xml.GetElementsByTagName(&HSTRING::from("text"))?;
        for (i, text) in [title, body].into_iter().enumerate() {
            let node = xml.CreateTextNode(&HSTRING::from(text))?;
            lines.Item(i as u32)?.AppendChild(&node)?;
        }
        // ID를 넘기지 않으면 패키지의 AppUserModelID를 씁니다.
        ToastNotificationManager::CreateToastNotifier()?
            .Show(&ToastNotification::CreateToastNotification(&xml)?)
    }
}

/// 다른 플랫폼에는 스토어 버전이 없습니다. is_packaged가 언제나 false라 아래
/// 함수들은 불리지 않습니다.
#[cfg(not(windows))]
mod platform {
    const ONLY_WINDOWS: &str = "Microsoft Store 버전에서만 쓸 수 있습니다";

    pub fn package_path() -> Option<std::path::PathBuf> {
        None
    }

    pub fn autostart_enabled() -> Result<bool, String> {
        Err(ONLY_WINDOWS.into())
    }

    pub fn set_autostart(_enabled: bool) -> Result<(), String> {
        Err(ONLY_WINDOWS.into())
    }

    pub fn register_restart() -> Result<(), String> {
        Err(ONLY_WINDOWS.into())
    }

    pub fn notify(_title: &str, _body: &str) -> Result<(), String> {
        Err(ONLY_WINDOWS.into())
    }
}

#[cfg(test)]
mod tests {
    use super::is_inside;
    use std::path::Path;

    #[test]
    fn exe_in_its_own_package() {
        assert!(is_inside(
            Path::new("/apps/minstaar.GravityDue_1.0.0.0/gravitydue.exe"),
            Path::new("/apps/minstaar.GravityDue_1.0.0.0"),
        ));
    }

    /// 다른 MSIX 앱이 띄운 NSIS 설치본
    #[test]
    fn exe_outside_an_inherited_package() {
        assert!(!is_inside(
            Path::new("/users/me/GravityDue/gravitydue.exe"),
            Path::new("/apps/Other_1.0.0.0"),
        ));
    }

    /// 이름이 앞부분만 같은 폴더는 안쪽이 아닙니다
    #[test]
    fn sibling_with_same_prefix() {
        assert!(!is_inside(
            Path::new("/apps/GravityDue2/gravitydue.exe"),
            Path::new("/apps/GravityDue"),
        ));
    }

    /// Windows에 남은 등록을 다시 읽어 봅니다. 업데이트만 다시 켜는 이유여야 합니다
    #[cfg(windows)]
    #[test]
    fn restart_is_registered_for_updates_only() {
        use windows_sys::Win32::System::Recovery::{
            GetApplicationRestartSettings, UnregisterApplicationRestart, RESTART_NO_PATCH,
        };

        super::register_restart().unwrap();

        // GetCurrentProcess()가 돌려주는 값입니다.
        let this_process = -1isize as windows_sys::Win32::Foundation::HANDLE;
        let mut command_line = [0u16; 1024];
        let mut len = command_line.len() as u32;
        let mut flags = 0u32;
        let result = unsafe {
            GetApplicationRestartSettings(
                this_process,
                command_line.as_mut_ptr(),
                &mut len,
                &mut flags,
            )
        };
        unsafe { UnregisterApplicationRestart() };

        assert_eq!(result, 0);
        assert_eq!(command_line[0], 0);
        assert_eq!(flags, super::platform::RESTART_FLAGS);
        assert_eq!(flags & RESTART_NO_PATCH, 0);
    }
}
