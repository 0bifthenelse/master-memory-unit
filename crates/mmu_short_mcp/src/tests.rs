use super::*;
use mmu_core::MemoryRecord;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod context_packs;
mod entries;
mod locking;
mod promoting;
mod protocol;
mod startup;

struct TestRedis {
    child: Option<Child>,
    dir: PathBuf,
    config_path: PathBuf,
    socket_path: PathBuf,
    pub addr: String,
}

impl TestRedis {
    fn start() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mmu_short_mcp_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // A unix socket confined to this test's own unique temp dir can
        // never collide with another concurrently-running test's instance.
        let socket_path = dir.join("REDIS.SOCK");
        let config_path = dir.join("redis.conf");
        {
            let mut file = std::fs::File::create(&config_path).unwrap();
            writeln!(
                file,
                "port 0\nunixsocket {}\ndir {}\nmaxmemory 8gb\nmaxmemory-policy allkeys-lru\nappendonly no\nsave \"\"\nprotected-mode no\ndaemonize no\ndatabases 1\n",
                socket_path.display(),
                dir.display()
            )
            .unwrap();
        }

        let mut redis = TestRedis {
            child: None,
            addr: format!("redis+unix://{}", socket_path.display()),
            dir,
            config_path,
            socket_path,
        };
        redis.restart();
        redis
    }

    fn restart(&mut self) {
        self.stop();
        let child = Command::new("redis-server")
            .arg(&self.config_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("redis-server must be installed to run short_mcp live tests");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if UnixStream::connect(&self.socket_path).is_ok() {
                break;
            }
            if Instant::now() > deadline {
                panic!(
                    "redis-server did not become ready on socket {}",
                    self.socket_path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.child = Some(child);
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for TestRedis {
    fn drop(&mut self) {
        self.stop();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn temp_handler() -> (ShortMcpHandler, TestRedis, PathBuf) {
    let server = TestRedis::start();
    let memory_root = std::env::temp_dir().join(format!(
        "mmu_short_mcp_memroot_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let handler = ShortMcpHandler::new(&server.addr, &memory_root).unwrap();
    (handler, server, memory_root)
}
