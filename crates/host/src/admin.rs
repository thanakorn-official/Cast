//! Lets Cast run as administrator, if the user wants that. Windows keeps the mouse and the keyboard of an
//! ordinary program from windows opened as administrator, and does not show it the keys pressed there either.
//!
//! A task of Windows opens Cast that way without asking each time. It has no time of its own: whichever way Cast
//! is opened, an ordinary copy sees the task, has Windows run it, and ends. The user may run the task but not
//! change it.

use std::ffi::c_void;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use castnoah_host::fit::{self, FitError};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, HWND, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenElevationType, TokenElevationTypeLimited, TokenUser,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Owned, PWSTR, Result};

use crate::tray;

/// What `main` understands: open quietly, and leave it to nobody else.
pub const FROM_TASK: &str = "--from-task";
/// Changes the task, asking for administrator rights if need be.
pub const TASK: &str = "--admin-task";
/// Open the window once the copy with this number has ended.
pub const AFTER: &str = "--after";
/// How long a copy may take to take its displays down, or to begin.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The user said no.
    Declined,
    Failed,
}

struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        _ = unsafe { CloseHandle(self.0) };
    }
}

impl Token {
    fn mine() -> Result<Token> {
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }?;
        Ok(Token(token))
    }

    /// `T` has to be what Windows gives for `class`.
    fn get<T: Default>(&self, class: TOKEN_INFORMATION_CLASS) -> Result<T> {
        let mut value = T::default();
        let (to, mut size) = ((&raw mut value).cast::<c_void>(), size_of::<T>() as u32);
        unsafe { GetTokenInformation(self.0, class, Some(to), size, &mut size) }?;
        Ok(value)
    }

    /// The name that Windows itself has for the user.
    fn user(&self) -> Result<String> {
        // The user is followed by their id, which `TOKEN_USER` points to.
        let mut room = [0_u64; 32];
        let mut size = size_of_val(&room) as u32;
        let to = Some(room.as_mut_ptr().cast::<c_void>());
        unsafe {
            GetTokenInformation(self.0, TokenUser, to, size, &mut size)?;
            let user = &*room.as_ptr().cast::<TOKEN_USER>();
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let name = text.to_string();
            LocalFree(Some(HLOCAL(text.0.cast())));
            Ok(name?)
        }
    }
}

pub fn is_admin() -> bool {
    let elevated = Token::mine().and_then(|token| token.get::<u32>(TokenElevation));
    elevated.is_ok_and(|elevated| elevated != 0)
}

/// Whether this user can be administrator. For another one's password the task would open Cast for them instead.
pub fn can_be() -> bool {
    let kind =
        Token::mine().and_then(|token| token.get::<TOKEN_ELEVATION_TYPE>(TokenElevationType));
    is_admin() || kind.is_ok_and(|kind| kind == TokenElevationTypeLimited)
}

fn escaped(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;")
}

/// What the task runs. Windows would otherwise leave it out on battery, end it after three days and give it less
/// of the processor than other programs.
fn description(program: &Path, folder: &Path, user: &str) -> String {
    let [program, folder] = [program, folder].map(|path| escaped(&path.to_string_lossy()));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Thanakorn Ruenayu</Author>
    <Description>Opens Cast as administrator, so that programs opened as administrator can be used from another PC. Switched on and off in Cast.</Description>
  </RegistrationInfo>
  <Triggers />
  <Principals>
    <Principal id="User">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="User">
    <Exec>
      <Command>{program}</Command>
      <Arguments>{FROM_TASK}</Arguments>
      <WorkingDirectory>{folder}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#
    )
}

/// Administrators and Windows do what they like with the task. The user reads and runs it.
fn rights(user: &str) -> String {
    format!("D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{user})")
}

/// The task belongs to one user of this PC.
fn name(user: &str) -> BSTR {
    BSTR::from(format!("Cast {user}"))
}

fn with_tasks<T: Send>(work: impl FnOnce(&ITaskFolder, &str) -> Result<T> + Send) -> Result<T> {
    let run = || unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let look = || {
            let user = Token::mine()?.user()?;
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let nobody = VARIANT::default();
            service.Connect(&nobody, &nobody, &nobody, &nobody)?;
            work(&service.GetFolder(&BSTR::from("\\"))?, &user)
        };
        let result = look();
        CoUninitialize();
        result
    };
    // The window's thread has settled with COM in another way.
    thread::scope(|scope| scope.spawn(run).join())
        .unwrap_or_else(|_| Err(windows::Win32::Foundation::E_FAIL.into()))
}

/// Whether Windows opens this very program as administrator.
pub fn is_on() -> bool {
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    let text = with_tasks(|folder, user| unsafe {
        Ok(String::from_utf16_lossy(
            &folder.GetTask(&name(user))?.Xml()?,
        ))
    });
    text.is_ok_and(|text| opens(&text, &program))
}

fn opens(description: &str, program: &Path) -> bool {
    let command = format!("<Command>{}</Command>", escaped(&program.to_string_lossy()));
    description.to_lowercase().contains(&command.to_lowercase())
}

fn change(on: bool) -> Result<()> {
    let program = std::env::current_exe()?;
    // Not the program's own folder: `adb` outlives it, and holds on to where it was begun.
    let folder = std::env::var_os("USERPROFILE").unwrap_or_else(|| r"C:\".into());
    with_tasks(|tasks, user| unsafe {
        if !on {
            return tasks.DeleteTask(&name(user), 0);
        }
        let text = BSTR::from(description(&program, Path::new(&folder), user));
        let nobody = VARIANT::default();
        let (how, who) = (TASK_CREATE_OR_UPDATE.0, TASK_LOGON_INTERACTIVE_TOKEN);
        let rights = VARIANT::from(BSTR::from(rights(user)));
        tasks.RegisterTask(&name(user), &text, how, &nobody, &nobody, who, &rights)?;
        Ok(())
    })
}

/// Windows asks the user first, in front of `owner`, unless this copy is administrator already. Takes as long as
/// they do.
pub fn set(on: bool, owner: Option<HWND>) -> std::result::Result<(), Problem> {
    if is_admin() {
        return change(on).map_err(|e| {
            eprintln!("the task stays as it is: {e}");
            Problem::Failed
        });
    }
    let arguments = format!("{TASK} {}", if on { "on" } else { "off" });
    match fit::as_admin(&arguments, owner) {
        Ok(0) => Ok(()),
        Err(FitError::Declined) => Err(Problem::Declined),
        _ => Err(Problem::Failed),
    }
}

/// Takes the task away with the program.
pub fn forget() -> std::result::Result<(), Problem> {
    let is_there = with_tasks(|folder, user| unsafe { folder.GetTask(&name(user)) }.map(|_| ()));
    if is_there.is_ok() {
        set(false, None)
    } else {
        Ok(())
    }
}

/// Has Windows open Cast as administrator, if it is to. Returns whether that copy is there.
pub fn hand_over() -> bool {
    if is_admin() || !is_on() {
        return false;
    }
    let run = |folder: &ITaskFolder, user: &str| unsafe {
        folder.GetTask(&name(user))?.Run(&VARIANT::default())?;
        Ok(())
    };
    if let Err(e) = with_tasks(run) {
        eprintln!("not as administrator: {e}");
        return false;
    }
    let begun = Instant::now();
    while begun.elapsed() < PATIENCE {
        if tray::is_there() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Ends this copy as the user would, and opens the window again after that.
pub fn open_again() -> bool {
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    let me = std::process::id().to_string();
    let next = Command::new(program).args([AFTER, &me]).spawn();
    next.is_ok() && tray::tell_existing(tray::Order::Quit)
}

pub fn wait_for(process: u32) {
    // It may have ended already.
    if let Ok(process) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) } {
        // SAFETY: the handle is new, and nobody else closes it.
        let process = unsafe { Owned::new(process) };
        unsafe { WaitForSingleObject(*process, PATIENCE.as_millis() as u32) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_is_known_by_the_program_it_opens() {
        let program = Path::new(r"C:\Users\a & b\Programs\castnoah.exe");
        let text = description(program, Path::new(r"C:\Users\a & b"), "S-1-5-21-1");
        assert!(text.contains(r"<Command>C:\Users\a &amp; b\Programs\castnoah.exe</Command>"));
        assert!(opens(&text, program));
        assert!(opens(&text.to_uppercase(), program));
        assert!(!opens(&text, Path::new(r"C:\trial\castnoah.exe")));
    }

    /// Without making it.
    #[test]
    fn windows_takes_the_description() {
        const VALIDATE_ONLY: i32 = 1;
        let program = std::env::current_exe().unwrap();
        let check = |from: &str, to: &str| {
            with_tasks(|folder, user| unsafe {
                // An ordinary program may not even ask for the highest rights.
                let text = description(&program, Path::new(r"C:\"), user)
                    .replace("HighestAvailable", "LeastPrivilege");
                let text = BSTR::from(text.replace(from, to));
                let (nobody, who) = (VARIANT::default(), TASK_LOGON_INTERACTIVE_TOKEN);
                let (name, how) = (name(&format!("{user} test")), VALIDATE_ONLY);
                let rights = VARIANT::from(BSTR::from(rights(user)));
                folder.RegisterTask(&name, &text, how, &nobody, &nobody, who, &rights)?;
                Ok(())
            })
            // It gives back no task, as there is none, which is no error of Windows.
            .map_or_else(|e| e.code().0, |()| 0)
        };
        assert_eq!(check("", ""), 0);
        assert_ne!(check("PT0S", "for ever"), 0);
        assert_ne!(check("<Priority>5", "<Priority>50"), 0);
    }

    #[test]
    fn this_user_has_a_name_and_a_test_has_no_task() {
        let user = Token::mine().unwrap().user().unwrap();
        assert!(user.starts_with("S-1-"), "{user}");
        assert!(!is_on());
    }
}
