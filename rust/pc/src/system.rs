//! What Windows itself can put in the way (firewall, no virtual microphone), and starting with it.
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use suara_core::PORT;
use windows::core::{w, BSTR, HSTRING, PCWSTR, VARIANT};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const CABLE_PAGE: &str = "https://vb-audio.com/Cable/";

fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// One of Windows' own command line tools, without a window.
fn tool(name: &str) -> Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let root = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
    let mut c = Command::new(Path::new(&root).join("System32").join(name));
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

fn shell(verb: PCWSTR, file: &str, args: &str, folder: Option<&Path>, show: SHOW_WINDOW_CMD) -> bool {
    let folder = folder.map(|f| HSTRING::from(f.as_os_str()));
    let folder = folder.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr()));
    // By its documentation, anything over 32 is success
    unsafe { ShellExecuteW(None, verb, &HSTRING::from(file), &HSTRING::from(args), folder, show).0 as usize > 32 }
}

pub fn message(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Suara"), MB_OK | MB_ICONINFORMATION) };
}

// ---------------------------------------------------------------- firewall

/// Whether the iPad's packets get through to this program. None when Windows will not say.
pub fn firewall_open() -> Option<bool> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let fw: INetFwMgr = CoCreateInstance(&NetFwMgr, None, CLSCTX_ALL).ok()?;
        let (mut allowed, mut restricted) = (VARIANT::default(), VARIANT::default());
        let (exe, any) = (BSTR::from(exe().to_str()?), BSTR::new());
        let (ip, udp) = (NET_FW_IP_VERSION_ANY, NET_FW_IP_PROTOCOL_UDP);
        fw.IsPortAllowed(&exe, ip, PORT as i32, &any, udp, &mut allowed, &mut restricted).ok()?;
        bool::try_from(&allowed).ok()
    }
}

/// Starts this program again as administrator, for `let_in` only. Windows asks first.
pub fn ask_to_let_in() {
    shell(w!("runas"), &exe().to_string_lossy(), "--let-in", None, SW_HIDE);
}

/// Needs administrator rights. Windows' own firewall question, when dismissed, leaves rules that
/// block this program and win over any that allow it: those go first.
pub fn let_in() -> bool {
    let program = format!("program={}", exe().display());
    let rule = ["advfirewall", "firewall"];
    let _ = tool("netsh.exe").args(rule).args(["delete", "rule", "name=all", "dir=in", &program]).status();
    let port = format!("localport={PORT}");
    tool("netsh.exe")
        .args(rule)
        .args(["add", "rule", "name=Suara", "dir=in", "action=allow", "protocol=UDP", &port, "profile=any", &program])
        .status()
        .is_ok_and(|s| s.success())
}

// ---------------------------------------------------------------- VB-CABLE

fn run(name: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = tool(name).args(args).output().map_err(|e| format!("{name}: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if why.is_empty() { format!("{name} failed") } else { why });
    }
    Ok(out.stdout)
}

/// The newest driver pack linked from VB-Audio's page. Its number changes with every version.
fn newest_pack(page: &str) -> Option<String> {
    const START: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack";
    let number = |(at, _): (usize, &str)| {
        let rest = &page[at + START.len()..];
        rest.split_once(".zip")?.0.parse::<u32>().ok()
    };
    page.match_indices(START).filter_map(number).max().map(|n| format!("{START}{n}.zip"))
}

fn installer_in(dir: &Path) -> Option<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(f) = folders.pop() {
        for e in std::fs::read_dir(f).ok()?.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() {
                folders.push(p);
            } else if name.contains("setup") && name.ends_with(".exe") {
                found.push((!name.contains("x64"), p));
            }
        }
    }
    found.sort(); // the 64-bit one first
    found.into_iter().next().map(|f| f.1)
}

/// Fetches VB-CABLE from its maker and opens its installer. Windows asks first.
pub fn install_cable() -> Result<(), String> {
    let page = run("curl.exe", &["-fsSL", "--max-time", "30", CABLE_PAGE])?;
    let url = newest_pack(&String::from_utf8_lossy(&page)).ok_or("no download found on its page")?;
    let dir = std::env::temp_dir().join("Suara VB-CABLE");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (folder, zip) = (dir.to_string_lossy(), dir.join("pack.zip"));
    let zip = zip.to_string_lossy();
    run("curl.exe", &["-fsSL", "--max-time", "120", "-o", &zip, &url])?;
    run("tar.exe", &["-xf", &zip, "-C", &folder])?;
    let setup = installer_in(&dir).ok_or("its installer was not in the download")?;
    if shell(w!("runas"), &setup.to_string_lossy(), "", setup.parent(), SW_SHOWNORMAL) {
        Ok(())
    } else {
        Err("its installer was not allowed to start".into())
    }
}

// ---------------------------------------------------------------- starting with Windows

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Suara");

fn get(key: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let to = Some(buf.as_mut_ptr().cast());
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, NAME, RRF_RT_REG_SZ, None, to, Some(&mut size)) };
    (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

fn set(key: PCWSTR, value: Option<&str>) {
    unsafe {
        let _ = match value {
            Some(v) => {
                let v: Vec<u16> = v.encode_utf16().chain([0]).collect();
                RegSetKeyValueW(HKEY_CURRENT_USER, key, NAME, REG_SZ.0, Some(v.as_ptr().cast()), v.len() as u32 * 2)
            }
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, key, NAME),
        };
    }
}

fn command() -> String {
    format!("\"{}\" --minimized", exe().display())
}

pub fn starts_with_windows() -> bool {
    let on = get(RUN);
    if on.as_ref().is_some_and(|c| *c != command()) {
        set(RUN, Some(&command())); // Suara.exe was moved
    }
    on.is_some()
}

pub fn start_with_windows(on: bool) {
    set(RUN, on.then(command).as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_newest_cable_pack() {
        let p = "https://download.vb-audio.com/Download_CABLE/";
        let page = format!(
            r#"<a href="{p}HiFiCableAsioBridgeSetup_v1007.zip">x</a> <a href="{p}VBCABLE_Driver_Pack43.zip">XP</a>
               <a href="{p}VBCABLE_Driver_Pack46.zip">now</a> <a href="{p}VBCABLE_Driver_Pack9b.zip">odd</a>"#
        );
        assert_eq!(newest_pack(&page), Some(format!("{p}VBCABLE_Driver_Pack46.zip")));
        assert_eq!(newest_pack("nothing here"), None);
    }

    #[test]
    fn picks_the_64_bit_installer() {
        let d = std::env::temp_dir().join(format!("suara-test-{}", std::process::id()));
        std::fs::create_dir_all(d.join("inner")).unwrap();
        for f in ["readme.txt", "inner/VBCABLE_Setup.exe", "inner/VBCABLE_Setup_x64.exe", "inner/vbaudio.inf"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        assert!(installer_in(&d).unwrap().ends_with("VBCABLE_Setup_x64.exe"));
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(installer_in(&d), None);
    }

    #[test]
    fn remembers_starting_with_windows() {
        let key = w!("Software\\SuaraTest");
        set(key, Some("\"C:\\Program Files\\Suära.exe\" --minimized"));
        assert_eq!(get(key).as_deref(), Some("\"C:\\Program Files\\Suära.exe\" --minimized"));
        set(key, None);
        assert_eq!(get(key), None);
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key) };
    }
}
