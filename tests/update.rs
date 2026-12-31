//! Rehearses updates of the real program against a server on this computer.
//! Only development builds can be pointed at another server than GitHub.
#![cfg(debug_assertions)]

use std::{
    collections::HashMap,
    fs,
    io::{Read as _, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::json;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const NAME: &str = if cfg!(windows) {
    "N4TSULINK-windows-x64.exe"
} else {
    "N4TSULINK-linux-x64"
};

fn serve(files: HashMap<String, Vec<u8>>, listener: TcpListener) {
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 4096];
            let size = stream.read(&mut request).unwrap_or_default();
            let request = String::from_utf8_lossy(&request[..size]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default();
            let (status, body) = match files.get(path) {
                Some(body) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", [].as_slice()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
}

struct Rehearsal {
    folder: PathBuf,
    app: PathBuf,
    server: String,
}

impl Rehearsal {
    /// `content` is what the server hands out, and `promised` what the release says it is.
    fn new(name: &str, tag: &str, content: &[u8], promised: &[u8]) -> Self {
        let folder =
            std::env::temp_dir().join(format!("n4tsulink-update-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let app = folder.join(NAME);
        fs::copy(env!("CARGO_BIN_EXE_n4tsulink"), &app).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let digest = ring::digest::digest(&ring::digest::SHA256, promised);
        let digest: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let release = json!({"tag_name": tag, "assets": [{
            "name": NAME, "size": content.len(), "digest": format!("sha256:{digest}"),
            "browser_download_url": format!("{server}/file")}]});
        let files = [
            ("/latest".to_owned(), release.to_string().into_bytes()),
            ("/file".to_owned(), content.to_vec()),
        ];
        serve(files.into(), listener);
        Self {
            folder,
            app,
            server,
        }
    }

    fn run(&self, arguments: &[&str]) -> Output {
        Command::new(&self.app)
            .args(arguments)
            .env("N4TSULINK_REHEARSAL_SERVER", &self.server)
            .env("N4TSULINK_REHEARSAL_VERSION", "0.0.1")
            .env("XDG_CONFIG_HOME", self.folder.join("config"))
            .env("APPDATA", self.folder.join("config"))
            .output()
            .unwrap()
    }

    /// What else is next to the program.
    fn leftovers(&self) -> Vec<String> {
        let name = |entry: fs::DirEntry| entry.file_name().into_string().unwrap();
        fs::read_dir(&self.folder)
            .unwrap()
            .map(|entry| name(entry.unwrap()))
            .filter(|name| name != NAME)
            .collect()
    }
}

impl Drop for Rehearsal {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap()
}

/// This build with something at the end, which changes the file but not what it does.
fn newer() -> Vec<u8> {
    let mut content = read(Path::new(env!("CARGO_BIN_EXE_n4tsulink")));
    content.extend_from_slice(b"newer");
    content
}

#[test]
fn a_newer_version_replaces_the_program() {
    let newer = newer();
    let rehearsal = Rehearsal::new("good", &format!("v{VERSION}"), &newer, &newer);
    let output = rehearsal.run(&["update"]);
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        said.contains(&format!("Version {VERSION} is installed")),
        "{output:?}"
    );
    assert!(read(&rehearsal.app) == newer);
    let expected: &[String] = if cfg!(windows) {
        &[format!("{NAME}.old")]
    } else {
        &[]
    };
    assert_eq!(rehearsal.leftovers(), expected);
    // The new one works, and does not install itself again.
    let version = rehearsal.run(&["--version"]);
    let version = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    assert_eq!(version, format!("n4tsulink {VERSION}"));
    assert!(rehearsal.run(&["update"]).status.success());
    assert!(read(&rehearsal.app) == newer);
}

#[test]
fn anything_else_leaves_the_program_alone() {
    let newer = newer();
    let mut altered = newer.clone();
    *altered.last_mut().unwrap() ^= 1;
    let broken = b"not a program".as_slice();
    let tag = format!("v{VERSION}");
    for (name, tag, content, promised, expected) in [
        (
            "altered",
            tag.as_str(),
            &*altered,
            &*newer,
            "not the one that GitHub has",
        ),
        ("broken", &tag, broken, broken, "does not start"),
        // It says that it is another version than the release.
        ("mislabeled", "v99.0.0", &newer, &newer, "does not start"),
        ("odd", "v1.0.0-beta", &newer, &newer, "no usable version"),
        ("older", "v0.0.1", &newer, &newer, "is the newest version"),
    ] {
        let rehearsal = Rehearsal::new(name, tag, content, promised);
        let before = read(&rehearsal.app);
        let output = rehearsal.run(&["update"]);
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&said);
        assert!(said.contains(expected), "{name}: {said}");
        assert!(read(&rehearsal.app) == before, "{name}");
        assert!(rehearsal.leftovers().is_empty(), "{name}");
    }
}
