//! Optional integration tests for both account helper operations. Require
//! unprivileged user namespaces, rustc and an executable Cargo target dir.
//! No real elevation, accounts, gpasswd, chsh or mounted /proc. A child
//! running inside the same synthetic root obtains the public file revisions.

mod common;

use common::Sandbox;
use niridesk_config::accounts::{LocalAccounts, LoginShellCatalog, authorization_tick};
use niridesk_config::proof;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_niridesk-accounts");
const ACTOR: &str = "1301";
const TARGET: &str = "1302";
const DATABASE: &str = "reader:x:1301:\nwriter:x:1302:\nwheel:x:998:reader,writer\nvideo:x:985:";
const SHADOW: &str = "wheel:!::reader,writer\nvideo:!::";
const PLACEHOLDER: &str =
    "$y$fixture$sample$...........................................:1:0:99999:7:::";

impl Sandbox {
    fn private(&self, path: &str, body: &str) {
        self.seed(path, body);
        fs::set_permissions(self.0.join(path), fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn accounts() -> Self {
        let root = Self::new(PROGRAM);
        let seal = proof::new_nonce().unwrap();
        root.seed("fixture/seal", &seal);
        root.seed("dev/null", "");
        root.seed("etc/login.defs", "UID_MIN 1000\nUID_MAX 60000\n");
        root.seed(
            "etc/nsswitch.conf",
            "passwd: files systemd\ngroup: files [SUCCESS=merge] systemd\n",
        );
        root.seed("etc/shells", "/usr/bin/bash\n");
        root.seed("etc/passwd", "reader:x:1301:1301::/home/reader:/usr/bin/bash\nwriter:x:1302:1302::/home/writer:/usr/bin/bash\n");
        root.seed("etc/group", &format!("{DATABASE}\n"));
        root.private("etc/gshadow", &format!("{SHADOW}\n"));
        root.private(
            "etc/shadow",
            &format!("reader:{PLACEHOLDER}\nwriter:{PLACEHOLDER}\n"),
        );
        // A copy of the test program stands in for a listed shell. Never
        // install a real interpreter in the fixture.
        let driver = std::env::current_exe().unwrap();
        fs::copy(&driver, root.0.join("driver")).unwrap();
        fs::copy(driver, root.0.join("usr/bin/bash")).unwrap();

        let tool = root.0.join("usr/bin/gpasswd");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/mock_utility.rs");
        let status = Command::new("/usr/bin/timeout")
            .args(["-k", "1s", "45s", "rustc", "--edition=2024"])
            .arg(src)
            .arg("-o")
            .arg(&tool)
            .env("TEST_ROOT_SEAL", &seal)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        for path in ["usr/bin/gpasswd", "usr/bin/bash"] {
            fs::set_permissions(root.0.join(path), fs::Permissions::from_mode(0o755)).unwrap();
        }
        root
    }

    fn review(&self, action: &str) -> Vec<String> {
        let out = self
            .command(ACTOR)
            .env("SYNTHETIC_REQUEST", action)
            .args([
                "/driver",
                "--ignored",
                "--nocapture",
                "--exact",
                "isolated_accounts_protocol",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = std::str::from_utf8(&out.stdout).unwrap();
        let line = stdout
            .split_once("WIRE=")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap();
        let mut args: Vec<String> = line.split(' ').map(String::from).collect();
        assert_eq!(args.len(), if action.starts_with("login-") { 7 } else { 8 });
        args.push(authorization_tick().to_string());
        args
    }

    fn invoke(&self, actor: &str, args: &[String], status: i32, expected_run: bool) {
        let out = self
            .command(actor)
            .env("PRIVATE_SAMPLE", "sensitive")
            .arg("/helper")
            .args(args)
            .output()
            .unwrap();
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
        assert_eq!(out.status.code(), Some(status));
        let marker = self.0.join("fixture/invoked");
        assert_eq!(marker.exists(), expected_run);
        if expected_run {
            fs::remove_file(marker).unwrap();
        }
    }
}

// The in-root driver reads only the synthetic public files. The helper
// performs private checks later, in a separate namespace invocation.
fn request_in_sandbox(action: &str) {
    assert_eq!(std::process::id(), 1);
    assert_eq!(niridesk_fs::effective_uid(), 0);
    assert!(Path::new("/fixture/seal").is_file());
    assert!(!Path::new("/proc/self").exists());
    if let Some(action) = action.strip_prefix("login-") {
        let snapshot = LoginShellCatalog::read(ACTOR.parse().unwrap()).unwrap();
        // Do not accept the script fixture even when it is listed and
        // the simulated root owns the file and executable bit.
        assert!(!snapshot.shells().any(|path| path == "/usr/bin/zsh"));
        let target = match action {
            "set" => "/usr/bin/fish",
            "restore" => "/bin/sh",
            _ => panic!("unrecognized login action"),
        };
        let request = snapshot.prepare(target).unwrap();
        println!("WIRE={}", request.arguments().join(" "));
        return;
    }
    let snapshot = LocalAccounts::read().unwrap();
    let request = match action {
        "grant" => snapshot.prepare("writer", "video", true),
        "revoke" => snapshot.prepare("writer", "video", false),
        "demote" => snapshot.prepare("writer", "wheel", false),
        _ => panic!("unrecognized fixture action"),
    }
    .unwrap();
    println!("WIRE={}", request.arguments().join(" "));
}

#[test]
#[ignore = "requires unprivileged user namespaces and an executable target directory"]
fn isolated_accounts_protocol() {
    if let Ok(action) = std::env::var("SYNTHETIC_REQUEST") {
        return request_in_sandbox(&action);
    }
    let fx = Sandbox::accounts();
    let demote = fx.review("demote");
    fx.invoke(TARGET, &demote, 74, false);
    fx.invoke("0", &demote, 70, false);
    fx.invoke("1303", &demote, 70, false);
    fx.private(
        "etc/shadow",
        &format!("reader:!:1:0:99999:7:::\nwriter:{PLACEHOLDER}\n"),
    );
    fx.invoke(ACTOR, &demote, 68, false);
    fx.private(
        "etc/shadow",
        &format!("reader:{PLACEHOLDER}\nwriter:{PLACEHOLDER}\n"),
    );
    let mut late = fx.review("grant");
    late[8] = (authorization_tick() + 300).to_string();
    fx.invoke(ACTOR, &late, 71, false);
    if let Some(expired) = authorization_tick().checked_sub(35).filter(|t| *t >= 0) {
        late[8] = expired.to_string();
        fx.invoke(ACTOR, &late, 71, false);
    }
    let grant = fx.review("grant");
    // A public file, a mismatched private list or a separate group-admin
    // grant must fail before the utility runs. Never repair them implicitly.
    fx.seed("etc/gshadow", &format!("{SHADOW}\n"));
    fx.invoke(ACTOR, &grant, 66, false);
    fx.private("etc/gshadow", &format!("{SHADOW}reader\n"));
    fx.invoke(ACTOR, &grant, 66, false);
    fx.private("etc/gshadow", "wheel:!::reader,writer\nvideo:!:writer:\n");
    fx.invoke(ACTOR, &grant, 66, false);
    fx.private("etc/gshadow", &format!("{SHADOW}\n"));
    fx.seed("etc/group.lock", "");
    fx.invoke(ACTOR, &grant, 65, false);
    fs::remove_file(fx.0.join("etc/group.lock")).unwrap();

    fx.seed("fixture/args", "-a\nwriter\n--\nvideo");
    fx.seed("fixture/group", &format!("{DATABASE}writer\n"));
    fx.private("fixture/gshadow", &format!("{SHADOW}writer\n"));
    fx.invoke(ACTOR, &grant, 0, true);
    fx.invoke(ACTOR, &grant, 65, false);
    let undo = fx.review("revoke");
    fx.seed("fixture/args", "-d\nwriter\n--\nvideo");
    fx.seed("fixture/group", &format!("{DATABASE}\n"));
    fx.private("fixture/gshadow", &format!("{SHADOW}\n"));
    fx.invoke(ACTOR, &undo, 0, true);
    fx.invoke(ACTOR, &grant, 65, false);
    assert_eq!(
        fs::read_to_string(fx.0.join("etc/group")).unwrap(),
        format!("{DATABASE}\n")
    );
    assert_eq!(
        fs::read_to_string(fx.0.join("etc/gshadow")).unwrap(),
        format!("{SHADOW}\n")
    );

    let grant = fx.review("grant");
    fx.seed("fixture/args", "-a\nwriter\n--\nvideo");
    fx.invoke(ACTOR, &grant, 72, true); // exit 0 but no update
    fx.seed("fixture/group", &format!("{DATABASE}writer\n"));
    fx.invoke(ACTOR, &grant, 72, true); // only the public database changed
}

#[test]
#[ignore = "requires unprivileged user namespaces and an executable target directory"]
fn isolated_login_shell_protocol() {
    let fx = Sandbox::accounts();
    let original = "reader:x:1301:1301::/home/reader:/bin/sh\nwriter:x:1302:1302::/home/writer:/usr/bin/bash\n";
    let updated = original.replace("/bin/sh", "/usr/bin/fish");
    fx.seed("etc/passwd", original);
    fx.seed(
        "etc/shells",
        "/bin/sh\n/usr/bin/bash\n/usr/bin/fish\n/usr/bin/zsh\n",
    );
    std::os::unix::fs::symlink("usr/bin", fx.0.join("bin")).unwrap();
    std::os::unix::fs::symlink("bash", fx.0.join("usr/bin/sh")).unwrap();
    // The only allowed "chsh" is a copy of the freshly sealed mock.
    let mock = fx.0.join("usr/bin/chsh");
    let fish = fx.0.join("usr/bin/fish");
    fs::copy(fx.0.join("usr/bin/gpasswd"), &mock).unwrap();
    fs::copy(fx.0.join("usr/bin/bash"), &fish).unwrap();
    fx.seed("usr/bin/zsh", "#!/bin/sh\n");
    fs::set_permissions(fx.0.join("usr/bin/zsh"), fs::Permissions::from_mode(0o755)).unwrap();
    let set = fx.review("login-set");
    fx.invoke(TARGET, &set, 70, false);
    fx.invoke("0", &set, 70, false);
    fx.invoke("01301", &set, 70, false);
    let mut forged = set.clone();
    forged[1] = "writer".into();
    fx.invoke(ACTOR, &forged, 65, false);
    forged[5] = "/usr/bin/nologin".into();
    fx.invoke(ACTOR, &forged, 64, false);
    let mut late = set.clone();
    late[7] = (authorization_tick() + 60).to_string();
    fx.invoke(ACTOR, &late, 71, false);
    fx.seed("etc/passwd.lock", "");
    fx.invoke(ACTOR, &set, 65, false);
    fs::remove_file(fx.0.join("etc/passwd.lock")).unwrap();
    fx.private(
        "etc/shadow",
        &format!("reader:!:1:0:99999:7:::\nwriter:{PLACEHOLDER}\n"),
    );
    fx.invoke(ACTOR, &set, 67, false);
    fx.private(
        "etc/shadow",
        &format!("reader:{PLACEHOLDER}\nwriter:{PLACEHOLDER}\n"),
    );
    fs::set_permissions(&mock, fs::Permissions::from_mode(0o777)).unwrap();
    fx.invoke(ACTOR, &set, 69, false);
    fs::set_permissions(&mock, fs::Permissions::from_mode(0o755)).unwrap();
    // The target can be replaced by a second valid ELF at the same path
    // while an authorization dialog is open. Require a new review.
    fs::copy(fx.0.join("usr/bin/bash"), fx.0.join("usr/bin/replacement")).unwrap();
    fs::rename(fx.0.join("usr/bin/replacement"), &fish).unwrap();
    fx.invoke(ACTOR, &set, 65, false);
    assert_eq!(
        fs::read_to_string(fx.0.join("etc/passwd")).unwrap(),
        original
    );
    let set = fx.review("login-set");
    fx.seed("fixture/args", "-s\n/usr/bin/fish\n--\nreader");
    fx.invoke(ACTOR, &set, 72, true); // exit 0 without a change
    fx.seed("fixture/passwd", &updated);
    fx.invoke(ACTOR, &set, 0, true);
    fx.invoke(ACTOR, &set, 65, false);
    assert_eq!(
        fs::read_to_string(fx.0.join("etc/passwd")).unwrap(),
        updated
    );
    let undo = fx.review("login-restore");
    fx.seed("fixture/args", "-s\n/bin/sh\n--\nreader");
    fx.seed("fixture/passwd", original);
    fx.invoke(ACTOR, &undo, 0, true);
    fx.invoke(ACTOR, &set, 65, false);
    fx.invoke(ACTOR, &undo, 65, false);
    assert_eq!(
        fs::read_to_string(fx.0.join("etc/passwd")).unwrap(),
        original
    );
    let set = fx.review("login-set");
    fx.seed("fixture/args", "-s\n/usr/bin/fish\n--\nreader");
    fx.seed(
        "fixture/passwd",
        &updated.replace("/home/writer", "/home/other"),
    );
    fx.invoke(ACTOR, &set, 72, true); // unrelated account changed too
}
