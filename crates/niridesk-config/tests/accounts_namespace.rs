//! Optional integration test for the installed membership helper. Requires
//! unprivileged user namespaces, rustc and an executable Cargo target dir.
//! No real elevation, account, gpasswd binary or mounted /proc. A child
//! running inside the same synthetic root obtains the public file revisions.

mod common;

use common::Sandbox;
use niridesk_config::accounts::{LocalAccounts, authorization_tick};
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
        assert_eq!(args.len(), 8);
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
