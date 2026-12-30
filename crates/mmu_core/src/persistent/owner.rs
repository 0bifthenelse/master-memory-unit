//! The process that made a lock or a dirty token, so that others see when a killed writer is gone.
use std::fs;
use std::io;
use std::sync::OnceLock;

/// Fields of a line: boot id, pid namespace, time namespace, process id, start time.
const FIELD_COUNT: usize = 5;

/// `OWNER=...` line of this process. `None` where `/proc` does not describe this process.
pub fn owner_line() -> Option<&'static str> {
    static LINE: OnceLock<Option<String>> = OnceLock::new();
    LINE.get_or_init(build_owner_line).as_deref()
}

fn build_owner_line() -> Option<String> {
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let namespace = |kind: &str| -> Option<String> {
        let link = fs::read_link(format!("/proc/self/ns/{kind}")).ok()?;
        Some(link.to_str()?.to_string())
    };
    let pid = std::process::id();
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    if stat.split(' ').next()? != pid.to_string() {
        return None;
    }
    let (_, start) = state_and_start(&stat)?;
    Some(format!(
        "OWNER={}\t{}\t{}\t{pid}\t{start}\n",
        boot.trim(),
        namespace("pid")?,
        namespace("time")?,
    ))
}

/// Process state and start time. The name before them can hold spaces and brackets.
fn state_and_start(stat: &str) -> Option<(&str, &str)> {
    let (_, after_name) = stat.rsplit_once(')')?;
    let mut fields = after_name.split_whitespace();
    let state = fields.next()?;
    Some((state, fields.nth(18)?))
}

fn owner_fields(line: &str) -> Option<Vec<&str>> {
    let line = line.strip_prefix("OWNER=")?.strip_suffix('\n')?;
    let fields: Vec<&str> = line.split('\t').collect();
    (fields.len() == FIELD_COUNT).then_some(fields)
}

/// True only when `raw` is a complete owner line from this machine start and these namespaces, and
/// its process has ended. Every doubt gives false.
pub fn is_owner_gone(raw: &str) -> bool {
    let (Some(owner), Some(own)) = (owner_fields(raw), owner_line().and_then(owner_fields)) else {
        return false;
    };
    if owner[..3] != own[..3] {
        return false;
    }
    let (pid, start) = (owner[3], owner[4]);
    if pid.parse::<u32>().is_err() || start.parse::<u64>().is_err() {
        return false;
    }
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => state_and_start(&stat)
            .is_some_and(|(state, now)| matches!(state, "Z" | "X") || now != start),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_line_of_an_ended_process_is_gone() {
        let own = owner_line().unwrap();
        assert!(!is_owner_gone(own));

        let mut child = std::process::Command::new("true").spawn().unwrap();
        let ended = child.id().to_string();
        child.wait().unwrap();
        let parts: Vec<&str> = own.split('\t').collect();
        let line = |boot: &str, pid: &str| [boot, parts[1], parts[2], pid, parts[4]].join("\t");
        assert!(is_owner_gone(&line(parts[0], &ended)));
        assert!(is_owner_gone(&own.replace(parts[4], "1\n")));
        assert!(!is_owner_gone(line(parts[0], &ended).trim_end()));
        assert!(!is_owner_gone(&line("OWNER=other-boot", &ended)));
        assert!(!is_owner_gone(""));
    }
}
