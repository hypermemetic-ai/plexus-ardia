use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_plexus-ardia"));
    command.env_clear();
    command
}

#[test]
fn launch_uses_a_dedicated_directory_and_preserves_spaces() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("browser data");
    let recorder = temp.path().join("record argv");
    fs::write(&recorder, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = data.join("plexus-ardia/browser");
    let result = command()
        .args(["browser", "--binary"])
        .arg(&recorder)
        .arg("--background")
        .env("XDG_DATA_HOME", &data)
        .env("PLEXUS_ARDIA_BIN", "/not-this")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        format!(
            "--no-onboarding\n--data-dir={}\n--background\n",
            dir.display()
        )
    );
    assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    let other = temp.path().join("second");
    let result = command()
        .args(["browser", "--data-dir"])
        .arg(&other)
        .env("PLEXUS_ARDIA_DATA_DIR", &dir)
        .env("PLEXUS_ARDIA_BIN", recorder)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        format!("--no-onboarding\n--data-dir={}\n", other.display())
    );
}

#[test]
fn rejects_untrusted_or_ambiguous_launch_settings() {
    let temp = tempfile::tempdir().unwrap();
    let link = temp.path().join("link");
    symlink(temp.path(), &link).unwrap();
    for args in [
        vec!["--role", "root"],
        vec!["serve", "--role", ""],
        vec!["serve", "--binary", "/usr/bin/true"],
        vec!["serve", "--background"],
        vec!["browser", "--role", "operator"],
        vec!["browser", "--data-dir", "relative"],
        vec![
            "browser",
            "--data-dir",
            link.to_str().unwrap(),
            "--binary",
            "/usr/bin/true",
        ],
        vec!["browser", "--unknown"],
    ] {
        let result = command()
            .env("HOME", temp.path())
            .args(&args)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{args:?} accepted");
        assert!(result.stdout.is_empty(), "{args:?} polluted stdout");
    }
    assert!(!temp.path().join(".local").exists());
}

#[test]
fn help_and_version_need_no_browser_or_home() {
    let output = command().arg("--help").output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout).unwrap().contains("reader"));
    let output = command().arg("--version").output().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        concat!("plexus-ardia ", env!("CARGO_PKG_VERSION"))
    );
}
