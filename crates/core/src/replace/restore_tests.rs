use super::*;
use crate::assets::Format;
use crate::receipts::Verification;

fn paths_in(tag: &str) -> (PathBuf, Paths) {
    let dir = crate::archive::tests::temp_dir(tag);
    let paths = Paths {
        isolated: true,
        ..Paths::under(dir.clone())
    };
    (dir, paths)
}

fn native(paths: &Paths) -> PathBuf {
    generated(paths, if cfg!(windows) { Family::PowerShell } else { Family::Sh })
}

fn receipt(id: &str, command: &str, mode: Mode) -> Receipt {
    let program = if cfg!(windows) { r"C:\apps\eza.exe" } else { "/apps/eza" };
    Receipt {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        method: Method::Managed { format: Format::Zip },
        source: "https://example.com/eza.zip".into(),
        verification: Verification::PublisherChecksum,
        installed_at: 1,
        files: Vec::new(),
        executables: Vec::new(),
        launch: None,
        gui: false,
        replaces: vec![Takeover {
            command: command.into(),
            mode,
            program: program.into(),
        }],
        copies: Default::default(),
        sha256: None,
    }
}

fn synced(paths: &Paths, r: &Receipt) -> Vec<u8> {
    receipts::save(paths, r).unwrap();
    assert_eq!(sync(paths).unwrap(), None);
    let script = native(paths);
    assert!(script.exists(), "sync wrote no {}", script.display());
    fs::read(script).unwrap()
}

#[test]
fn restore_with_an_unreadable_receipt_fails_and_changes_nothing() {
    let (dir, paths) = paths_in("restore-unreadable");
    let before = synced(&paths, &receipt("a-id", "ls", Mode::Redirect));
    fs::write(paths.receipts.join("other.toml"), "id = [not toml").unwrap();
    let msg = restore(&paths, "a-id").unwrap_err().to_string();
    assert!(msg.contains("could not be read"), "message: {msg}");
    assert_eq!(
        receipts::load(&paths, "a-id").unwrap().replaces.len(),
        1,
        "restore dropped the takeover from the receipt"
    );
    let script = native(&paths);
    assert!(script.exists(), "restore removed {}", script.display());
    assert_eq!(fs::read(script).unwrap(), before, "restore rewrote the script");
    fs::remove_dir_all(dir).ok();
}

#[test]
fn apply_with_an_unreadable_receipt_fails_and_changes_nothing() {
    let (dir, paths) = paths_in("apply-unreadable");
    let r = receipt("eza", "ls", Mode::Redirect);
    let before = synced(&paths, &r);
    fs::write(paths.receipts.join("other.toml"), "id = [not toml").unwrap();
    let manifest = "name = \"eza\"\nrepository = \"https://github.com/a/eza\"\nbinaries = [\"eza\"]";
    let app = App {
        manifest: crate::manifest::Manifest::parse(manifest, "eza").unwrap(),
        meta: Default::default(),
    };
    let msg = apply(&paths, &app, &["cat".to_string()], Mode::Redirect)
        .unwrap_err()
        .to_string();
    assert!(msg.contains("could not be read"), "message: {msg}");
    assert_eq!(receipts::load(&paths, "eza").unwrap(), r, "apply changed the receipt");
    assert_eq!(fs::read(native(&paths)).unwrap(), before, "apply rewrote the script");
    fs::remove_dir_all(dir).ok();
}

#[test]
fn restore_with_good_receipts_opens_the_original_again() {
    let (dir, paths) = paths_in("restore-good");
    synced(&paths, &receipt("a-id", "ls", Mode::Redirect));
    let msg = restore(&paths, "a-id").unwrap();
    assert!(msg.contains("opens the original again"), "message: {msg}");
    let script = native(&paths);
    assert!(!script.exists(), "no takeovers left, yet {} remains", script.display());
    fs::remove_dir_all(dir).ok();
}

#[test]
fn a_failed_restore_can_be_retried_without_losing_other_names() {
    let (dir, paths) = paths_in("restore-retry");
    let first = receipt("a-id", "ls", Mode::Redirect);
    let other = receipt("b-id", "cat", Mode::Retire);
    let other_only = synced(&paths, &other);
    let both = synced(&paths, &first);
    let script = native(&paths);
    let blocked = script.with_extension(format!("tmp{}", std::process::id()));
    fs::create_dir(&blocked).unwrap();

    assert!(restore(&paths, "a-id").is_err());
    assert_eq!(receipts::load(&paths, "a-id").unwrap(), first);
    assert_eq!(receipts::load(&paths, "b-id").unwrap(), other);
    assert_eq!(fs::read(&script).unwrap(), both);

    fs::remove_dir(&blocked).unwrap();
    restore(&paths, "a-id").unwrap();
    assert_eq!(fs::read(&script).unwrap(), other_only);
    assert!(receipts::load(&paths, "a-id").unwrap().replaces.is_empty());
    fs::remove_dir_all(dir).ok();
}

#[test]
fn a_failed_restore_of_the_last_name_rebuilds_the_removed_script() {
    let (dir, paths) = paths_in("restore-last");
    let first = receipt("a-id", "ls", Mode::Retire);
    let before = synced(&paths, &first);
    let blocked = generated(&paths, if cfg!(windows) { Family::Sh } else { Family::PowerShell });
    fs::create_dir(&blocked).unwrap();

    let error = restore(&paths, "a-id").unwrap_err();
    assert!(error.to_string().contains(&blocked.display().to_string()));
    assert_eq!(receipts::load(&paths, "a-id").unwrap(), first);
    assert_eq!(fs::read(native(&paths)).unwrap(), before);

    fs::remove_dir(&blocked).unwrap();
    restore(&paths, "a-id").unwrap();
    assert!(!native(&paths).exists());
    fs::remove_dir_all(dir).ok();
}

#[test]
fn a_failed_restore_leaves_a_name_since_taken_by_another_app() {
    let (dir, paths) = paths_in("restore-taken");
    let unclaimed = receipt("a-id", "cat", Mode::Retire);
    let mut cleared = unclaimed.clone();
    let mut before = std::mem::take(&mut cleared.replaces);
    before.extend(receipt("a-id", "ls", Mode::Redirect).replaces);
    receipts::save(&paths, &cleared).unwrap();
    let owner = receipt("b-id", "ls", Mode::Retire);
    synced(&paths, &owner);

    recover_restore(&paths, cleared, before, Error::new("write failed"));
    assert_eq!(receipts::load(&paths, "a-id").unwrap(), unclaimed);
    assert_eq!(receipts::load(&paths, "b-id").unwrap(), owner);
    assert!(!behind(&paths));
    fs::remove_dir_all(dir).ok();
}

#[test]
fn recovery_skips_changed_missing_or_unreadable_receipts() {
    let (dir, paths) = paths_in("restore-changed");
    let mut cleared = receipt("a-id", "ls", Mode::Retire);
    let before = std::mem::take(&mut cleared.replaces);
    let recover = || recover_restore(&paths, cleared.clone(), before.clone(), Error::new("write failed"));

    let newer = receipt("a-id", "cat", Mode::Redirect);
    receipts::save(&paths, &newer).unwrap();
    recover();
    assert_eq!(receipts::load(&paths, "a-id").unwrap(), newer);
    receipts::delete(&paths, "a-id").unwrap();
    recover();
    assert!(receipts::load(&paths, "a-id").is_none());

    receipts::save(&paths, &cleared).unwrap();
    fs::write(paths.receipts.join("other.toml"), "id = [").unwrap();
    assert!(recover().to_string().contains("other.toml"));
    assert_eq!(receipts::load(&paths, "a-id").unwrap(), cleared);
    fs::remove_dir_all(dir).ok();
}

#[test]
fn a_failed_restore_reports_both_the_script_and_receipt_errors() {
    let (dir, paths) = paths_in("restore-save");
    let mut cleared = receipt("a-id", "ls", Mode::Redirect);
    let before = std::mem::take(&mut cleared.replaces);
    receipts::save(&paths, &cleared).unwrap();
    fs::create_dir(paths.receipts.join(format!("a-id.tmp{}", std::process::id()))).unwrap();
    let error = recover_restore(&paths, cleared, before, Error::new("script failed")).to_string();
    assert!(
        error.contains("script failed") && error.contains("a-id.toml"),
        "{error}"
    );
    fs::remove_dir_all(dir).ok();
}

#[test]
fn a_restore_while_powershell_answers_is_not_undone() {
    let (dir, paths) = paths_in("restore-during-sync");
    synced(&paths, &receipt("a-id", "ls", Mode::Redirect));
    let file = dir.join("profile.ps1");
    let profile = || Profile {
        family: Family::PowerShell,
        file: file.clone(),
    };
    let (during, there) = (paths.clone(), profile());
    let there = std::cell::Cell::new(Some(there));
    let restored_meanwhile: Allowed = Box::new(move || {
        let mut r = receipts::load(&during, "a-id").unwrap();
        r.replaces.clear();
        receipts::save(&during, &r).unwrap();
        sync_with(&during, vec![(there.take().unwrap(), Box::new(|| true))]).unwrap();
        true
    });
    sync_with(&paths, vec![(profile(), restored_meanwhile)]).unwrap();
    assert!(!generated(&paths, Family::PowerShell).exists(), "the script came back");
    assert!(!file.exists(), "the profile line came back");
    fs::remove_dir_all(dir).ok();
}
