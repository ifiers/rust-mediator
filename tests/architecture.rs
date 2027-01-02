//! 구조 검사: 이 crate의 층 표시와 의존을 `cargo metadata`로 본다.
//!
//! 규칙(어기면 시험이 실패하고 어긴 곳을 모두 적는다):
//! 1. `[package.metadata.architecture]` 표시가 [`marks`]와 같다.
//! 2. 정상 의존 나무(전이 포함)에 전송 crate([`TRANSPORT_CRATES`])가 없다.
//! 3. 바깥 crate는 [`ALLOWED_IN_KERNEL`]만 직접 쓰고, 정상 의존 나무에 런타임·DB·직렬화 형식이 없다.
//! 4. 시험은 바깥 crate를 [`ALLOWED_IN_TESTS`]만 직접 쓰고, 시험 의존 나무에도 비동기 런타임이 없다
//!    (처리기 시험은 런타임 없이).
//!
//! 모든 기능(feature)을 켠 그래프를 본다. 빌드 스크립트 의존은 보지 않는다.
//! `checker_*`는 가짜 메타데이터로 규칙마다 일부러 어겨 잡히는지 본다.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::process::Command;

use serde_json::{Value, json};

/// 이 crate의 층 표시.
fn marks() -> Value {
    json!({ "layer": "application", "kernel": true })
}

/// 커널이 직접 쓸 수 있는 바깥 crate.
const ALLOWED_IN_KERNEL: &[&str] = &["di", "tracing"];

/// 시험이 직접 쓸 수 있는 바깥 crate.
const ALLOWED_IN_TESTS: &[&str] = &["pollster", "serde_json"];

/// 커널의 정상 의존 나무에 없어야 하는 crate(전송은 따로 본다).
const FORBIDDEN_IN_KERNEL: &[(&str, &str)] = &[
    // 비동기 런타임
    ("tokio", "async runtime"),
    ("async-std", "async runtime"),
    ("smol", "async runtime"),
    ("async-executor", "async runtime"),
    // DB
    ("sqlx", "database"),
    ("rusqlite", "database"),
    ("diesel", "database"),
    ("sea-orm", "database"),
    ("postgres", "database"),
    ("tokio-postgres", "database"),
    ("mysql", "database"),
    ("mongodb", "database"),
    ("redis", "database"),
    ("sled", "database"),
    // 직렬화 형식
    ("serde_json", "serialization format"),
    ("serde_yaml", "serialization format"),
    ("toml", "serialization format"),
    ("bincode", "serialization format"),
    ("rmp-serde", "serialization format"),
    ("ciborium", "serialization format"),
    ("prost", "serialization format"),
];

/// 커널의 시험 의존에도 들이지 않는 런타임.
const FORBIDDEN_IN_KERNEL_TESTS: &[&str] = &["tokio", "async-std", "smol", "async-executor"];

/// 전송 crate: 웹 프레임워크, HTTP·WebSocket·RPC·메시지 브로커·직렬 포트.
const TRANSPORT_CRATES: &[&str] = &[
    "axum",
    "actix-web",
    "warp",
    "rocket",
    "poem",
    "tower",
    "tower-http",
    "hyper",
    "hyper-util",
    "h2",
    "tonic",
    "reqwest",
    "tungstenite",
    "tokio-tungstenite",
    "quinn",
    "rumqttc",
    "lapin",
    "async-nats",
    "zmq",
    "serialport",
    "tokio-serial",
];

/// `cargo metadata` 결과에서 필요한 것만.
struct Graph {
    /// 이 crate의 패키지 id
    root: String,
    /// 이 crate의 `[package.metadata.architecture]`
    marks: Value,
    /// 패키지 id → 이름
    names: BTreeMap<String, String>,
    /// 패키지 id → (의존 id, 정상 의존인가, 시험 의존인가)
    deps: BTreeMap<String, Vec<(String, bool, bool)>>,
}

impl Graph {
    fn load() -> Self {
        let output = Command::new(env!("CARGO"))
            .args(["metadata", "--format-version", "1", "--all-features"])
            .args([
                "--manifest-path",
                concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
            ])
            .output()
            .expect("run cargo metadata");
        assert!(
            output.status.success(),
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self::parse(&serde_json::from_slice(&output.stdout).expect("cargo metadata json"))
    }

    fn parse(meta: &Value) -> Self {
        let array = |value: &Value| value.as_array().expect("array").clone();
        let text = |value: &Value| value.as_str().expect("string").to_owned();

        let root = text(&meta["resolve"]["root"]);
        let mut marks = Value::Null;
        let mut names = BTreeMap::new();
        for package in array(&meta["packages"]) {
            let id = text(&package["id"]);
            if id == root {
                marks = package["metadata"]["architecture"].clone();
            }
            names.insert(id, text(&package["name"]));
        }

        let mut deps = BTreeMap::new();
        for node in array(&meta["resolve"]["nodes"]) {
            let edges = array(&node["deps"])
                .iter()
                .map(|dep| {
                    let kinds = array(&dep["dep_kinds"]);
                    let normal = kinds.iter().any(|k| k["kind"].is_null());
                    let dev = kinds.iter().any(|k| k["kind"] == "dev");
                    (text(&dep["pkg"]), normal, dev)
                })
                .collect();
            deps.insert(text(&node["id"]), edges);
        }
        Self {
            root,
            marks,
            names,
            deps,
        }
    }

    fn name(&self, id: &str) -> &str {
        &self.names[id]
    }

    fn direct(&self, id: &str, want_dev: bool) -> Vec<String> {
        self.deps[id]
            .iter()
            .filter(|(_, normal, dev)| if want_dev { *dev } else { *normal })
            .map(|(dep, ..)| dep.clone())
            .collect()
    }

    /// `start`들과 거기서 정상 의존만 따라간 나무: crate 이름과 그 crate까지 온 길.
    fn normal_tree(&self, start: &[String]) -> Vec<(&str, String)> {
        let mut seen = BTreeSet::new();
        let mut tree = Vec::new();
        let mut queue: VecDeque<(String, String)> = start
            .iter()
            .map(|id| (id.clone(), self.name(id).to_owned()))
            .collect();
        while let Some((id, path)) = queue.pop_front() {
            if !seen.insert(id.clone()) {
                continue;
            }
            for dep in self.direct(&id, false) {
                let next = format!("{path} -> {}", self.name(&dep));
                queue.push_back((dep, next));
            }
            tree.push((self.name(&id), path));
        }
        tree
    }
}

fn violations(graph: &Graph) -> Vec<String> {
    let mut found = Vec::new();

    // 1. 층 표시
    if graph.marks != marks() {
        found.push(format!(
            "[package.metadata.architecture] must be {}, found {}",
            marks(),
            graph.marks
        ));
    }

    // 2. 전송 중립
    let tree = graph.normal_tree(std::slice::from_ref(&graph.root));
    for (dep, path) in &tree {
        if TRANSPORT_CRATES.contains(dep) {
            found.push(format!("must not depend on transport crate {dep}: {path}"));
        }
    }

    // 3. 직접 쓰는 바깥 crate와 정상 의존 나무
    for dep in graph.direct(&graph.root, false) {
        let dep = graph.name(&dep);
        if !ALLOWED_IN_KERNEL.contains(&dep) {
            found.push(format!(
                "must not use external crate {dep}: the kernel allows only {ALLOWED_IN_KERNEL:?}"
            ));
        }
    }
    for (dep, path) in &tree {
        if let Some((_, why)) = FORBIDDEN_IN_KERNEL.iter().find(|(name, _)| name == dep) {
            found.push(format!("must not depend on {dep} ({why}): {path}"));
        }
    }

    // 4. 시험이 직접 쓰는 바깥 crate와 시험 의존 나무
    for dep in graph.direct(&graph.root, true) {
        let dep = graph.name(&dep);
        if !ALLOWED_IN_TESTS.contains(&dep) {
            found.push(format!(
                "dev-dependencies must not use external crate {dep}: tests allow only {ALLOWED_IN_TESTS:?}"
            ));
        }
    }
    for (dep, path) in graph.normal_tree(&graph.direct(&graph.root, true)) {
        if FORBIDDEN_IN_KERNEL_TESTS.contains(&dep) {
            found.push(format!(
                "dev-dependencies must not pull in {dep}: handler tests run without a runtime: [dev] {path}"
            ));
        }
    }
    found
}

#[test]
fn mediator_follows_the_rules() {
    let found = violations(&Graph::load());
    assert!(
        found.is_empty(),
        "architecture rules broken ({}):\n  - {}",
        found.len(),
        found.join("\n  - ")
    );
}

/// 가짜 의존 그래프의 위반. `normal`·`dev`는 이 crate의 직접 의존, `outside`는 바깥 crate의
/// (이름, 정상 의존).
fn check(marks: Value, normal: &[&str], dev: &[&str], outside: &[(&str, &[&str])]) -> Vec<String> {
    let edge = |dep: &&str, kind: Value| json!({ "pkg": dep, "dep_kinds": [{ "kind": kind }] });
    let mut deps: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for (name, normal) in outside {
        for dep in *normal {
            deps.entry(dep).or_default();
        }
        deps.insert(
            name,
            normal.iter().map(|dep| edge(dep, Value::Null)).collect(),
        );
    }
    for dep in normal.iter().chain(dev) {
        deps.entry(dep).or_default();
    }
    let direct = normal.iter().map(|dep| edge(dep, Value::Null));
    let direct = direct.chain(dev.iter().map(|dep| edge(dep, json!("dev"))));
    deps.insert("mediator", direct.collect());

    violations(&Graph::parse(&json!({
        "packages": deps.keys().map(|name| {
            let marks = if *name == "mediator" { &marks } else { &Value::Null };
            json!({ "id": name, "name": name, "metadata": { "architecture": marks } })
        }).collect::<Vec<_>>(),
        "resolve": {
            "root": "mediator",
            "nodes": deps.iter().map(|(name, deps)| json!({ "id": name, "deps": deps })).collect::<Vec<_>>(),
        },
    })))
}

#[test]
fn checker_accepts_the_allowed_shape() {
    let found = check(marks(), &["tracing"], &["pollster", "serde_json"], &[]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn checker_catches_a_transport_crate_in_the_tree() {
    let found = check(marks(), &["tracing"], &[], &[("tracing", &["axum"])]);
    assert_eq!(
        found,
        ["must not depend on transport crate axum: mediator -> tracing -> axum"]
    );
}

#[test]
fn checker_catches_wrong_marks() {
    for wrong in [Value::Null, json!({ "layer": "application" })] {
        let found = check(wrong, &[], &[], &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("[package.metadata.architecture] must be"));
    }
}

#[test]
fn checker_catches_unlisted_and_forbidden_crates() {
    let found = check(
        marks(),
        &["chrono", "tracing"],
        &[],
        &[("tracing", &["serde_json"])],
    );
    assert_eq!(
        found,
        [
            "must not use external crate chrono: the kernel allows only [\"di\", \"tracing\"]",
            "must not depend on serde_json (serialization format): mediator -> tracing -> serde_json",
        ]
    );
}

#[test]
fn checker_catches_a_runtime_in_the_tests() {
    let found = check(marks(), &[], &["pollster"], &[("pollster", &["tokio"])]);
    assert_eq!(
        found,
        [
            "dev-dependencies must not pull in tokio: handler tests run without a runtime: [dev] pollster -> tokio"
        ]
    );
}

#[test]
fn checker_catches_an_unlisted_crate_in_the_tests() {
    let found = check(marks(), &[], &["futures-executor"], &[]);
    assert_eq!(
        found,
        [
            "dev-dependencies must not use external crate futures-executor: tests allow only [\"pollster\", \"serde_json\"]"
        ]
    );
}
