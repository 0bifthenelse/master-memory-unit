//! Address of the private Redis.
//! The service manager starts Redis. A server that starts its own can end up with two on one socket.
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

/// Socket path of `redis+unix:///<absolute path>`.
pub(super) fn dedicated_socket(addr: &str) -> Result<&str, String> {
    addr.strip_prefix("redis+unix://")
        .filter(|socket| socket.starts_with('/') && !socket.ends_with('/'))
        .ok_or_else(|| "DEDICATED_REDIS_REQUIRED: expected redis+unix:///<socket path>".to_string())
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
}
