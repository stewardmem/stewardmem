#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use brain_shell_lib::mirror::{self, Dirs};
use brain_shell_lib::proof::{Bearer, Trust};
use brain_shell_lib::sidecar::{Kernel, OWN_PORTS, PORT};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match lane(&args) {
        Ok(line) => println!("{line}"),
        Err(code) => {
            eprintln!("{code}");
            std::process::exit(1);
        }
    }
}

fn json(value: impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(&value).map_err(|_| "mirror_lane_output".to_string())
}

fn lane(args: &[String]) -> Result<String, String> {
    let [verb, port, data, rest @ ..] = args else {
        return Err(
            "mirror_lane_usage: <choose|sync|run|stop|status> PORT DATA [FOLDER]".to_string(),
        );
    };
    let port: u16 = port
        .parse()
        .ok()
        .filter(|port| *port != PORT && !OWN_PORTS.contains(port))
        .ok_or_else(|| "mirror_lane_port_refused".to_string())?;
    let kernel = Kernel {
        port,
        bearer: Bearer::new(
            std::env::var("MIRROR_LANE_BEARER").unwrap_or_else(|_| "lane".to_string()),
            Trust::External,
        ),
    };
    let dirs = Dirs::under(Path::new(data));
    match (verb.as_str(), rest) {
        ("choose", [folder]) => json(mirror::choose_at(
            &kernel,
            None,
            &dirs,
            Some(PathBuf::from(folder)),
        )?),
        ("sync", []) => json(mirror::sync_now(&kernel, &dirs)?),
        ("stop", []) => json(mirror::stop_now(&kernel, &dirs)?),
        ("status", []) => json(mirror::status(&dirs)?),
        ("run", []) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let kernel = move || Some(kernel.clone());
            mirror::follow_folder(kernel, &dirs, mirror::chosen_kernel_gate(), tx, &rx, || ());
            json("stopped")
        }
        _ => Err("mirror_lane_usage".to_string()),
    }
}
