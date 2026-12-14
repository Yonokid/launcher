//! The picoemu card reader of Initial D Arcade Stage 4–8.
//!
//! picoemu.exe runs on its own in the game folder and reads its settings from the game
//! folder's `mice\picoemu.ini`. Before a launch the launcher puts picoemu.exe (and, for
//! Lindbergh games, the Cg runtime) into the game folder, writes the reader's settings and
//! finally starts it.
//!
//! The Cg runtime is taken from `tools\dependency`, or else from the NVIDIA Cg Toolkit
//! installed on the PC.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use rust_i18n::t;

use crate::file_util::{copy_file_if_changed, files_equal};
use crate::ini;
use crate::storage::launcher_dir;

/// A card reader ready to start: picoemu.exe in the game folder.
pub struct CardReader {
    pub picoemu: PathBuf,
}

/// What the reader's `mice\picoemu.ini` says.
#[derive(Default)]
pub struct ReaderSettings<'a> {
    /// The card file the reader inserts, resolved under the game folder's `mice` directory.
    pub card: Option<&'a str>,
    /// Insert the card by itself whenever the game asks for one.
    pub auto_insert: bool,
}

/// The key that inserts the card while the game process publishes no card input.
const INSERT_KEY: &str = "0x49";

/// The tools folder the Cg runtime is taken from.
fn dependency_dir() -> PathBuf {
    launcher_dir().join("tools").join("dependency")
}

/// The tools folder picoemu.exe is taken from.
fn mice_dir() -> PathBuf {
    launcher_dir().join("tools").join("mice")
}

/// Makes sure the game folder has the launcher's picoemu.exe, copying it from
/// `tools\mice` when it has none or another one.
pub fn ensure_picoemu(game_dir: &Path) -> Result<PathBuf, String> {
    ensure_picoemu_from(game_dir, &mice_dir())
}

/// The Cg runtime, which Lindbergh games need.
const CG_LIBS: [&str; 2] = ["cg.dll", "cgGL.dll"];

/// Copies the Cg runtime into the game folder.
pub fn ensure_cg_libs(game_dir: &Path) -> Result<(), String> {
    ensure_cg_libs_from(game_dir, &cg_source_dirs())
}

/// The folders the Cg runtime is taken from, in order: `tools\dependency`, then the NVIDIA
/// Cg Toolkit installed on the PC. Its installer records the folder of its 32-bit dlls,
/// which the 32-bit kitten needs, in the `CG_BIN_PATH` environment variable.
fn cg_source_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![dependency_dir()];
    if let Some(bin) = std::env::var_os("CG_BIN_PATH") {
        dirs.push(PathBuf::from(bin));
    }
    dirs
}

fn ensure_picoemu_from(game_dir: &Path, dep: &Path) -> Result<PathBuf, String> {
    let candidate = game_dir.join("picoemu.exe");
    let src = dep.join("picoemu.exe");

    if candidate.is_file() && files_equal(&candidate, &src) {
        return Ok(candidate);
    }
    if !src.is_file() {
        return Err(t!("launch.picoemu_exe_not_found", src = src.display()).to_string());
    }
    copy_file_if_changed(&src, &candidate)?;
    Ok(candidate)
}

/// Copies the Cg runtime from the first of `sources` that has all of it. Both files come
/// from the same folder, so their versions match.
fn ensure_cg_libs_from(game_dir: &Path, sources: &[PathBuf]) -> Result<(), String> {
    let source = sources
        .iter()
        .find(|dir| CG_LIBS.iter().all(|name| dir.join(name).is_file()))
        .ok_or_else(|| t!("launch.cg_runtime_not_found", dir = dependency_dir().display()).to_string())?;
    for name in CG_LIBS {
        copy_file_if_changed(&source.join(name), &game_dir.join(name))?;
    }
    Ok(())
}

/// Writes the reader's `mice\picoemu.ini`.
pub fn deploy(picoemu: &Path, reader: &ReaderSettings) -> Result<CardReader, String> {
    if !picoemu.is_file() {
        return Err(t!("launch.card_reader_file_does_not", reader_path = picoemu.display()).to_string());
    }
    let reader_dir = picoemu.parent().map(Path::to_path_buf).unwrap_or_else(launcher_dir);

    let mice_dir = reader_dir.join("mice");
    fs::create_dir_all(&mice_dir).map_err(|e| {
        t!("launch.failed_to_create_card_reader", mice_dir = mice_dir.display(), error = e).to_string()
    })?;
    write_ini(&mice_dir.join("picoemu.ini"), reader)?;

    Ok(CardReader { picoemu: picoemu.to_path_buf() })
}

/// Updates the reader's `mice\picoemu.ini`: `cardfile` and `auto_insert` come from the
/// launcher, while `insert_key` is only written into a new file, so a hand-edited value
/// survives.
fn write_ini(path: &Path, reader: &ReaderSettings) -> Result<(), String> {
    let card = reader.card.map(str::trim).filter(|s| !s.is_empty());
    let auto = if reader.auto_insert { "true" } else { "false" };
    let mut kvs: Vec<(&str, &str, &str)> = Vec::new();
    if let Some(card) = card {
        kvs.push(("CardReader", "cardfile", card));
    }
    if !path.is_file() {
        kvs.push(("CardReader", "insert_key", INSERT_KEY));
    }
    kvs.push(("CardReader", "auto_insert", auto));
    ini::set_values(path, &kvs)
        .map_err(|e| t!("launch.failed_to_write_reader_config", path = path.display(), error = e).to_string())
}

impl CardReader {
    /// Starts the reader in the game folder, with its console window visible.
    pub fn start(&self) -> Result<Child, String> {
        let dir = self.picoemu.parent().map(Path::to_path_buf).unwrap_or_else(launcher_dir);
        Command::new(&self.picoemu)
            .current_dir(&dir)
            .spawn()
            .map_err(|e| {
                t!("launch.failed_to_start_card_reader", exe = self.picoemu.display(), error = e).to_string()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_util::test_dir::{fresh, remove, write};

    #[test]
    fn ensure_cg_libs_missing_everywhere_errors() {
        let game = fresh("cg_missing_game");
        let dep = fresh("cg_missing_dep");
        let toolkit = fresh("cg_missing_toolkit");
        let err = ensure_cg_libs_from(&game, &[dep.clone(), toolkit.clone()]).unwrap_err();
        assert!(err.contains("cg.dll"), "the error should say cg.dll is missing: {err}");
        remove(&game);
        remove(&dep);
        remove(&toolkit);
    }

    #[test]
    fn ensure_cg_libs_prefers_the_dependency_folder() {
        let game = fresh("cg_game");
        let dep = fresh("cg_dep");
        let toolkit = fresh("cg_toolkit");
        for dir in [&dep, &toolkit] {
            write(&dir.join("cg.dll"), dir.to_string_lossy().as_bytes());
            write(&dir.join("cgGL.dll"), dir.to_string_lossy().as_bytes());
        }
        ensure_cg_libs_from(&game, &[dep.clone(), toolkit.clone()]).unwrap();
        assert_eq!(fs::read(game.join("cg.dll")).unwrap(), dep.to_string_lossy().as_bytes());
        assert_eq!(fs::read(game.join("cgGL.dll")).unwrap(), dep.to_string_lossy().as_bytes());
        remove(&game);
        remove(&dep);
        remove(&toolkit);
    }

    #[test]
    fn ensure_cg_libs_takes_both_from_the_toolkit_when_the_folder_lacks_one() {
        let game = fresh("cg_fallback_game");
        let dep = fresh("cg_fallback_dep");
        let toolkit = fresh("cg_fallback_toolkit");
        write(&dep.join("cg.dll"), b"dependency");
        write(&toolkit.join("cg.dll"), b"toolkit");
        write(&toolkit.join("cgGL.dll"), b"toolkit");
        ensure_cg_libs_from(&game, &[dep.clone(), toolkit.clone()]).unwrap();
        assert_eq!(fs::read(game.join("cg.dll")).unwrap(), b"toolkit".to_vec(), "the two files must not mix");
        assert_eq!(fs::read(game.join("cgGL.dll")).unwrap(), b"toolkit".to_vec());
        remove(&game);
        remove(&dep);
        remove(&toolkit);
    }

    #[test]
    fn ensure_picoemu_missing_dependency_errors() {
        let game = fresh("pe_missing_game");
        let dep = fresh("pe_missing_dep");
        let err = ensure_picoemu_from(&game, &dep).unwrap_err();
        assert!(err.contains("picoemu.exe"), "the error should say picoemu.exe is missing: {err}");
        remove(&game);
        remove(&dep);
    }

    #[test]
    fn ensure_picoemu_copies_when_absent() {
        let game = fresh("pe_game");
        let dep = fresh("pe_dep");
        write(&dep.join("picoemu.exe"), b"pico-build");
        let out = ensure_picoemu_from(&game, &dep).unwrap();
        assert_eq!(out, game.join("picoemu.exe"));
        assert!(game.join("picoemu.exe").is_file());
        remove(&game);
        remove(&dep);
    }

    #[test]
    fn ensure_picoemu_reuses_identical_existing() {
        let game = fresh("pe_reuse_game");
        let dep = fresh("pe_reuse_dep");
        write(&dep.join("picoemu.exe"), b"same-build");
        ensure_picoemu_from(&game, &dep).unwrap();
        let out = ensure_picoemu_from(&game, &dep).unwrap();
        assert_eq!(out, game.join("picoemu.exe"));
        assert!(game.join("picoemu.exe").is_file());
        remove(&game);
        remove(&dep);
    }

    #[test]
    fn ensure_picoemu_replaces_another_existing_build() {
        let game = fresh("pe_other_game");
        let dep = fresh("pe_other_dep");
        write(&dep.join("picoemu.exe"), b"bundled-build");
        write(&game.join("picoemu.exe"), b"stale-build");
        ensure_picoemu_from(&game, &dep).unwrap();
        assert_eq!(fs::read(game.join("picoemu.exe")).unwrap(), b"bundled-build".to_vec());
        remove(&game);
        remove(&dep);
    }

    #[test]
    fn deploy_writes_cardfile_and_auto_insert() {
        let root = fresh("deploy_reader");
        let reader_dir = root.join("reader");
        fs::create_dir_all(&reader_dir).unwrap();
        write(&reader_dir.join("picoemu.exe"), b"pico");
        let picoemu = reader_dir.join("picoemu.exe");
        let ini_path = reader_dir.join("mice/picoemu.ini");
        let ini = || fs::read_to_string(&ini_path).unwrap();

        let reader = deploy(
            &picoemu,
            &ReaderSettings { card: Some("InidCrd01234.png"), auto_insert: false },
        )
        .unwrap();
        assert!(reader.picoemu.is_file());
        assert_eq!(
            ini(),
            "[CardReader]\ncardfile = InidCrd01234.png\ninsert_key = 0x49\nauto_insert = false\n"
        );

        let basic = ReaderSettings { card: Some("InidCrd56789"), auto_insert: true };
        deploy(&picoemu, &basic).unwrap();
        assert_eq!(
            ini(),
            "[CardReader]\ncardfile = InidCrd56789\ninsert_key = 0x49\nauto_insert = true\n"
        );

        remove(&root);
    }

    #[test]
    fn deploy_keeps_a_hand_edited_insert_key() {
        let root = fresh("deploy_insert_key");
        let reader_dir = root.join("reader");
        fs::create_dir_all(reader_dir.join("mice")).unwrap();
        write(&reader_dir.join("picoemu.exe"), b"pico");
        let picoemu = reader_dir.join("picoemu.exe");
        let ini_path = reader_dir.join("mice/picoemu.ini");
        write(&ini_path, b"; note\n[CardReader]\ncardfile = old.png\ninsert_key = 0x51\nauto_insert = false\n");

        deploy(&picoemu, &ReaderSettings { card: Some("new.png"), auto_insert: true }).unwrap();

        let text = fs::read_to_string(&ini_path).unwrap();
        assert!(text.contains("; note\n"), "the file's own comments should stay:\n{text}");
        assert!(text.contains("cardfile = new.png"));
        assert!(text.contains("insert_key = 0x51"), "a hand-edited insert_key should stay:\n{text}");
        assert!(text.contains("auto_insert = true"));
        remove(&root);
    }

    #[test]
    fn deploy_trims_the_card_name() {
        let root = fresh("deploy_trim");
        let reader_dir = root.join("reader");
        fs::create_dir_all(&reader_dir).unwrap();
        write(&reader_dir.join("picoemu.exe"), b"pico");
        let picoemu = reader_dir.join("picoemu.exe");

        deploy(&picoemu, &ReaderSettings { card: Some("  InidCrd1.png  "), auto_insert: false }).unwrap();

        let text = fs::read_to_string(reader_dir.join("mice/picoemu.ini")).unwrap();
        assert!(text.contains("cardfile = InidCrd1.png\n"), "{text}");
        remove(&root);
    }
}
