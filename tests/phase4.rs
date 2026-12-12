// Cross-language interop: a real Java Firebus node (tools/interop/Interop.java,
// compiled against the Java sources) and a real Rust node on the same network,
// exchanging services and streams in both directions.
//
// Skipped (with a note) when the Java source tree or a JDK are unavailable;
// FIREBUS_JAVA_SRC overrides the default location (~/Source/firebus).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use firebus::core::payload::Payload;
use firebus::core::{
    Firebus, FunctionError, FunctionInfoSpec, ServiceProvider, StreamEndpoint, StreamHandler, StreamProvider
};

fn java_src() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FIREBUS_JAVA_SRC") {
        let path = PathBuf::from(p);
        if path.join("FireBus/src/main/java/io/firebus/Firebus.java").exists() {
            return Some(path);
        }
    }
    let home = std::env::var_os("HOME")?;
    let path = PathBuf::from(home).join("Source/firebus");
    if path.join("FireBus/src/main/java/io/firebus/Firebus.java").exists() {
        Some(path)
    } else {
        None
    }
}

fn javac_available() -> bool {
    Command::new("javac")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok())
}

// Compiles tools/interop/Interop.java against the Java sources (same way
// tools/golden does it), reusing target/interop-classes while current.
fn compile_interop(java_src: &Path) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let classes = root.join("target/interop-classes");
    let class_file = classes.join("Interop.class");
    let interop_src = root.join("tools/interop/Interop.java");
    let java_core = java_src.join("FireBus/src/main/java/io/firebus/Firebus.java");

    let stale = !class_file.exists()
        || mtime(&interop_src).zip(mtime(&class_file)).map(|(a, b)| a > b).unwrap_or(true)
        || mtime(&java_core).zip(mtime(&class_file)).map(|(a, b)| a >= b).unwrap_or(true);
    if stale {
        std::fs::create_dir_all(&classes).expect("cannot create interop class dir");
        let out = Command::new("javac")
            .arg("-d")
            .arg(&classes)
            .arg("-sourcepath")
            .arg(format!(
                "{}:{}",
                java_src.join("FireBus/src/main/java").display(),
                java_src.join("FirebusData/src/main/java").display()
            ))
            .arg(&interop_src)
            .output()
            .expect("failed to start javac");
        assert!(
            out.status.success(),
            "javac failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    classes
}

// Returns the next child line starting with one of the prefixes, or None when
// the deadline passes (or the process closes stdout).
fn wait_line(rx: &mpsc::Receiver<String>, prefixes: &[&str], ms: u64) -> Option<String> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match rx.recv_timeout(remaining) {
            Ok(line) if prefixes.iter().any(|p| line.starts_with(p)) => return Some(line),
            Ok(_) => continue,
            Err(_) => return None
        }
    }
}

fn wait_for(mut f: impl FnMut() -> bool, ms: u64) -> bool {
    let start = Instant::now();
    while !f() {
        if start.elapsed() > Duration::from_millis(ms) {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
    true
}

struct Chunks {
    got: Arc<Mutex<Vec<String>>>,
    closed: Arc<Mutex<bool>>
}

impl Chunks {
    fn new() -> Arc<Self> {
        Arc::new(Self { got: Arc::new(Mutex::new(Vec::new())), closed: Arc::new(Mutex::new(false)) })
    }
    fn handler(&self) -> Arc<Self> {
        Arc::new(Chunks { got: Arc::clone(&self.got), closed: Arc::clone(&self.closed) })
    }
    fn sorted(&self) -> Vec<String> {
        let mut v = self.got.lock().unwrap().clone();
        v.sort();
        v
    }
}

impl StreamHandler for Chunks {
    fn receive_stream_data(&self, payload: &Payload) {
        self.got.lock().unwrap().push(payload.get_string());
    }
    fn stream_closed(&self) {
        *self.closed.lock().unwrap() = true;
    }
    fn stream_error(&self, error: FunctionError) {
        eprintln!("rstream error: {}", error.message);
    }
}

struct ReEcho;

impl ServiceProvider for ReEcho {
    fn service(&self, payload: &Payload) -> Result<Payload, FunctionError> {
        Ok(Payload::from_string(&format!("recho:{}", payload.get_string())))
    }
    fn get_service_information(&self) -> Option<FunctionInfoSpec> {
        None
    }
}

// Accepts the stream, installs a recording handler, and stays open until the
// remote side (Java) closes it.
struct RStream {
    chunks: Arc<Chunks>
}

impl StreamProvider for RStream {
    fn accept_stream(&self, _payload: &Payload, endpoint: &StreamEndpoint) -> Result<Option<Payload>, FunctionError> {
        endpoint.set_handler(self.chunks.handler());
        Ok(None)
    }
    fn get_stream_idle_timeout(&self) -> i64 {
        60000
    }
    fn get_stream_information(&self) -> Option<FunctionInfoSpec> {
        None
    }
}

#[test]
fn rust_and_java_nodes_interoperate() {
    let java_src = match java_src() {
        Some(p) => p,
        None => {
            eprintln!("phase4: skipping - java sources not found (set FIREBUS_JAVA_SRC)");
            return
        }
    };
    if !javac_available() {
        eprintln!("phase4: skipping - javac not available");
        return
    }
    let classes = compile_interop(&java_src);

    let pid = std::process::id();
    let port: u32 = 24500 + (pid % 400) as u32;
    let net = format!("fbx4-{}", pid);

    let mut child = Command::new("java")
        .arg("-cp")
        .arg(&classes)
        .arg("Interop")
        .arg(&net)
        .arg("firebuspassword0")
        .arg(port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start java interop node");

    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stderr_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let stderr_sink = Arc::clone(&stderr_buf);
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = Read::read_to_end(&mut stderr, &mut buf);
        *stderr_sink.lock().unwrap() = buf;
    });

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            eprintln!("java> {}", line);
            if tx.send(line).is_err() {
                break
            }
        }
    });

    let ready = wait_line(&rx, &["JAVA-READY"], 90_000)
        .unwrap_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            let guard = stderr_buf.lock().unwrap();
            let err: String = String::from_utf8_lossy(&guard).chars().take(2000).collect();
            panic!("java node never reported ready (stderr tail: {})", err);
        });
    let java_nid: u32 = ready
        .split("nid=")
        .nth(1)
        .expect("malformed JAVA-READY")
        .trim()
        .parse()
        .expect("malformed node id");
    eprintln!("java node ready: {}", ready);

    let b = Firebus::with(0, &net, "firebuspassword0");
    let rchunks = Chunks::new();
    b.register_service_provider("recho", Arc::new(ReEcho), 10);
    b.register_stream_provider("rstream", Arc::new(RStream { chunks: Arc::clone(&rchunks) }), 10);

    let cm = b.get_node().get_connection_manager().unwrap();
    b.add_known_node_address("127.0.0.1", port);
    assert!(
        wait_for(|| cm.has_connection_for_node(java_nid), 20_000),
        "connection to the java node did not come up: stderr tail: {}",
        String::from_utf8_lossy(&stderr_buf.lock().unwrap()).chars().take(1500).collect::<String>()
    );

    // QueryNode round trip: the Rust directory must learn the Java node's
    // functions (same mechanic Java uses to learn ours).
    let info = b
        .get_node_information(java_nid)
        .expect("QueryNode round trip to the java node failed");
    assert!(
        info.get_function_information("echo").is_some(),
        "java node snapshot does not list the echo service"
    );
    let list = b.get_node_list();
    assert!(
        list.iter().any(|ni| ni.id == java_nid),
        "get_node_list does not contain the java node"
    );

    // Rust -> Java: service request.
    let resp = b
        .request_service_with_timeout("echo", &Payload::from_string("hello from rust"), 15_000)
        .expect("cross-language service request failed");
    assert_eq!(resp.get_string(), "jecho:hello from rust");

    // Java -> Rust: service request (Java makes it ~6s after JAVA-READY).
    let line = wait_line(&rx, &["JAVA-REQ-OK"], 45_000)
        .unwrap_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "java->rust service call never completed; stderr tail: {}",
                String::from_utf8_lossy(&stderr_buf.lock().unwrap()).chars().take(2000).collect::<String>()
            )
        });
    assert!(line.starts_with("JAVA-REQ-OK recho:from java"), "unexpected java response: {}", line);

    // Rust -> Java: stream request; the Java provider pushes three ticks and closes.
    let ep = b
        .request_stream_with_timeout("jstream", &Payload::from_string("go"), None, 15_000)
        .expect("cross-language stream request failed");
    let jchunks = Chunks::new();
    ep.set_handler(jchunks.handler());
    assert!(
        wait_for(|| *jchunks.closed.lock().unwrap(), 20_000),
        "java stream never closed: {:?}",
        jchunks.got.lock().unwrap()
    );
    assert_eq!(jchunks.sorted(), vec!["jtick 1".to_string(), "jtick 2".to_string(), "jtick 3".to_string()]);

    // Java -> Rust: stream request; Java sends three chunks and closes, which
    // the Rust provider's handler must observe.
    wait_line(&rx, &["JAVA-STREAM-OK"], 45_000)
        .expect("java->rust stream never completed");
    assert!(
        wait_for(
            || *rchunks.closed.lock().unwrap() && rchunks.got.lock().unwrap().len() == 3,
            10_000
        ),
        "rust stream provider missed the java chunks: {:?}",
        rchunks.got.lock().unwrap()
    );
    assert_eq!(rchunks.sorted(), vec!["jline 1".to_string(), "jline 2".to_string(), "jline 3".to_string()]);

    let _ = wait_line(&rx, &["JAVA-DONE"], 10_000);
    let _ = child.kill();
    let _ = child.wait();
    b.close();
}
