//! Records and launch inputs for the tests.

use crate::storage::{GameRecord, Loader};
#[cfg(windows)]
use crate::storage::GraphicsConfig;
#[cfg(windows)]
use super::{LaunchInput, Wmmt3Settings};
#[cfg(windows)]
use crate::loaders::LoaderPaths;
#[cfg(windows)]
use crate::storage::{CoinConfig, InputConfig, NetworkConfig, Settings, SystemConfig};

pub fn record(loader: Loader, game_id: Option<&str>) -> GameRecord {
    GameRecord {
        id: "test".into(),
        path: String::new(),
        name: "Test game".into(),
        crc: None,
        version: Some("3.21.00".into()),
        arch: None,
        loader,
        platform: None,
        image: None,
        cover: None,
        serverbox: None,
        reader: None,
        amdaemon: None,
        game_exe: None,
        game_id: game_id.map(str::to_string),
        gfx_patch: None,
        test_mode: None,
        card: None,
        region: Some("JPN".into()),
        matching_pool: None,
        play_count: 0,
        last_played: None,
        added_at: 0,
    }
}

/// Every graphics option set, so a test can see whether it reaches a config.
#[cfg(windows)]
pub fn graphics() -> GraphicsConfig {
    GraphicsConfig {
        default: Some(false),
        borderless: Some(false),
        resolution: Some("1920x1080".into()),
        render_scale: Some(true),
        render_scale_level: Some("2x".into()),
        msaa: Some(true),
        msaa_level: Some("4x".into()),
        af: Some(true),
        af_level: Some("16x".into()),
    }
}

#[cfg(windows)]
pub fn input(loader: Loader, game_id: Option<&str>) -> LaunchInput {
    LaunchInput {
        record: record(loader, game_id),
        settings: Settings::default(),
        loaders: LoaderPaths::default(),
        net: NetworkConfig { ip: Some("192.168.100.0/24".into()), ..Default::default() },
        saved_subnet: Some("192.168.100.0/24".into()),
        system: SystemConfig { keychip: Some("A72E-01A12345678".into()), ..Default::default() },
        coin: CoinConfig::default(),
        graphics: graphics(),
        input: InputConfig::default(),
        card: Some("card.png".into()),
        room: None,
        room_seat: None,
        serverbox_adapter: None,
        wmmt3: Wmmt3Settings::default(),
    }
}
