//! Address of the private Redis, and the checks that refuse a system Redis.
//! The service manager starts Redis. A server that starts its own can end up with two on one socket.
use super::ShortMemoryClient;

/// Address of the private Redis: `MMU_SHORT_REDIS_ADDR`, else the socket of the user's own service.
pub fn redis_addr() -> Result<String, String> {
    if let Ok(addr) = std::env::var("MMU_SHORT_REDIS_ADDR") {
        return Ok(addr);
    }
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(dir) if !dir.is_empty() => Ok(format!("redis+unix://{dir}/master-memory/redis.sock")),
        _ => Err("DEDICATED_REDIS_REQUIRED: set MMU_SHORT_REDIS_ADDR".to_string()),
    }
}

fn dedicated_socket(addr: &str) -> Result<&str, String> {
    addr.strip_prefix("redis+unix://")
        .filter(|socket| socket.starts_with('/') && !socket.ends_with('/'))
        .ok_or_else(|| "DEDICATED_REDIS_REQUIRED: expected redis+unix:///<socket path>".to_string())
}

/// Connects to `addr` and accepts it only when it is private: no port, one database, this socket.
pub fn verify_dedicated(addr: &str) -> Result<(), String> {
    let socket = dedicated_socket(addr)?;
    let unavailable = |error| format!("SHORT_MEMORY_UNAVAILABLE: {socket}: {error}");
    let mut client = ShortMemoryClient::open(addr).map_err(unavailable)?;
    for (key, expected) in [("port", "0"), ("databases", "1"), ("unixsocket", socket)] {
        let found = client.config_get(key).map_err(unavailable)?;
        if found.as_deref() != Some(expected) {
            return Err(format!(
                "DEDICATED_REDIS_REQUIRED: {key} is {}, expected {expected}",
                found.as_deref().unwrap_or("not set")
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_unix_socket_with_an_absolute_path_is_accepted() {
        for addr in [
            "redis://127.0.0.1:6379",
            "redis+unix://relative.sock",
            "redis+unix:///",
            "/run/redis.sock",
        ] {
            assert_eq!(
                dedicated_socket(addr),
                Err("DEDICATED_REDIS_REQUIRED: expected redis+unix:///<socket path>".to_string())
            );
        }
        assert_eq!(
            dedicated_socket("redis+unix:///srv/redis.sock"),
            Ok("/srv/redis.sock")
        );
    }

    #[test]
    fn a_missing_socket_is_named_in_the_error() {
        let error = verify_dedicated("redis+unix:///no_such_folder/redis.sock").unwrap_err();
        assert!(
            error.starts_with("SHORT_MEMORY_UNAVAILABLE: /no_such_folder/redis.sock: "),
            "{error}"
        );
    }
}
