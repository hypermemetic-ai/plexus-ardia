//! Axon starts this process over stdio. The trusted launcher chooses the role.
#![forbid(unsafe_code)]
use plexus::Caller;
use plexus_ardia::{Access, Browser, Role, server};
use rustix::process::geteuid;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

const HELP: &str = "\
plexus-ardia 0.1.0

  plexus-ardia [serve] [--data-dir PATH] [--role reader|operator]
  plexus-ardia browser [--data-dir PATH] [--binary FILE] [--background]

Serve Ardia over native Plexus stdio, or start a dedicated browser.
Handoff needs a window. Leave out --background for human interaction.
The default role is reader. Configure the role at process startup.
The directory defaults to $XDG_DATA_HOME/plexus-ardia/browser or
$HOME/.local/share/plexus-ardia/browser. It must be private (mode 0700).
Environment overrides are PLEXUS_ARDIA_DATA_DIR, PLEXUS_ARDIA_ROLE and
PLEXUS_ARDIA_BIN. Command-line options take precedence.

  plexus-ardia browser
  axon --run plexus-ardia ardia status
  axon --run 'plexus-ardia --role operator' ardia tabs open --url https://example.org/";

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn default_directory() -> io::Result<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .map(|base| base.join("plexus-ardia/browser"))
        .ok_or_else(|| invalid("Set --data-dir or HOME."))
}

fn launch(dir: PathBuf, binary: Option<OsString>, background: bool) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != geteuid().as_raw() {
        return Err(invalid(
            "Use a private directory owned by this account, mode 0700.",
        ));
    }
    let binary = binary
        .or_else(|| env::var_os("PLEXUS_ARDIA_BIN"))
        .or_else(|| {
            let file = env::current_exe()
                .ok()?
                .parent()?
                .parent()?
                .join("ardia/bin/ardia");
            file.is_file().then(|| file.into_os_string())
        })
        .ok_or_else(|| {
            invalid("Run scripts/fetch-ardia or specify the Ardia browser with --binary FILE.")
        })?;
    let mut arg = OsString::from("--data-dir=");
    arg.push(dir);
    let mut command = Command::new(binary);
    command.arg("--no-onboarding").arg(arg);
    if background {
        command.arg("--background");
    }
    Err(command.exec())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut browser = false;
    let mut directory = env::var_os("PLEXUS_ARDIA_DATA_DIR");
    let mut role = None;
    let mut binary = None;
    let mut background = false;
    let mut args = env::args_os().skip(1).peekable();
    match args.peek().and_then(|s| s.to_str()) {
        Some("browser") => {
            browser = true;
            args.next();
        }
        Some("serve") => {
            args.next();
        }
        _ => {}
    }
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| invalid("Missing option value."))
        };
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("-V" | "--version") => {
                println!("plexus-ardia {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--data-dir") => directory = Some(value()?),
            Some("--role") if !browser => role = Some(value()?),
            Some("--binary") if browser => binary = Some(value()?),
            Some("--background") if browser => background = true,
            _ => return Err(invalid("Unknown argument. Run plexus-ardia --help.")),
        }
    }
    let dir = match directory {
        Some(p) => PathBuf::from(p),
        None => default_directory()?,
    };
    if !dir.is_absolute() || dir.join("ArdiaControl.sock").as_os_str().len() >= 104 {
        return Err(invalid(
            "Use an absolute data directory with a short Unix socket path.",
        ));
    }
    if browser {
        return launch(dir, binary, background);
    }
    let configured = role
        .or_else(|| env::var_os("PLEXUS_ARDIA_ROLE"))
        .unwrap_or_else(|| "reader".into());
    let role = match configured.to_str() {
        Some("reader") => Role::Reader,
        Some("operator") => Role::Operator,
        _ => return Err(invalid("Use the reader or operator role.")),
    };
    let access = Access::default();
    access.grant("stdio", role);
    Arc::new(server(Browser::new(dir), access))
        .serve_as(plexus::stdio::stdio(), Caller::new("stdio"))
        .await
}
