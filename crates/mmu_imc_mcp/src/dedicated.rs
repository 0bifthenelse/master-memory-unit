use mmu_core::ShortMemoryClient;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_REDIS_ADDR: &str = "redis+unix:///run/mmu-stm/REDIS.SOCK";

pub(super) fn resolve_dedicated_redis_addr_value(addr: &str) -> Result<String, String> {
    if addr != DEFAULT_REDIS_ADDR {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: expected {DEFAULT_REDIS_ADDR}"
        ));
    }
    Ok(addr.to_string())
}

pub(super) fn resolve_dedicated_redis_addr() -> Result<String, String> {
    let addr = env::var("MMU_SHORT_REDIS_ADDR").unwrap_or_else(|_| DEFAULT_REDIS_ADDR.to_string());
    resolve_dedicated_redis_addr_value(&addr)
}

fn verify_dedicated_redis(client: &mut ShortMemoryClient, socket: &str) -> Result<(), String> {
    let pong = client.ping().map_err(|error| error.to_string())?;
    if pong != "PONG" {
        return Err(format!("DEDICATED_REDIS_REQUIRED: PING returned {pong}"));
    }
    let port = client
        .config_get("port")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "DEDICATED_REDIS_REQUIRED: CONFIG GET port returned no value".to_string())?;
    if port != "0" {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: CONFIG GET port returned {port}, expected 0"
        ));
    }
    let databases = client
        .config_get("databases")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "DEDICATED_REDIS_REQUIRED: CONFIG GET databases returned no value".to_string()
        })?;
    if databases != "1" {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: CONFIG GET databases returned {databases}, expected 1"
        ));
    }
    let configured_socket = client
        .config_get("unixsocket")
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "DEDICATED_REDIS_REQUIRED: CONFIG GET unixsocket returned no value".to_string()
        })?;
    if configured_socket != socket {
        return Err(format!(
            "DEDICATED_REDIS_REQUIRED: expected unix socket {socket}, found {configured_socket}"
        ));
    }
    Ok(())
}

pub(super) fn ensure_dedicated_redis_at(
    addr: &str,
    socket: &str,
    redis_dir: &Path,
    config_path: &Path,
    redis_binary: &str,
) -> Result<(), String> {
    if let Ok(mut client) = ShortMemoryClient::open(addr) {
        return verify_dedicated_redis(&mut client, socket);
    }

    fs::create_dir_all(redis_dir).map_err(|error| error.to_string())?;
    fs::set_permissions(redis_dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    Command::new(redis_binary)
        .arg(config_path)
        .arg("--daemonize")
        .arg("yes")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("DEDICATED_REDIS_REQUIRED: cannot spawn redis-server: {error}"))?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last_error = "socket did not become ready".to_string();
    while Instant::now() < deadline {
        match ShortMemoryClient::open(addr) {
            Ok(mut client) => match verify_dedicated_redis(&mut client, socket) {
                Ok(()) => return Ok(()),
                Err(error) => return Err(error),
            },
            Err(error) => last_error = error.to_string(),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "DEDICATED_REDIS_REQUIRED: {last_error}; socket {socket} was not ready within 5 seconds"
    ))
}

pub(super) fn ensure_dedicated_redis() -> Result<(), String> {
    let addr = resolve_dedicated_redis_addr()?;
    ensure_dedicated_redis_at(
        &addr,
        "/run/mmu-stm/REDIS.SOCK",
        Path::new("/run/mmu-stm"),
        Path::new("/master/storage/alpha/repository/master/memory/config/REDIS_CONF"),
        "/usr/bin/redis-server",
    )
}
