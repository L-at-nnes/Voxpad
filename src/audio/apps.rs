//! The programs running on the PC and the ones making sound, for live mode's list of programs
//! that are kept out of the relay.

use std::collections::{HashMap, HashSet};

/// A running program, found by the name of its executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    pub playing: bool,
}

/// A running process with an audio session on the default output device.
#[derive(Debug, Clone)]
pub struct SessionProcess {
    pub pid: u32,
    pub name: String,
}

pub fn same_app(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The processes to record separately: those with a session that are not excluded, minus the
/// ones inside the process tree of another of them (recording a process also records its
/// children, so recording both would double their sound).
///
/// A tree that holds this app (`own`) or an excluded program is never recorded. This app plays
/// the relay itself: recording it would send what it plays round again and again, an echo
/// that keeps growing. `processes` is every process as (pid, parent pid, executable name).
pub fn roots_to_capture(
    sessions: &[SessionProcess],
    processes: &[(u32, u32, String)],
    excluded: &[String],
    own: u32,
) -> Vec<u32> {
    let parents: HashMap<u32, u32> = processes
        .iter()
        .map(|&(pid, parent, _)| (pid, parent))
        .collect();
    let is_excluded = |name: &str| excluded.iter().any(|e| same_app(e, name));
    let mut kept_out: HashSet<u32> = HashSet::new();
    let left_out = processes
        .iter()
        .filter(|(_, _, name)| is_excluded(name))
        .map(|&(pid, _, _)| pid)
        .chain([own]);
    for pid in left_out {
        kept_out.insert(pid);
        kept_out.extend(ancestors(pid, &parents));
    }
    let wanted: HashSet<u32> = sessions
        .iter()
        .filter(|s| !is_excluded(&s.name) && !kept_out.contains(&s.pid))
        .map(|s| s.pid)
        .collect();
    let mut roots: Vec<u32> = wanted
        .iter()
        .copied()
        .filter(|&pid| !ancestors(pid, &parents).any(|p| wanted.contains(&p)))
        .collect();
    roots.sort_unstable();
    roots
}

/// The parent of `pid`, then its parent, and so on. The chain is cut short in case pids were
/// reused and form a loop.
fn ancestors(pid: u32, parents: &HashMap<u32, u32>) -> impl Iterator<Item = u32> + '_ {
    let mut current = pid;
    std::iter::from_fn(move || match parents.get(&current) {
        Some(&parent) if parent != 0 && parent != current => {
            current = parent;
            Some(parent)
        }
        _ => None,
    })
    .take(64)
}

/// The programs to offer: the excluded ones first (even when not running), then those making
/// sound, then the rest, each group by name.
pub fn merge_apps(running: Vec<String>, playing: &[String], excluded: &[String]) -> Vec<AppInfo> {
    let mut apps: Vec<AppInfo> = Vec::new();
    for name in excluded.iter().cloned().chain(running) {
        if !apps.iter().any(|a| same_app(&a.name, &name)) {
            let playing = playing.iter().any(|p| same_app(p, &name));
            apps.push(AppInfo { name, playing });
        }
    }
    let rank = |a: &AppInfo| {
        if excluded.iter().any(|e| same_app(e, &a.name)) {
            0
        } else if a.playing {
            1
        } else {
            2
        }
    };
    apps.sort_by_cached_key(|a| (rank(a), a.name.to_lowercase()));
    apps
}

#[cfg(windows)]
mod platform {
    use super::SessionProcess;
    use std::collections::HashMap;
    use windows::core::Interface;
    use windows::Win32::Foundation::{CloseHandle, S_OK};
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, AudioSessionStateExpired, IAudioSessionControl2,
        IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    /// COM has to be ready on the calling thread; undone on drop if this call did it.
    pub struct ComGuard(bool);

    impl ComGuard {
        pub fn new() -> ComGuard {
            ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
        }
    }

    impl Default for ComGuard {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// Every process as (pid, parent pid, executable name).
    pub fn processes() -> Vec<(u32, u32, String)> {
        let mut found = Vec::new();
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return found;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                found.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        found
    }

    /// The processes that have an audio session on the default output device, and whether each
    /// one is making sound right now.
    pub fn sessions() -> Vec<(SessionProcess, bool)> {
        let _com = ComGuard::new();
        let names: HashMap<u32, String> = processes()
            .into_iter()
            .map(|(pid, _, name)| (pid, name))
            .collect();
        let mut found = Vec::new();
        let result: windows::core::Result<()> = (|| unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let list = manager.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                let control: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
                if control.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let state = control.GetState()?;
                let pid = control.GetProcessId()?;
                let Some(name) = names.get(&pid) else {
                    continue;
                };
                if pid == 0 || state == AudioSessionStateExpired {
                    continue;
                }
                let playing = state.0 == 1;
                found.push((
                    SessionProcess {
                        pid,
                        name: name.clone(),
                    },
                    playing,
                ));
            }
            Ok(())
        })();
        if let Err(e) = result {
            log::warn!("could not list the audio sessions: {e}");
        }
        found
    }
}

#[cfg(windows)]
pub use platform::{processes, sessions, ComGuard};

/// Names of every running program (several processes of one program count once).
pub fn running_apps() -> Vec<AppInfo> {
    #[cfg(windows)]
    {
        let _com = ComGuard::new();
        let running: Vec<String> = platform::processes()
            .into_iter()
            .map(|(_, _, name)| name)
            .filter(|n| n.to_lowercase().ends_with(".exe"))
            .collect();
        let playing: Vec<String> = platform::sessions()
            .into_iter()
            .filter(|(_, playing)| *playing)
            .map(|(s, _)| s.name)
            .collect();
        merge_apps(running, &playing, &[])
    }
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, name: &str) -> SessionProcess {
        SessionProcess {
            pid,
            name: name.into(),
        }
    }

    /// Processes as (pid, parent pid, name).
    fn procs(list: &[(u32, u32, &str)]) -> Vec<(u32, u32, String)> {
        list.iter()
            .map(|&(pid, parent, name)| (pid, parent, name.to_string()))
            .collect()
    }

    /// The pid of this app in the tests, when it is not among the processes.
    const OWN: u32 = 999;

    #[test]
    fn excluded_programs_are_not_captured_whatever_the_case() {
        let sessions = [proc(1, "Discord.exe"), proc(2, "chrome.exe")];
        let processes = procs(&[(1, 0, "Discord.exe"), (2, 0, "chrome.exe")]);
        let roots = roots_to_capture(&sessions, &processes, &["discord.EXE".to_string()], OWN);
        assert_eq!(roots, vec![2]);
    }

    #[test]
    fn a_child_of_a_captured_process_is_not_captured_twice() {
        // chrome (10) started its audio process (11), which started a helper (12)
        let sessions = [
            proc(10, "chrome.exe"),
            proc(11, "chrome.exe"),
            proc(12, "chrome.exe"),
        ];
        let processes = procs(&[
            (10, 1, "chrome.exe"),
            (11, 10, "chrome.exe"),
            (12, 11, "chrome.exe"),
        ]);
        assert_eq!(roots_to_capture(&sessions, &processes, &[], OWN), vec![10]);
    }

    #[test]
    fn the_child_of_an_excluded_process_is_still_captured() {
        let sessions = [proc(10, "launcher.exe"), proc(11, "game.exe")];
        let processes = procs(&[(10, 0, "launcher.exe"), (11, 10, "game.exe")]);
        let roots = roots_to_capture(&sessions, &processes, &["launcher.exe".to_string()], OWN);
        assert_eq!(roots, vec![11]);
    }

    #[test]
    fn a_loop_of_parents_does_not_hang() {
        let sessions = [proc(1, "a.exe")];
        let processes = procs(&[(1, 2, "a.exe"), (2, 3, "b.exe"), (3, 2, "c.exe")]);
        assert_eq!(roots_to_capture(&sessions, &processes, &[], OWN), vec![1]);
    }

    #[test]
    fn this_app_is_never_captured() {
        // it plays the relay: recording it would send the sound round in a loop
        let sessions = [proc(5, "voxpad.exe"), proc(6, "chrome.exe")];
        let processes = procs(&[(5, 1, "voxpad.exe"), (6, 1, "chrome.exe")]);
        assert_eq!(roots_to_capture(&sessions, &processes, &[], 5), vec![6]);
    }

    #[test]
    fn a_program_above_this_app_or_an_excluded_one_is_not_captured() {
        // explorer (1) started this app (5), chrome (6) and Fluxer (7): recording explorer
        // would record them all, so chrome is recorded on its own instead
        let sessions = [proc(1, "explorer.exe"), proc(6, "chrome.exe")];
        let processes = procs(&[
            (1, 0, "explorer.exe"),
            (5, 1, "voxpad.exe"),
            (6, 1, "chrome.exe"),
            (7, 1, "Fluxer.exe"),
        ]);
        assert_eq!(roots_to_capture(&sessions, &processes, &[], 5), vec![6]);
        let excluded = ["fluxer.exe".to_string()];
        assert_eq!(
            roots_to_capture(&sessions, &processes, &excluded, OWN),
            vec![6]
        );
    }

    #[test]
    fn the_list_puts_excluded_then_playing_then_the_rest() {
        let running = vec![
            "zip.exe".into(),
            "Chrome.exe".into(),
            "discord.exe".into(),
            "chrome.exe".into(),
        ];
        let apps = merge_apps(
            running,
            &["chrome.exe".to_string()],
            &["Discord.exe".to_string(), "gone.exe".to_string()],
        );
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Discord.exe", "gone.exe", "Chrome.exe", "zip.exe"]);
        assert!(apps[2].playing && !apps[3].playing);
    }
}
