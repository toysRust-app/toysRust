//! PowerToys' group policies (`src/common/utils/gpo.h`): an administrator forces utilities on or off.
use crate::modules::ALL;
use windows::{Win32::System::Registry::*, core::*};

const POLICIES: PCWSTR = w!("SOFTWARE\\Policies\\PowerToys");

/// `read(user, name)` is the number under the policies key of the machine or of the user.
/// The machine wins, and a value that is neither 0 nor 1 configures nothing.
fn configured(read: &impl Fn(bool, &str) -> Option<u32>, name: &str) -> Option<bool> {
    match read(false, name).or_else(|| read(true, name)) {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    }
}

/// The policy of one utility, or else the one for all of them.
fn utility(read: &impl Fn(bool, &str) -> Option<u32>, key: &str) -> Option<bool> {
    let name = match key {
        "Measure Tool" => "ScreenRuler".to_string(),
        "Hosts" => "HostsFileEditor".to_string(),
        "PowerToys Run" => "PowerLauncher".into(),
        _ => key.replace(' ', ""),
    };
    configured(read, &format!("ConfigureEnabledUtility{name}")).or_else(|| configured(read, "ConfigureGlobalUtilityEnabledState"))
}

fn registry(user: bool, name: &str) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    let name = crate::sys::wide(name);
    let hive = if user { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    unsafe { RegGetValueW(hive, POLICIES, PCWSTR(name.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut value as *mut _ as *mut _), Some(&mut size)) }.is_ok().then_some(value)
}

/// What is forced for each module, in the order of `ALL`.
pub fn modules() -> Vec<Option<bool>> {
    ALL.iter().map(|m| utility(&registry, m.key)).collect()
}

/// The policy of one of the File Explorer add-ons.
pub fn file_explorer(handler: &str) -> Option<bool> {
    configured(&registry, &format!("ConfigureEnabledUtilityFileExplorer{handler}"))
}

/// Whether an administrator turned off "What's new" after updates.
pub fn no_news_after_updates() -> bool {
    configured(&registry, "DoNotShowWhatsNewAfterUpdates") == Some(true)
}

pub fn no_update_downloads() -> bool {
    configured(&registry, "AutomaticUpdateDownloadDisabled") == Some(true)
}

pub fn no_update_toast() -> bool {
    configured(&registry, "DisableNewUpdateAvailableToast") == Some(true)
}

/// Whether an administrator keeps Advanced Paste away from AI services on the internet.
pub fn no_online_ai() -> bool {
    configured(&registry, "AllowPowerToysAdvancedPasteOnlineAIModels") == Some(false)
}

/// Whether ToysRust must, or must not, start with Windows.
pub fn run_at_startup() -> Option<bool> {
    configured(&registry, "ConfigureRunAtStartup")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_and_the_utility_win() {
        let values = |user: bool, name: &str| match (user, name) {
            (false, "ConfigureEnabledUtilityScreenRuler") => Some(0),
            (true, "ConfigureEnabledUtilityScreenRuler") => Some(1),
            (true, "ConfigureEnabledUtilityFancyZones") => Some(1),
            (false, "ConfigureEnabledUtilityShortcutGuide") => Some(7),
            (false, "ConfigureGlobalUtilityEnabledState") => Some(0),
            _ => None,
        };
        assert_eq!(utility(&values, "Measure Tool"), Some(false));
        assert_eq!(utility(&values, "FancyZones"), Some(true));
        assert_eq!(utility(&|_, name| (name == "ConfigureEnabledUtilityHostsFileEditor").then_some(1), "Hosts"), Some(true));
        assert_eq!(utility(&values, "Shortcut Guide"), Some(false));
        assert_eq!(utility(&|_, _| None, "Awake"), None);
    }
}
