//! `vault-keyring register`: makes this program the keyring of the session
//! bus.

use std::path::{Path, PathBuf};

use zbus::Connection;

use super::{DONE, fail, report};
use crate::bus::{BUS, BUS_NAME, BUS_PATH};
use crate::config::{self, Inputs};

const PROGRAM: &str = "vault-keyring";

/// Runs `vault-keyring register`.
pub async fn run() -> u8 {
    let inputs = match Inputs::from_process() {
        Ok(inputs) => inputs,
        Err(error) => return report(&error.into()),
    };
    let data_dir = data_dir(&inputs);
    // The bus starts the program with its own environment, so the files have
    // to be complete without this shell's.
    if let Err(problems) = config::load(&inputs.files_only()) {
        return report(&problems);
    }
    match register(data_dir).await {
        Ok(()) => DONE,
        Err(error) => fail(&error),
    }
}

async fn register(data_dir: Option<PathBuf>) -> Result<(), String> {
    let program = this_program()?;
    let services = data_dir.ok_or("neither XDG_DATA_HOME nor HOME says where the service file goes")?.join("dbus-1/services");
    let file = services.join(format!("{BUS_NAME}.service"));
    let bus = Connection::session().await.map_err(|error| format!("cannot reach the session bus: {error}"))?;

    if let Some(owner) = owner(&bus).await?.filter(|owner| !owner.is_ours()) {
        return Err(format!("another program already provides the keyring: {owner}. Stop it, and then register again."));
    }
    if let Some(other) = other_provider(&file)? {
        return Err(format!("another program already provides the keyring: {} runs `{other}`. Remove that file first.", file.display()));
    }

    let contents = format!("[D-BUS Service]\nName={BUS_NAME}\nExec={} serve\n", quoted(&program)?);
    write(&file, &contents).map_err(|error| format!("cannot write {}: {error}", file.display()))?;
    call(&bus, "ReloadConfig", &()).await?;
    // The bus says whether it started a process, because a program may use the
    // keyring at the same moment.
    let started = start(&bus).await;
    if started == Ok(Started::AlreadyRunning) && owner(&bus).await?.is_none_or(|owner| owner.is_ours()) {
        // Nothing shows what the bus will start next.
        println!("Wrote {}.", file.display());
        println!("A {PROGRAM} process is running. It keeps its settings until it exits.");
        println!("The registration is not checked: run `{PROGRAM} register` again once that process has exited.");
        return Ok(());
    }
    prove(&bus, &program, started).await.map_err(|error| {
        format!(
            "{} was written, and {error}. The bus reads `dbus-1/services` in the XDG_DATA_HOME it was started with, or else in `.local/share` in the home directory of the user's account.",
            file.display()
        )
    })?;

    println!("The session bus now starts {} as the keyring.", program.display());
    Ok(())
}

#[derive(PartialEq, Eq)]
enum Started {
    Now,
    AlreadyRunning,
}

/// Has the bus start the keyring. Nothing else shows which service file it
/// uses, or that the program runs in the environment of the bus.
async fn start(bus: &Connection) -> Result<Started, String> {
    const ALREADY_RUNNING: u32 = 2;
    let answer: u32 = call(bus, "StartServiceByName", &(BUS_NAME, 0u32)).await?.body().deserialize().map_err(|error| error.to_string())?;
    Ok(if answer == ALREADY_RUNNING { Started::AlreadyRunning } else { Started::Now })
}

/// Checks that what the bus started is this program.
async fn prove(bus: &Connection, program: &Path, started: Result<Started, String>) -> Result<(), String> {
    started?;
    match owner(bus).await? {
        Some(owner) if owner.command.first().is_some_and(|started| Path::new(started) == program) => Ok(()),
        Some(owner) => Err(format!("the session bus uses another program: {owner}")),
        None => Err("the keyring stopped as soon as it was started".to_owned()),
    }
}

async fn call<B: serde::Serialize + zbus::DynamicType>(bus: &Connection, member: &str, body: &B) -> Result<zbus::Message, String> {
    bus.call_method(Some(BUS), BUS_PATH, Some(BUS), member, body)
        .await
        .map_err(|error| format!("the session bus refused {member}: {error}"))
}

/// `$XDG_DATA_HOME`, or `~/.local/share` when that is unset, empty or
/// relative.
fn data_dir(inputs: &Inputs) -> Option<PathBuf> {
    match inputs.env.get("XDG_DATA_HOME").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => Some(dir),
        _ => inputs.home.as_ref().map(|home| home.join(".local/share")),
    }
}

/// The path this program was started by, with its symbolic links as they are:
/// a package manager points the link at each new version.
fn this_program() -> Result<PathBuf, String> {
    let running = std::env::current_exe().map_err(|error| format!("cannot find this program's file: {error}"))?;
    let named = PathBuf::from(std::env::args_os().next().unwrap_or_default());
    let candidate = if named.components().count() > 1 {
        std::path::absolute(&named).ok()
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&named))
            .find(|file| file.is_file())
    };
    let is_this = |file: &PathBuf| std::fs::canonicalize(file).is_ok_and(|target| target == running);
    Ok(candidate.filter(is_this).unwrap_or(running))
}

/// A process that has the keyring's name on the bus.
struct Owner {
    pid: u32,
    command: Vec<String>,
}

impl Owner {
    fn is_ours(&self) -> bool {
        self.command.first().is_some_and(|program| is_this_program(program))
    }
}

impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let program = self.command.first().map_or("a program that cannot be looked at", String::as_str);
        write!(f, "{program}, process {}", self.pid)
    }
}

async fn owner(bus: &Connection) -> Result<Option<Owner>, String> {
    let has_owner: bool = call(bus, "NameHasOwner", &(BUS_NAME,)).await?.body().deserialize().map_err(|error| error.to_string())?;
    if !has_owner {
        return Ok(None);
    }
    let pid: u32 = call(bus, "GetConnectionUnixProcessID", &(BUS_NAME,)).await?.body().deserialize().map_err(|error| error.to_string())?;
    let command = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let command =
        command.split(|byte| *byte == 0).filter(|part| !part.is_empty()).map(|part| String::from_utf8_lossy(part).into()).collect();
    Ok(Some(Owner { pid, command }))
}

/// What an existing service file runs, when that is not this program.
fn other_provider(file: &Path) -> Result<Option<String>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {}: {error}", file.display())),
    };
    let command = text.lines().find_map(|line| line.trim().strip_prefix("Exec=")).unwrap_or_default().trim();
    let program = command.strip_suffix(" serve").unwrap_or(command).trim_matches('\'');
    Ok((!is_this_program(program)).then(|| command.to_owned()))
}

fn is_this_program(path: &str) -> bool {
    Path::new(path).file_name().is_some_and(|name| name == PROGRAM)
}

/// A program's path as the bus reads it in a service file, where words are
/// split and quoted as in a shell.
fn quoted(program: &Path) -> Result<String, String> {
    let text = program.to_str().filter(|text| !text.contains(['\n', '\'']));
    let text = text.ok_or_else(|| format!("the path {} cannot be written in a service file", program.display()))?;
    let plain = text.chars().all(|character| character.is_ascii_alphanumeric() || "/._-+@".contains(character));
    Ok(if plain { text.to_owned() } else { format!("'{text}'") })
}

/// Replaces a file whole, so that the bus never reads a part of it.
fn write(file: &Path, contents: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(file).is_ok_and(|current| current == contents) {
        return Ok(());
    }
    let dir = file.parent().expect("the service file is in a directory");
    std::fs::create_dir_all(dir)?;
    let staged = dir.join(format!(".{BUS_NAME}.{}", std::process::id()));
    std::fs::write(&staged, contents)?;
    std::fs::rename(&staged, file)
}
