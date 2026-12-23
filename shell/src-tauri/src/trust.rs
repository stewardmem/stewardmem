use tauri::{AppHandle, Manager};

use crate::sidecar;

#[cfg(any(not(feature = "mas"), test))]
pub fn ours(posture: &str, listener: Option<u32>, agent: Option<u32>, child: Option<u32>) -> bool {
    match posture {
        "external" => true,
        "service" => listener.is_some() && listener == agent,
        _ => listener.is_some() && listener == child,
    }
}

#[cfg(not(feature = "mas"))]
pub fn answers(app: &AppHandle, port: u16) -> bool {
    let posture = crate::service::posture_load(app).posture;
    if posture == "external" {
        return true;
    }
    let listener = crate::service::listener_on(port);
    let agent = if posture == "service" {
        crate::service::running_agent()
    } else {
        None
    };
    let child = sidecar::child_pid(app.state::<sidecar::KernelState>().inner());
    ours(&posture, listener, agent, child)
}

#[cfg(feature = "mas")]
pub fn answers(app: &AppHandle, _port: u16) -> bool {
    sidecar::child_pid(app.state::<sidecar::KernelState>().inner()).is_some()
}
