//! The launcher on Linux: no interface, only `launcher <game elf> [-t] [--serverbox <elf>]`,
//! which starts Initial D Arcade Stage 4 / 5 with lindbergh-loader using the settings of
//! the launcher's `config.ini`, the way the Windows launcher does with kitten:
//!
//! 1. rewrites `initialD.ini` in the game's folder for the server;
//! 2. writes region, free play, resolution, keychip, the `naominet.jp` redirect and the
//!    network card into the `lindbergh.ini` of the game and of its ServerBox, leaving
//!    their other settings as they are (the ServerBox gets no graphics settings);
//! 3. starts the ServerBox, then the game, and ends the ServerBox when the game exits.
//!
//! lindbergh-loader cannot simulate the network as kitten does, so the ServerBox needs an
//! address of its own, as on Windows with the network not simulated. It gets one in the
//! network namespace `serverbox`: the game is 172.100.0.1 on `vethhost`, the ServerBox
//! 172.100.0.2 on `vethsb`. The namespace is made with sudo when it is missing (once per
//! boot) and the ServerBox is started in it with sudo, as the user.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

use crate::games::initiald;
use crate::storage::{self, CoinConfig, GraphicsConfig, NetworkConfig, Store, SystemConfig};
use crate::{detect, i18n, ini};

/// The game ids of the Lindbergh Initial D games: 4 and 5.
const LINDBERGH_GAMES: [&str; 3] = ["SBML", "SBQZ", "SBTS"];

const NETNS: &str = "serverbox";
const GAME_NIC: &str = "vethhost";
const SERVERBOX_NIC: &str = "vethsb";
const SUBNET: &str = "172.100.0.0/24";
/// How long the ServerBox gets to come up before the game starts.
const SERVERBOX_BOOT_WAIT: Duration = Duration::from_secs(5);
/// How long the ServerBox gets to end on SIGTERM before it is killed.
const SERVERBOX_STOP_WAIT: Duration = Duration::from_secs(3);

/// Makes the namespace `serverbox` and the veth pair, NATs the ServerBox out of the
/// host's own route, lets firewalld forward it and gives the namespace the host's DNS
/// (the systemd-resolved stub on 127.0.0.53 cannot be reached from inside it).
const NETNS_SETUP: &str = r#"set -e
ip netns del serverbox 2>/dev/null || true
ip link del vethhost 2>/dev/null || true
ip netns add serverbox
ip link add vethsb type veth peer name vethhost
ip link set vethsb netns serverbox
ip addr add 172.100.0.1/24 dev vethhost
ip link set vethhost up
ip netns exec serverbox ip link set lo up
ip netns exec serverbox ip addr add 172.100.0.2/24 dev vethsb
ip netns exec serverbox ip link set vethsb up
ip netns exec serverbox ip route add default via 172.100.0.1
sysctl -qw net.ipv4.ip_forward=1
iptables -t nat -C POSTROUTING -s 172.100.0.0/24 ! -o vethhost -j MASQUERADE 2>/dev/null \
  || iptables -t nat -A POSTROUTING -s 172.100.0.0/24 ! -o vethhost -j MASQUERADE
if firewall-cmd --state >/dev/null 2>&1; then firewall-cmd -q --zone=trusted --add-interface=vethhost || true; fi
mkdir -p /etc/netns/serverbox
if [ -f /run/systemd/resolve/resolv.conf ]; then
  cp /run/systemd/resolve/resolv.conf /etc/netns/serverbox/resolv.conf
else
  echo 'nameserver 1.1.1.1' > /etc/netns/serverbox/resolv.conf
fi
"#;

/// What the ServerBox needs from the user's session: the display only.
const SESSION_VARS: [&str; 3] = ["DISPLAY", "XAUTHORITY", "LANG"];
/// The ServerBox is a whole game and plays its sounds over the game's: no audio for it
/// (FAudio goes through SDL, OpenAL through openal-soft).
const SERVERBOX_MUTE: [&str; 2] = ["SDL_AUDIODRIVER=dummy", "ALSOFT_DRIVERS=null"];

const USAGE: &str = "usage: launcher <game elf, such as id5.elf> [-t] [--serverbox <ServerBox elf>]

Starts Initial D Arcade Stage 4 / 5 with lindbergh-loader (./lindbergh in the game's
folder), after writing the settings of config.ini next to the launcher into
initialD.ini and lindbergh.ini. -t starts the test menu.

The ServerBox is started first, in the network namespace `serverbox` (made with sudo
when missing). By default it is ../serverbox/<game elf> next to the game's folder.";

struct Args {
    elf: PathBuf,
    serverbox: Option<PathBuf>,
    test_mode: bool,
}

fn parse_args(args: &[String]) -> Option<Args> {
    let mut elf = None;
    let mut serverbox = None;
    let mut test_mode = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-t" | "--test" => test_mode = true,
            "--serverbox" => serverbox = Some(PathBuf::from(it.next()?)),
            a if a.starts_with('-') => return None,
            a if elf.is_none() => elf = Some(PathBuf::from(a)),
            _ => return None,
        }
    }
    Some(Args { elf: elf?, serverbox, test_mode })
}

pub fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(args) = parse_args(&args) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("launcher: {e}");
            std::process::exit(1);
        }
    }
}

/// Launches the game; returns its exit code.
fn run(args: &Args) -> Result<i32, String> {
    let store = Store::new();
    i18n::set_lang(store.load_lang());

    let elf = &args.elf;
    let found = detect::identify(elf).map_err(|e| format!("{}: {e}", elf.display()))?;
    let game = found.db.ok_or_else(|| format!("{}: not a game the launcher knows", elf.display()))?;
    let game_id = game.game_id.as_deref().unwrap_or("");
    if !LINDBERGH_GAMES.contains(&game_id) {
        return Err(format!("{} ({game_id}) is not Initial D 4 / 5; only those run on Linux", game.name));
    }
    let elf_name = elf.file_name().ok_or_else(|| format!("{}: not a file", elf.display()))?;

    // Absolute, as the loaders are started from inside the folders.
    let dir = absolute_dir(elf)?;
    let loader = loader_in(&dir)?;

    // A build without a ServerBox in the database runs without one, as on Windows.
    let serverbox = match game.sb_crc {
        Some(sb_crc) => {
            let sb = args.serverbox.clone().unwrap_or_else(|| dir.join("../serverbox").join(elf_name));
            let sb_found = detect::identify(&sb).map_err(|e| format!("ServerBox {}: {e}", sb.display()))?;
            if sb_found.crc != sb_crc {
                return Err(format!("{} is not the ServerBox of {} {}", sb.display(), game.name, game.version));
            }
            let sb_dir = absolute_dir(&sb)?;
            loader_in(&sb_dir)?;
            Some((sb_dir, sb.file_name().unwrap_or(elf_name).to_os_string()))
        }
        None => None,
    };

    let config = store.config_path();
    let net = store.load_network();
    let system = store.load_system();
    let coin = storage::load_coin_from(&config);
    let pool = initiald::matching_pool_host(None, &i18n::current().locale());
    initiald::patch_game_ini(&dir, Some(game_id), net.server_host(), pool)?;

    let mut values = lindbergh_values(&system, &coin, &storage::load_graphics_from(&config), &net);
    if serverbox.is_some() {
        values.extend(network_values(GAME_NIC));
    }
    write_ini(&dir.join("lindbergh.ini"), &values)?;

    let mut sb_child = None;
    if let Some((sb_dir, sb_file)) = &serverbox {
        let mut values = lindbergh_values(&system, &coin, &GraphicsConfig::default(), &net);
        values.extend(network_values(SERVERBOX_NIC));
        write_ini(&sb_dir.join("lindbergh.ini"), &values)?;
        ensure_netns()?;
        println!("starting the ServerBox in {}", sb_dir.display());
        sb_child = Some(start_serverbox(sb_dir, sb_file)?);
        thread::sleep(SERVERBOX_BOOT_WAIT);
    }

    println!("{} {}: starting {}", game.name, game.version, loader.display());
    // Only the file name: lindbergh then looks for it in the folder it runs in.
    let mut cmd = Command::new(&loader);
    cmd.current_dir(&dir).arg(elf_name);
    if args.test_mode {
        cmd.arg("-t");
    }
    let status = cmd.status().map_err(|e| format!("{}: {e}", loader.display()));

    if let (Some((sb_dir, _)), Some(child)) = (&serverbox, sb_child) {
        println!("ending the ServerBox");
        stop_serverbox(sb_dir, child);
    }
    Ok(status?.code().unwrap_or(1))
}

fn absolute_dir(elf: &Path) -> Result<PathBuf, String> {
    let dir = elf.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::path::absolute(dir).map_err(|e| format!("{}: {e}", elf.display()))
}

fn loader_in(dir: &Path) -> Result<PathBuf, String> {
    let loader = dir.join("lindbergh");
    if loader.is_file() {
        Ok(loader)
    } else {
        Err(format!("{} not found: copy lindbergh-loader's build folder there", loader.display()))
    }
}

fn write_ini(path: &Path, values: &[(&str, &str, String)]) -> Result<(), String> {
    let refs: Vec<(&str, &str, &str)> = values.iter().map(|(s, k, v)| (*s, *k, v.as_str())).collect();
    ini::set_values(path, &refs).map_err(|e| format!("{}: {e}", path.display()))
}

/// Makes the namespace with sudo unless it and the game's side of the pair are there.
fn ensure_netns() -> Result<(), String> {
    let ready = Path::new("/run/netns").join(NETNS).exists() && Path::new("/sys/class/net").join(GAME_NIC).exists();
    if ready {
        return Ok(());
    }
    println!("setting up the ServerBox network (172.100.0.0/24 in namespace `{NETNS}`); sudo asks for your password");
    let status = Command::new("sudo")
        .args(["sh", "-c", NETNS_SETUP])
        .status()
        .map_err(|e| format!("sudo: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("setting up the ServerBox network failed ({status})")) }
}

/// Starts `./lindbergh <file>` in `dir` inside the namespace, as the user, with the
/// session's display and no sound.
fn start_serverbox(dir: &Path, file: &std::ffi::OsStr) -> Result<Child, String> {
    let user = std::env::var("USER").map_err(|_| "USER is not set".to_string())?;
    let session: Vec<String> = SESSION_VARS
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| format!("{k}={v}")))
        .collect();
    Command::new("sudo")
        .args(["ip", "netns", "exec", NETNS, "sudo", "-u", &user, "env"])
        .args(&session)
        .args(SERVERBOX_MUTE)
        .arg("./lindbergh")
        .arg(file)
        .current_dir(dir)
        .spawn()
        .map_err(|e| format!("starting the ServerBox: {e}"))
}

/// Ends the ServerBox: the user's processes running in its folder (lindbergh and the
/// game it started), as Windows ends them by name, then the sudo that started them.
fn stop_serverbox(dir: &Path, mut sudo: Child) {
    let signal = |sig: &str| {
        let pids = processes_in(dir);
        if !pids.is_empty() {
            let _ = Command::new("kill").arg(sig).args(&pids).status();
        }
        !pids.is_empty()
    };
    if signal("-TERM") {
        thread::sleep(SERVERBOX_STOP_WAIT);
        signal("-KILL");
    }
    let _ = sudo.wait();
}

/// The ids of the processes whose working folder is `dir` (only the user's can be seen).
fn processes_in(dir: &Path) -> Vec<String> {
    let Ok(dir) = dir.canonicalize() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let pid = e.file_name().into_string().ok()?;
            pid.parse::<u32>().ok()?;
            (std::fs::read_link(e.path().join("cwd")).ok()? == dir).then_some(pid)
        })
        .collect()
}

/// The `lindbergh.ini` keys that put the loader on the network card `nic` of the
/// ServerBox's subnet.
fn network_values(nic: &str) -> Vec<(&'static str, &'static str, String)> {
    vec![
        ("Network", "ENABLE_NETWORK_PATCHES", "true".to_string()),
        ("Network", "NIC_NAME", format!("\"{nic}\"")),
        ("Network", "subnet", SUBNET.to_string()),
    ]
}

/// The `lindbergh.ini` keys (section, key, value) that carry the launcher's settings.
fn lindbergh_values(
    system: &SystemConfig,
    coin: &CoinConfig,
    graphics: &GraphicsConfig,
    net: &NetworkConfig,
) -> Vec<(&'static str, &'static str, String)> {
    let mut v = vec![
        ("dns", "enable", "true".to_string()),
        ("dns", "default", net.server_host().to_string()),
    ];
    let region = system.region.as_deref().map(|r| r.trim().to_ascii_uppercase());
    let lindbergh_region = match region.as_deref() {
        Some("JPN") => Some("JP"),
        Some("EXP" | "CHN") => Some("EX"),
        _ => None,
    };
    if let Some(r) = lindbergh_region {
        v.push(("Emulation", "REGION", r.to_string()));
        v.push(("GameSpecific", "ID5_CHINESE_LANGUAGE", (region.as_deref() == Some("CHN")).to_string()));
    }
    if let Some(fp) = coin.freeplay {
        v.push(("Emulation", "FREEPLAY", fp.to_string()));
    }
    if let Some(k) = system.keychip.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        v.push(("keychip", "id", k.to_string()));
    }
    let size = graphics
        .resolution
        .as_deref()
        .filter(|_| graphics.default != Some(true))
        .and_then(|r| r.trim().split_once(['x', 'X']))
        .and_then(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)));
    if let Some((w, h)) = size {
        v.push(("Display", "WIDTH", w.to_string()));
        v.push(("Display", "HEIGHT", h.to_string()));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(v: &[(&str, &str, String)], key: &str) -> Option<String> {
        v.iter().find(|(_, k, _)| *k == key).map(|(_, _, val)| val.clone())
    }

    #[test]
    fn settings_reach_lindbergh_ini() {
        let system = SystemConfig {
            region: Some("chn".into()),
            keychip: Some(" A72E-01A12345678 ".into()),
            ..Default::default()
        };
        let coin = CoinConfig { freeplay: Some(true), ..Default::default() };
        let graphics = GraphicsConfig { resolution: Some("1920x1080".into()), ..Default::default() };
        let net = NetworkConfig { server: Some("example.org".into()), ..Default::default() };
        let v = lindbergh_values(&system, &coin, &graphics, &net);
        assert_eq!(get(&v, "default").as_deref(), Some("example.org"));
        assert_eq!(get(&v, "REGION").as_deref(), Some("EX"));
        assert_eq!(get(&v, "ID5_CHINESE_LANGUAGE").as_deref(), Some("true"));
        assert_eq!(get(&v, "FREEPLAY").as_deref(), Some("true"));
        assert_eq!(get(&v, "id").as_deref(), Some("A72E-01A12345678"));
        assert_eq!(get(&v, "WIDTH").as_deref(), Some("1920"));
        assert_eq!(get(&v, "HEIGHT").as_deref(), Some("1080"));
    }

    #[test]
    fn arguments() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let p = a(&["id5.elf", "-t", "--serverbox", "sb/id5.elf"]).unwrap();
        assert_eq!(p.elf, PathBuf::from("id5.elf"));
        assert_eq!(p.serverbox, Some(PathBuf::from("sb/id5.elf")));
        assert!(p.test_mode);
        assert!(a(&[]).is_none());
        assert!(a(&["id5.elf", "--serverbox"]).is_none());
        assert!(a(&["id5.elf", "--bogus"]).is_none());
        assert!(a(&["a.elf", "b.elf"]).is_none());
    }

    #[test]
    fn unset_settings_stay_out() {
        let graphics = GraphicsConfig { default: Some(true), resolution: Some("1920x1080".into()), ..Default::default() };
        let v = lindbergh_values(&SystemConfig::default(), &CoinConfig::default(), &graphics, &NetworkConfig::default());
        assert_eq!(get(&v, "default").as_deref(), Some(crate::server::SERVER_HOST));
        for key in ["REGION", "ID5_CHINESE_LANGUAGE", "FREEPLAY", "id", "WIDTH", "HEIGHT"] {
            assert_eq!(get(&v, key), None, "{key}");
        }
    }
}
