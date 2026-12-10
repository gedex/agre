//! Launch at login, through macOS's login items for this app (System Settings > General).

use objc2_service_management::{SMAppService, SMAppServiceStatus};

pub fn enabled() -> bool {
    // SAFETY: plain ServiceManagement calls on the app's own login item.
    unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
}

pub fn set(on: bool) -> Result<(), String> {
    // SAFETY: as above.
    let result = unsafe {
        let service = SMAppService::mainAppService();
        if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() }
    };
    result.map_err(|error| error.localizedDescription().to_string())
}
