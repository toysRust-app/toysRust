//! "Check for updates" of PowerToys' General page, against the releases of ToysRust on GitHub. A
//! release carries `toysrust-<version>-<x64|arm64>.exe` (the program with its DLL inside) and, for older copies, a zip of both. The answer is
//! kept in `UpdateState.json` beside the log, not in PowerToys' file of that name.
use serde_json::{Value, json};
use std::{fs, path::{Path, PathBuf}};
use windows::{
    Networking::Connectivity::{NetworkCostType, NetworkInformation},
    Security::Cryptography::Core::{HashAlgorithmNames, HashAlgorithmProvider},
    Security::Cryptography::CryptographicBuffer,
    Web::Http::{HttpClient, HttpStatusCode},
    Foundation::Uri,
    core::HSTRING,
};

pub const PAGE: &str = "https://github.com/iagoesteevezz/toysRust";
const LATEST: &str = "https://api.github.com/repos/iagoesteevezz/toysRust/releases/latest";
/// Nothing is downloaded from anywhere else.
const DOWNLOADS: &str = "https://github.com/iagoesteevezz/toysRust/releases/download/";
pub const STATE: &str = "UpdateState.json";
pub const FOLDER: &str = "Updates";
const ARCH: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// Lower case hexadecimal.
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub asset: Option<Asset>,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    UpToDate,
    /// A newer version, not downloaded.
    Available,
    Ready,
    DownloadFailed,
    NetworkError,
}

const STATUSES: [Status; 5] = [Status::UpToDate, Status::Available, Status::Ready, Status::DownloadFailed, Status::NetworkError];

#[derive(Clone, Debug, PartialEq, Default)]
pub struct State {
    pub status: Status,
    pub version: String,
    pub page: String,
    /// The downloaded zip, inside `Updates`.
    pub file: String,
    /// Seconds since 1970 of the last check.
    pub checked: u64,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `v1.2.3` as numbers; None for anything else. A suffix such as `-beta` is older than without it.
fn version(text: &str) -> Option<([u64; 4], bool)> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let (numbers, suffix) = text.split_once('-').map_or((text, false), |p| (p.0, true));
    let mut out = [0; 4];
    let mut parts = numbers.split('.');
    for (i, part) in parts.by_ref().take(4).enumerate() {
        if i == 0 && part.is_empty() {
            return None;
        }
        out[i] = part.parse().ok()?;
    }
    parts.next().is_none().then_some((out, !suffix))
}

pub fn newer(than: &str, candidate: &str) -> bool {
    matches!((version(than), version(candidate)), (Some(a), Some(b)) if b > a)
}

/// The answer of GitHub's "latest release".
pub fn release(text: &str) -> Option<Release> {
    let v: Value = serde_json::from_str(text).ok()?;
    let tag = v["tag_name"].as_str()?;
    version(tag)?;
    let assets: Vec<Asset> = v["assets"].as_array().into_iter().flatten().filter_map(|a| {
        let name = a["name"].as_str()?;
        let lower = name.to_ascii_lowercase();
        let url = a["browser_download_url"].as_str()?;
        let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        let plain = !name.contains(['\\', '/', ':']) && (lower.ends_with(".zip") || lower.ends_with(".exe")) && lower.contains(ARCH);
        (plain && url.starts_with(DOWNLOADS) && sha256.len() == 64).then(|| Asset { name: name.into(), url: url.into(), sha256 })
    }).collect();
    // The program alone (it carries its DLL) before a zip of both.
    let asset = assets.iter().find(|a| a.name.to_ascii_lowercase().ends_with(".exe")).or(assets.first()).cloned();
    let page = v["html_url"].as_str().filter(|u| u.starts_with(PAGE)).unwrap_or(PAGE);
    Some(Release { version: tag.trim_start_matches(['v', 'V']).into(), page: page.into(), asset })
}

pub fn read(dir: &Path) -> State {
    let v: Value = fs::read_to_string(dir.join(STATE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let mut state = State { status: STATUSES[v["state"].as_u64().unwrap_or(0).min(4) as usize], version: text("version"), page: text("releasePageUrl"), file: text("downloadedInstallerFilename"), checked: v["lastChecked"].as_u64().unwrap_or(0) };
    // Already updated, by this or by hand.
    if !state.version.is_empty() && !newer(env!("CARGO_PKG_VERSION"), &state.version) {
        (state.status, state.version) = (Status::UpToDate, String::new());
    }
    state
}

fn write(dir: &Path, s: &State) {
    let v = json!({ "state": s.status as u8, "version": s.version, "releasePageUrl": s.page, "downloadedInstallerFilename": s.file, "lastChecked": s.checked });
    let saved = fs::create_dir_all(dir).and_then(|_| fs::write(dir.join(STATE), v.to_string()));
    crate::app::log_err("save the update state", saved);
}

fn client() -> windows::core::Result<HttpClient> {
    let client = HttpClient::new()?;
    // GitHub refuses a request without one.
    client.DefaultRequestHeaders()?.UserAgent()?.TryParseAdd(&HSTRING::from("ToysRust"))?;
    Ok(client)
}

/// The text of the latest release, or None if there is none yet.
fn latest() -> windows::core::Result<Option<String>> {
    let answer = client()?.GetAsync(&Uri::CreateUri(&HSTRING::from(LATEST))?)?.join()?;
    if answer.StatusCode()? == HttpStatusCode::NotFound {
        return Ok(None);
    }
    answer.EnsureSuccessStatusCode()?;
    Ok(Some(answer.Content()?.ReadAsStringAsync()?.join()?.to_string_lossy()))
}

/// The file at `url`, if it is the one with that SHA-256.
pub fn fetch(url: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let text = |e: windows::core::Error| e.to_string();
    let buffer = client().map_err(text)?.GetBufferAsync(&Uri::CreateUri(&HSTRING::from(url)).map_err(text)?).map_err(text)?.join().map_err(text)?;
    let hash = HashAlgorithmProvider::OpenAlgorithm(&HashAlgorithmNames::Sha256().map_err(text)?).map_err(text)?.HashData(&buffer).map_err(text)?;
    if CryptographicBuffer::EncodeToHexString(&hash).map_err(text)?.to_string_lossy() != sha256 {
        return Err("the download is not the file expected".into());
    }
    let mut bytes = windows::core::Array::new();
    CryptographicBuffer::CopyToByteArray(&buffer, &mut bytes).map_err(text)?;
    Ok(bytes.to_vec())
}

fn download(asset: &Asset, dir: &Path) -> Result<(), String> {
    let bytes = fetch(&asset.url, &asset.sha256)?;
    let folder = dir.join(FOLDER);
    // Under another name until it is whole.
    let part = folder.join("part");
    // Older downloads go first.
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).and_then(|_| fs::write(&part, bytes)).and_then(|_| fs::rename(&part, folder.join(&asset.name))).map_err(|e| e.to_string())
}

/// PowerToys does not download on a connection that is paid by use.
fn metered() -> bool {
    let cost = NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.GetConnectionCost()).and_then(|c| c.NetworkCostType());
    cost.is_ok_and(|c| c != NetworkCostType::Unrestricted && c != NetworkCostType::Unknown)
}

/// What the release says for this version, before downloading anything.
fn judge(answer: Option<&str>, current: &str) -> (State, Option<Asset>) {
    let mut state = State { checked: now(), ..Default::default() };
    let Some(answer) = answer else { return (state, None) };
    let Some(found) = release(answer) else {
        state.status = Status::NetworkError;
        return (state, None);
    };
    // Without a program for this processor there is nothing to offer.
    if !newer(current, &found.version) || found.asset.is_none() {
        return (state, None);
    }
    (state.status, state.version, state.page) = (Status::Available, found.version, found.page);
    (state, found.asset)
}

/// Whether the resident process asks now: `update_check` is "day", "week" or "never"; two hours after a failure.
pub fn due(how: &str, failed: bool, since: u64) -> bool {
    let hours = match how {
        "never" => return false,
        _ if failed => 2,
        "week" => 7 * 24,
        _ => 24,
    };
    since >= hours * 60 * 60
}

/// Whether a version found is worth a notification: a new one, not the skipped one.
pub fn announce(found: &str, before: &str, skipped: &str) -> bool {
    !found.is_empty() && found != before && found != skipped
}

/// Asks GitHub, downloading the new version if wanted, and keeps the answer in `dir`. Blocks: call it
/// on a thread. `automatic` downloads keep away from metered connections.
pub fn check(dir: &Path, fetch: bool, automatic: bool) -> State {
    let (mut state, asset) = match latest() {
        Ok(answer) => judge(answer.as_deref(), env!("CARGO_PKG_VERSION")),
        Err(e) => {
            crate::app::log_err("check for updates", Err::<(), _>(e));
            (State { status: Status::NetworkError, checked: now(), ..Default::default() }, None)
        }
    };
    if fetch && !(automatic && metered()) && let Some(asset) = asset {
        match download(&asset, dir) {
            Ok(()) => (state.status, state.file) = (Status::Ready, asset.name),
            Err(e) => {
                crate::app::log_err("download the update", Err::<(), _>(e));
                state.status = Status::DownloadFailed;
            }
        }
    }
    write(dir, &state);
    state
}

/// Puts the downloaded program (from a zip, with its DLL), and nothing else, in a folder of its own.
pub fn unpack(dir: &Path, state: &State) -> Result<PathBuf, String> {
    if state.file.contains(['\\', '/', ':']) {
        return Err("bad file name".into());
    }
    let folder = dir.join(FOLDER);
    let data = fs::read(folder.join(&state.file)).map_err(|e| e.to_string())?;
    let out = folder.join("new");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    if state.file.to_ascii_lowercase().ends_with(".exe") {
        // It carries its DLL and writes it when it installs itself.
        fs::write(out.join(crate::install::EXE), data).map_err(|e| e.to_string())?;
        return Ok(out.join(crate::install::EXE));
    }
    let entries = crate::backup::unzip(&data).ok_or("damaged download")?;
    for name in [crate::install::EXE, crate::file_explorer::DLL] {
        let (_, data) = entries.iter().find(|e| e.0.eq_ignore_ascii_case(name)).ok_or_else(|| format!("{name} is not in the download"))?;
        fs::write(out.join(name), data).map_err(|e| e.to_string())?;
    }
    Ok(out.join(crate::install::EXE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_as_often_as_asked() {
        const H: u64 = 60 * 60;
        assert!(due("day", false, 24 * H) && !due("day", false, 23 * H));
        assert!(due("", false, 24 * H), "a day unless said otherwise");
        assert!(due("week", false, 168 * H) && !due("week", false, 167 * H));
        assert!(due("day", true, 2 * H) && due("week", true, 2 * H) && !due("week", true, H));
        assert!(!due("never", false, u64::MAX) && !due("never", true, u64::MAX));
        assert!(announce("2.0", "", "") && announce("2.1", "2.0", "2.0"));
        assert!(!announce("2.0", "2.0", "") && !announce("2.0", "", "2.0") && !announce("", "", ""));
    }

    #[test]
    fn versions() {
        for (a, b) in [("0.1.0", "v0.1.1"), ("0.1.0", "0.2"), ("0.9.0", "0.10.0"), ("1.0.0-beta", "1.0.0"), ("0.1", "1")] {
            assert!(newer(a, b) && !newer(b, a), "{a} {b}");
        }
        assert!(!newer("0.1.0", "v0.1") && !newer("0.1.0", "latest") && !newer("0.1.0", "0.2.0.0.1") && !newer("0.1.0", ""));
    }

    fn answer(tag: &str, name: &str, url: &str) -> String {
        json!({ "tag_name": tag, "html_url": format!("{PAGE}/releases/tag/{tag}"), "assets": [
            { "name": "notes.txt", "browser_download_url": format!("{DOWNLOADS}{tag}/notes.txt"), "digest": format!("sha256:{}", "0".repeat(64)) },
            { "name": name, "browser_download_url": url, "digest": format!("sha256:{}", "AB".repeat(32)) },
        ] })
        .to_string()
    }

    #[test]
    fn reads_a_release() {
        let name = format!("toysrust-0.2.0-{ARCH}.zip");
        let url = format!("{DOWNLOADS}v0.2.0/{name}");
        let (state, asset) = judge(Some(&answer("v0.2.0", &name, &url)), "0.1.0");
        assert_eq!((state.status, state.version.as_str()), (Status::Available, "0.2.0"));
        assert_eq!(asset.unwrap(), Asset { name: name.clone(), url: url.clone(), sha256: "ab".repeat(32) });
        assert_eq!(judge(Some(&answer("v0.1.0", &name, &url)), "0.1.0").0.status, Status::UpToDate);
        assert_eq!(judge(None, "0.1.0").0.status, Status::UpToDate);
        assert_eq!(judge(Some("{\"message\": \"rate limit\"}"), "0.1.0").0.status, Status::NetworkError);
        // From elsewhere, or with a name that leaves the folder: never downloaded.
        assert_eq!(release(&answer("v0.2.0", &name, "https://example.com/x.zip")).unwrap().asset, None);
        assert_eq!(release(&answer("v0.2.0", &format!("..\\{name}"), &url)).unwrap().asset, None);
        // The lone program goes before the zip.
        let mut both: Value = serde_json::from_str(&answer("v0.2.0", &name, &url)).unwrap();
        let exe = format!("toysrust-0.2.0-{ARCH}.exe");
        both["assets"].as_array_mut().unwrap().push(json!({ "name": exe, "browser_download_url": format!("{DOWNLOADS}v0.2.0/{exe}"), "digest": format!("sha256:{}", "cd".repeat(32)) }));
        assert_eq!(release(&both.to_string()).unwrap().asset.unwrap().name, exe);
    }

    #[test]
    fn takes_the_program_of_this_processor() {
        let other = if ARCH == "x64" { "arm64" } else { "x64" };
        let asset = |arch: &str| {
            let name = format!("toysrust-0.2.0-{arch}.exe");
            json!({ "name": name, "browser_download_url": format!("{DOWNLOADS}v0.2.0/{name}"), "digest": format!("sha256:{}", "ab".repeat(32)) })
        };
        let of = |assets: Vec<Value>| judge(Some(&json!({ "tag_name": "v0.2.0", "assets": assets }).to_string()), "0.1.0");
        for assets in [vec![asset(other), asset(ARCH)], vec![asset(ARCH), asset(other)]] {
            assert_eq!(of(assets).1.unwrap().name, format!("toysrust-0.2.0-{ARCH}.exe"));
        }
        let (state, found) = of(vec![asset(other)]);
        assert_eq!((state.status, found), (Status::UpToDate, None));
    }

    #[test]
    fn keeps_the_state_and_unpacks() {
        let dir = std::env::temp_dir().join(format!("toysrust-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let state = State { status: Status::Ready, version: "999.0".into(), page: PAGE.into(), file: "a.zip".into(), checked: 5 };
        write(&dir, &state);
        assert_eq!(read(&dir), state);
        write(&dir, &State { version: "0.0.1".into(), ..state.clone() });
        assert_eq!(read(&dir).status, Status::UpToDate);
        fs::create_dir_all(dir.join(FOLDER)).unwrap();
        fs::write(dir.join(FOLDER).join("a.zip"), crate::backup::zip(&[(crate::install::EXE, b"exe"), (crate::file_explorer::DLL, b"dll"), ("..\\evil", b"x")])).unwrap();
        let exe = unpack(&dir, &state).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"exe");
        assert_eq!(fs::read_dir(exe.parent().unwrap()).unwrap().count(), 2);
        fs::write(dir.join(FOLDER).join("b.exe"), b"one").unwrap();
        let exe = unpack(&dir, &State { file: "b.exe".into(), ..state.clone() }).unwrap();
        assert_eq!((fs::read(&exe).unwrap(), fs::read_dir(exe.parent().unwrap()).unwrap().count()), (b"one".to_vec(), 1));
        assert!(unpack(&dir, &State { file: "..\\a.zip".into(), ..state }).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
