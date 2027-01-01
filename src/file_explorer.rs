//! Registers the preview handlers and thumbnail providers of `explorer/` for the user, as PowerToys'
//! powerpreview does, with our CLSIDs. A file type that another program, PowerToys included, has
//! taken for the user is left alone, and only what says it is ours is ever removed.
use crate::explorer_ids::{HANDLERS, Handler, What};
use std::{ffi::c_void, fs, io, path::{Path, PathBuf}};
use windows::{
    Win32::{Foundation::*, System::Registry::*, UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify}},
    core::{GUID, PCWSTR},
};

pub const DLL: &str = "toysrust_explorer.dll";
/// The DLL, packed into a release build so that the release is one file.
#[cfg(embedded_dll)]
static EMBEDDED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/explorer.dll.z"));
#[cfg(not(embedded_dll))]
static EMBEDDED: &[u8] = &[];

pub fn has_embedded() -> bool {
    !EMBEDDED.is_empty()
}

/// The DLL beside `exe`. A program that carries it writes it there when it is missing or another one.
pub fn dll_beside(exe: &Path) -> io::Result<PathBuf> {
    let path = exe.with_file_name(DLL);
    if has_embedded() {
        let bytes = miniz_oxide::inflate::decompress_to_vec(EMBEDDED).map_err(|_| io::Error::other("damaged DLL in the program"))?;
        if fs::read(&path).ok().as_deref() != Some(&bytes[..]) {
            // Explorer may have the old one loaded: it can be moved aside, not overwritten.
            let new = path.with_extension("dll.new");
            fs::write(&new, &bytes)?;
            let done = crate::install::replace_file(&new, &path);
            let _ = fs::remove_file(&new);
            done?;
        }
    }
    Ok(path)
}
const PREVIEW: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";
const THUMBNAIL: &str = "{e357fccd-a995-4576-b01f-234630154e96}";
/// The 64-bit process Windows runs preview handlers in.
const PREVIEW_HOST: &str = "{6d2b5079-2f0b-48dd-ab7f-97cec514d30b}";
/// Says that we were the ones to call a file type a picture.
const MARK: &str = "ToysRust.PerceivedType";

/// Which handlers are wanted, in the order of `HANDLERS`.
pub type Wanted = [bool; HANDLERS.len()];

fn guid(id: u128) -> String {
    format!("{{{:?}}}", GUID::from_u128(id))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn done(r: WIN32_ERROR) -> io::Result<()> {
    match r {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(io::Error::from_raw_os_error(e.0 as i32)),
    }
}

/// A text value under HKCU; the empty name is the default value.
pub(crate) fn read(key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut data = [0u16; 1024];
    let mut size = size_of_val(&data) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(data.as_mut_ptr() as *mut c_void), Some(&mut size)) }.is_ok().then(|| {
        let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
        String::from_utf16_lossy(&data[..end])
    })
}

/// Writes a value, creating its key, unless it already says that.
pub(crate) fn write(key: &str, name: &str, value: &str, changed: &mut bool) -> io::Result<()> {
    if read(key, name).as_deref() == Some(value) {
        return Ok(());
    }
    *changed = true;
    let (key, name, data) = (wide(key), wide(name), wide(value));
    done(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), REG_SZ.0, Some(data.as_ptr() as *const c_void), data.len() as u32 * 2) })
}

fn delete_value(key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    done(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr())) })
}

/// Deletes a key that has neither values nor keys under it.
fn prune(key: &str) {
    let key = wide(key);
    let mut handle = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, KEY_READ, &mut handle) } != ERROR_SUCCESS {
        return;
    }
    let (mut keys, mut values) = (1, 1);
    let asked = unsafe { RegQueryInfoKeyW(handle, None, None, None, Some(&mut keys), None, None, Some(&mut values), None, None, None, None) };
    let _ = unsafe { RegCloseKey(handle) };
    if asked == ERROR_SUCCESS && keys == 0 && values == 0 {
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
    }
}

/// The keys under `Classes` that say which handler a file type has.
fn places(handler: &Handler) -> impl Iterator<Item = (&'static str, String)> {
    let iid = if handler.thumbnail { THUMBNAIL } else { PREVIEW };
    // `regfile` wins over `.reg` for previews.
    let regfile = (!handler.thumbnail && handler.extensions.split(' ').any(|e| e == ".reg")).then_some("regfile");
    handler.extensions.split(' ').chain(regfile).map(move |ext| (ext, format!("{ext}\\shellex\\{iid}")))
}

fn perceived(handler: &Handler) -> bool {
    handler.thumbnail && matches!(handler.what, What::Svg | What::Qoi)
}

fn add(software: &str, dll: &Path, handler: &Handler, changed: &mut bool) -> io::Result<()> {
    let clsid = guid(handler.clsid);
    let classes = format!("{software}\\Classes");
    let key = format!("{classes}\\CLSID\\{clsid}");
    write(&key, "", handler.name, changed)?;
    write(&key, "DisplayName", handler.name, changed)?;
    write(&format!("{key}\\InprocServer32"), "", &dll.to_string_lossy(), changed)?;
    write(&format!("{key}\\InprocServer32"), "ThreadingModel", "Apartment", changed)?;
    if !handler.thumbnail {
        write(&key, "AppID", PREVIEW_HOST, changed)?;
        write(&format!("{software}\\Microsoft\\Windows\\CurrentVersion\\PreviewHandlers"), &clsid, handler.name, changed)?;
    }
    for (ext, place) in places(handler) {
        let place = format!("{classes}\\{place}");
        let taken = read(&place, "").is_some_and(|other| !HANDLERS.iter().any(|h| guid(h.clsid).eq_ignore_ascii_case(&other)));
        if taken {
            continue;
        }
        write(&place, "", &clsid, changed)?;
        let ext = format!("{classes}\\{ext}");
        if perceived(handler) && read(&ext, "PerceivedType").is_none() {
            write(&ext, "PerceivedType", "image", changed)?;
            write(&ext, MARK, "1", changed)?;
        }
    }
    Ok(())
}

fn remove(software: &str, handler: &Handler, changed: &mut bool) -> io::Result<()> {
    let clsid = guid(handler.clsid);
    let classes = format!("{software}\\Classes");
    for (ext, place) in places(handler) {
        let ext = format!("{classes}\\{ext}");
        let place = format!("{classes}\\{place}");
        if read(&place, "").is_some_and(|c| c.eq_ignore_ascii_case(&clsid)) {
            *changed = true;
            delete_value(&place, "")?;
        }
        prune(&place);
        // PowerToys also calls these pictures: while another provider is there, it stays.
        if perceived(handler) && read(&ext, MARK).is_some() && read(&format!("{ext}\\shellex\\{THUMBNAIL}"), "").is_none() {
            *changed = true;
            delete_value(&ext, "PerceivedType")?;
            delete_value(&ext, MARK)?;
        }
        prune(&format!("{ext}\\shellex"));
        prune(&ext);
    }
    let key = format!("{classes}\\CLSID\\{clsid}");
    if read(&key, "").is_some() {
        *changed = true;
        let path = wide(&key);
        done(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) })?;
        done(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) })?;
    }
    if !handler.thumbnail {
        let list = format!("{software}\\Microsoft\\Windows\\CurrentVersion\\PreviewHandlers");
        if read(&list, &clsid).is_some() {
            *changed = true;
            delete_value(&list, &clsid)?;
        }
    }
    Ok(())
}

/// Makes the registry under `HKCU\<software>` have exactly the wanted handlers of ours. `software`
/// is `Software`, except in tests. Returns whether anything changed.
pub fn sync(software: &str, dll: &Path, wanted: &Wanted) -> io::Result<bool> {
    let mut changed = false;
    // Removals first: a type one handler leaves may be taken by another.
    for (handler, _) in HANDLERS.iter().zip(wanted).filter(|h| !h.1) {
        remove(software, handler, &mut changed)?;
    }
    for (handler, _) in HANDLERS.iter().zip(wanted).filter(|h| *h.1) {
        add(software, dll, handler, &mut changed)?;
    }
    Ok(changed)
}

/// `sync` for the real registry, telling Explorer. Never call it for a private instance.
pub fn install(wanted: &Wanted, dll: &Path) -> io::Result<()> {
    let changed = sync("Software", dll, wanted);
    if !matches!(changed, Ok(false)) {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }
    changed.map(drop)
}

pub fn uninstall() -> io::Result<()> {
    install(&[false; HANDLERS.len()], Path::new(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_leaves_others_alone() {
        let root = format!("Software\\ToysRustTest\\explorer-{}", std::process::id());
        let classes = format!("{root}\\Classes");
        let dll = Path::new(r"C:\a b\toysrust_explorer.dll");
        let mut changed = false;
        // PowerToys' own preview of SVG, and a type somebody already describes.
        let theirs = format!("{classes}\\.svg\\shellex\\{PREVIEW}");
        write(&theirs, "", "{FCDD4EED-41AA-492F-8A84-31A1546226E0}", &mut changed).unwrap();
        write(&format!("{classes}\\.qoi"), "PerceivedType", "document", &mut changed).unwrap();

        assert!(sync(&root, dll, &[true; HANDLERS.len()]).unwrap());
        assert!(!sync(&root, dll, &[true; HANDLERS.len()]).unwrap(), "nothing left to do");
        assert_eq!(read(&theirs, "").unwrap(), "{FCDD4EED-41AA-492F-8A84-31A1546226E0}");
        let markdown = guid(HANDLERS[1].clsid);
        assert_eq!(read(&format!("{classes}\\.md\\shellex\\{PREVIEW}"), "").unwrap(), markdown);
        assert_eq!(read(&format!("{classes}\\regfile\\shellex\\{PREVIEW}"), "").unwrap(), guid(HANDLERS[2].clsid));
        assert_eq!(read(&format!("{classes}\\CLSID\\{markdown}\\InprocServer32"), "").unwrap(), dll.to_str().unwrap());
        assert_eq!(read(&format!("{classes}\\CLSID\\{markdown}"), "AppID").unwrap(), PREVIEW_HOST);
        assert_eq!(read(&format!("{root}\\Microsoft\\Windows\\CurrentVersion\\PreviewHandlers"), &markdown).unwrap(), "Markdown Preview Handler");
        assert_eq!(read(&format!("{classes}\\.svg"), "PerceivedType").unwrap(), "image");
        assert_eq!(read(&format!("{classes}\\.qoi"), "PerceivedType").unwrap(), "document");

        // One switch off takes only its own.
        let mut wanted = [true; HANDLERS.len()];
        wanted[1] = false;
        assert!(sync(&root, dll, &wanted).unwrap());
        assert_eq!(read(&format!("{classes}\\.md\\shellex\\{PREVIEW}"), ""), None);
        assert_eq!(read(&format!("{classes}\\CLSID\\{markdown}"), ""), None);
        assert!(read(&format!("{classes}\\.gcode\\shellex\\{PREVIEW}"), "").is_some());

        assert!(sync(&root, dll, &[false; HANDLERS.len()]).unwrap());
        assert_eq!(read(&theirs, "").unwrap(), "{FCDD4EED-41AA-492F-8A84-31A1546226E0}");
        assert_eq!(read(&format!("{classes}\\.qoi"), "PerceivedType").unwrap(), "document");
        assert_eq!(read(&format!("{classes}\\.svg"), "PerceivedType"), None);
        assert!(HANDLERS.iter().all(|h| places(h).all(|(_, p)| p.starts_with(".svg") || read(&format!("{classes}\\{p}"), "").is_none())));

        let path = wide(&root);
        unsafe {
            done(RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()))).unwrap();
            done(RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()))).unwrap();
        }
        prune(r"Software\ToysRustTest");
    }
}
