use super::*;
use std::{
    fs,
    process::Command,
    time::{Duration, SystemTime},
};

#[tokio::test]
async fn start_sweeps_only_old_dead_private_temporaries() {
    let fixture = Fixture::new();
    let paths = smith_runtime::host::paths(&fixture.config(), fixture.project.path()).unwrap();
    let dir = paths.directory();
    fs::create_dir_all(dir.join("nested")).unwrap();
    let logs = fixture.home.path().join(".smith/logs");
    fs::create_dir_all(&logs).unwrap();
    let old = SystemTime::now() - Duration::from_secs(7200);
    let write = |path| fs::File::create(path).unwrap().set_modified(old).unwrap();
    for n in 0..503 {
        write(logs.join(format!("{n}.log")));
    }
    let mut dead = Command::new("/usr/bin/true").spawn().unwrap();
    dead.wait().unwrap();
    let pid = dead.id();
    let mut live = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let stale = dir.join(format!(".s.checkpoint.bin.{pid}.0.tmp"));
    write(stale.clone());
    let fresh = dir.join(format!(".fresh.{pid}.1.tmp"));
    fs::write(&fresh, "fresh").unwrap();
    let link = dir.join(format!(".link.{pid}.2.tmp"));
    std::os::unix::fs::symlink(&stale, &link).unwrap();
    let kept = [
        format!(".live.{}.1.tmp", live.id()),
        format!(".own.{}.1.tmp", std::process::id()),
        format!("nested/.other.{pid}.0.tmp"),
        format!("plain.{pid}.0.tmp"),
        format!(".bad.{pid}.x.tmp"),
        ".stray.tmp".into(),
        "s.snapshot.json".into(),
        "s.checkpoint.bin".into(),
        "s.jsonl".into(),
    ];
    for name in &kept {
        write(dir.join(name));
    }
    let host = start(fixture.request(HostSurface::Headless)).await.unwrap();
    for _ in 0..100 {
        if !stale.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    host.shutdown().await.unwrap();
    live.kill().unwrap();
    live.wait().unwrap();
    assert!(!stale.exists());
    for name in kept {
        assert!(dir.join(&name).exists(), "{name}");
    }
    assert!(link.is_symlink());
    assert!(fresh.exists());
    assert_eq!(fs::read_dir(logs).unwrap().count(), 503);
}
