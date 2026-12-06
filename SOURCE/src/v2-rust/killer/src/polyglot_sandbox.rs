//! Sandbox backends for `@lang { }` blocks (`KILLER_POLYGLOT_SANDBOX=none|docker|podman|bwrap`).
//!
//! A block's steps (compile, run) are described once as a [`Step`] whose program and arguments
//! name files of the block's private work directory symbolically ([`Arg::Work`], [`Prog::Bin`]),
//! then rendered either for the host (absolute paths in the work directory) or for a sandbox, where
//! the work directory is mounted at `/work`:
//!
//! * `docker` / `podman`: `<tool> run --rm --name <n> --pull never --network none --read-only
//!   --tmpfs /tmp ... --cap-drop ALL --security-opt no-new-privileges --pids-limit 256 --cpus 1
//!   --memory <m> -v <work dir>:/work:rw -w /work <image> <program> <args>`; the image comes from
//!   `KILLER_POLYGLOT_IMAGE_<LANG>` or [`default_image`];
//! * `bwrap` (Linux): a new user, network, PID, IPC and UTS namespace (`--unshare-all`), read-only
//!   system directories, a private `/tmp`, the work directory bound read-write at `/work`, and the
//!   host runtime (its install prefix bound read-only).
//!
//! Every function here builds argument vectors: nothing goes through a shell, so spaces, quotes and
//! `$` in paths or arguments are passed as they are.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::polyglot::{Kind, LangRuntime, Limits};

/// `KILLER_POLYGLOT_SANDBOX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sandbox {
    /// Run on the host with the OS account's permissions (no isolation).
    None,
    Docker,
    Podman,
    /// Bubblewrap, Linux only.
    Bwrap,
}

impl Sandbox {
    /// Parse a setting value (`None` for an unknown value: the caller denies blocks then).
    pub fn parse(v: &str) -> Option<Sandbox> {
        match v.trim().to_lowercase().as_str() {
            "" | "none" | "off" => Some(Sandbox::None),
            "docker" => Some(Sandbox::Docker),
            "podman" => Some(Sandbox::Podman),
            "bwrap" | "bubblewrap" => Some(Sandbox::Bwrap),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Sandbox::None => "none",
            Sandbox::Docker => "docker",
            Sandbox::Podman => "podman",
            Sandbox::Bwrap => "bwrap",
        }
    }

    /// A container engine (the block runs in an image, not with the host runtime).
    pub fn is_container(self) -> bool {
        matches!(self, Sandbox::Docker | Sandbox::Podman)
    }
}

/// Where the work directory appears inside a sandbox.
pub const WORK: &str = "/work";

/// Default image per language for docker / podman (`KILLER_POLYGLOT_IMAGE_<LANG>` overrides).
/// Pull it once beforehand (`docker pull python:3-slim`): blocks run with `--pull never`.
pub fn default_image(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "python" => "python:3-slim",
        "node" => "node:lts-slim",
        "ruby" => "ruby:slim",
        "perl" => "perl:slim",
        "php" => "php:cli",
        "bash" => "bash:latest",
        "sh" => "alpine:latest",
        "go" => "golang:alpine",
        "java" => "eclipse-temurin:21",
        "rust" => "rust:slim",
        "c" | "cpp" => "gcc:latest",
        "r" => "r-base:latest",
        "elixir" => "elixir:slim",
        "haskell" => "haskell:slim",
        "swift" => "swift:slim",
        "powershell" => "mcr.microsoft.com/powershell:latest",
        _ => return None,
    })
}

/// The variable that sets the image of `lang`.
pub fn image_var(lang: &str) -> String {
    format!("KILLER_POLYGLOT_IMAGE_{}", lang.to_uppercase().replace('+', "P"))
}

/// The program that runs `lang` inside an image (looked up on the image's PATH).
pub fn container_program(rt: &LangRuntime) -> &'static str {
    match rt.name {
        "powershell" => "pwsh",
        _ => rt.executables.first().copied().unwrap_or(rt.name),
    }
}

/// The compiler of a compiled language inside an image (Java's is `javac`).
pub fn container_compiler(rt: &LangRuntime) -> &'static str {
    match rt.kind {
        Kind::Java => "javac",
        _ => container_program(rt),
    }
}

// --- Steps -------------------------------------------------------------------------------------

/// The program of a step.
#[derive(Debug, Clone, PartialEq)]
pub enum Prog {
    /// The language's runtime (`python3`, `java`, `rustc`, ...).
    Main,
    /// `javac`.
    Javac,
    /// The binary a compile step produced.
    Bin,
}

/// One argument of a step.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Text(String),
    /// A file in the work directory.
    Work(String),
    /// The work directory itself.
    WorkDir,
    /// The compiled binary.
    Bin,
}

/// One step (compile or run) of a block.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub prog: Prog,
    pub args: Vec<Arg>,
}

fn text(s: &str) -> Arg {
    Arg::Text(s.to_string())
}

/// The block's files and steps: `(file name, compile step, run step)`; the file holds the source.
pub fn plan(rt: &LangRuntime) -> (String, Option<Step>, Step) {
    match rt.kind {
        Kind::Script => {
            let file = format!("block.{}", rt.ext);
            let mut args: Vec<Arg> = rt.pre_args.iter().map(|a| text(a)).collect();
            args.push(Arg::Work(file.clone()));
            (file, None, Step { prog: Prog::Main, args })
        }
        Kind::Java => {
            let file = "KillerMain.java".to_string();
            let compile = Step {
                prog: Prog::Javac,
                args: vec![
                    text("-encoding"),
                    text("UTF-8"),
                    text("-d"),
                    Arg::WorkDir,
                    Arg::Work(file.clone()),
                ],
            };
            let run = Step {
                prog: Prog::Main,
                args: vec![
                    text("-Dfile.encoding=UTF-8"),
                    text("-cp"),
                    Arg::WorkDir,
                    text("KillerMain"),
                ],
            };
            (file, Some(compile), run)
        }
        Kind::Rust | Kind::C | Kind::Cpp => {
            let file = match rt.kind {
                Kind::Rust => "block.rs",
                Kind::C => "block.c",
                _ => "block.cpp",
            }
            .to_string();
            let mut args = vec![Arg::Work(file.clone()), text("-o"), Arg::Bin];
            if rt.kind == Kind::Cpp {
                args.push(text("-std=c++17"));
            }
            if rt.kind != Kind::Rust {
                args.push(text("-Wall"));
            }
            (
                file,
                Some(Step { prog: Prog::Main, args }),
                Step {
                    prog: Prog::Bin,
                    args: Vec::new(),
                },
            )
        }
    }
}

/// The compiled binary's file name on the host.
pub fn host_binary_name() -> String {
    if cfg!(windows) {
        "block_bin.exe".to_string()
    } else {
        "block_bin".to_string()
    }
}

/// Render an argument for the host: files are absolute paths in `wd`.
pub fn host_arg(a: &Arg, wd: &Path) -> OsString {
    match a {
        Arg::Text(t) => OsString::from(t),
        Arg::Work(n) => wd.join(n).into_os_string(),
        Arg::WorkDir => wd.as_os_str().to_os_string(),
        Arg::Bin => wd.join(host_binary_name()).into_os_string(),
    }
}

/// Render an argument for a sandbox: files are under `/work` (a Linux path, also when the host is
/// Windows), the binary has no `.exe`.
pub fn sandbox_arg(a: &Arg) -> String {
    match a {
        Arg::Text(t) => t.clone(),
        Arg::Work(n) => format!("{}/{}", WORK, n),
        Arg::WorkDir => WORK.to_string(),
        Arg::Bin => format!("{}/block_bin", WORK),
    }
}

/// A host path inside `wd` as the sandbox sees it (`KILLER_ARGS_FILE`); other values unchanged.
pub fn sandbox_value(v: &str, wd: &Path) -> String {
    let w = wd.to_string_lossy();
    match v.strip_prefix(w.as_ref()) {
        Some(rest) => format!("{}/{}", WORK, rest.trim_start_matches(['/', '\\']).replace('\\', "/")),
        None => v.to_string(),
    }
}

// --- docker / podman ---------------------------------------------------------------------------

/// What a container run needs besides the step.
#[derive(Debug, Clone)]
pub struct ContainerRun<'a> {
    pub engine: Sandbox,
    pub image: &'a str,
    /// `--name`, used to remove the container after a timeout.
    pub name: &'a str,
    /// The block's private work directory on the host (mounted at `/work`).
    pub work_dir: &'a Path,
    pub limits: Limits,
    /// Variables passed by name (`-e NAME`: the value comes from the engine's own environment, so
    /// it is not visible in the command line).
    pub env_names: &'a [String],
    /// `--user uid:gid` (docker on Unix, so files in the work directory stay the caller's; rootless
    /// podman already maps the container root to the caller).
    pub user: Option<(u32, u32)>,
}

/// The `-v` source: the work directory, which must not contain a `:` other than a Windows drive
/// letter (docker splits `-v` at colons).
pub fn mount_source(wd: &Path) -> Result<String, String> {
    let s = wd.to_string_lossy().into_owned();
    let b = s.as_bytes();
    let body = if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        &s[2..]
    } else {
        s.as_str()
    };
    if body.contains(':') {
        return Err(format!("the work directory '{}' contains ':', which a container volume cannot name (set TMPDIR / TEMP to a directory without one)", s));
    }
    if !wd.is_absolute() {
        return Err(format!("the work directory '{}' is not absolute", s));
    }
    Ok(s)
}

/// The arguments after the engine program (`run ... <image> <program> <args>`).
pub fn container_args(c: &ContainerRun, program: &str, args: &[String]) -> Result<Vec<String>, String> {
    let src = mount_source(c.work_dir)?;
    let mut v: Vec<String> = [
        "run",
        "--rm",
        "--name",
        c.name,
        "--pull",
        "never",
        "--network",
        "none",
        "--read-only",
        "--tmpfs",
        "/tmp:rw,exec,nosuid,size=256m",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--pids-limit",
        "256",
        "--cpus",
        "1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(mb) = c.limits.memory_mb {
        // swap equal to memory: no swap on top of the limit
        v.extend([
            "--memory".to_string(),
            format!("{}m", mb),
            "--memory-swap".to_string(),
            format!("{}m", mb),
        ]);
    }
    if let Some(s) = c.limits.cpu_secs() {
        v.extend(["--ulimit".to_string(), format!("cpu={}:{}", s, s.saturating_add(1))]);
    }
    if let Some((u, g)) = c.user {
        v.extend(["--user".to_string(), format!("{}:{}", u, g)]);
    }
    v.extend(["-e".to_string(), "HOME=/tmp".to_string()]);
    for n in c.env_names {
        v.extend(["-e".to_string(), n.clone()]);
    }
    v.extend([
        "-v".to_string(),
        format!("{}:{}:rw", src, WORK),
        "-w".to_string(),
        WORK.to_string(),
        c.image.to_string(),
        program.to_string(),
    ]);
    v.extend(args.iter().cloned());
    Ok(v)
}

/// `<engine> rm -f <name>`: removes a container whose engine client was killed (a timeout or the
/// output cap), which `--rm` alone does not stop.
pub fn container_rm_args(name: &str) -> Vec<String> {
    vec!["rm".to_string(), "-f".to_string(), name.to_string()]
}

/// Engine client variables (they reach the engine program, not the container).
pub const ENGINE_ENV: &[&str] = &[
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_CONFIG",
    "DOCKER_CERT_PATH",
    "DOCKER_TLS_VERIFY",
    "CONTAINER_HOST",
    "CONTAINERS_CONF",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "DBUS_SESSION_BUS_ADDRESS",
];

// --- bwrap -------------------------------------------------------------------------------------

/// One entry of the host file system layout bwrap reproduces read-only.
#[derive(Debug, Clone, PartialEq)]
pub enum HostDir {
    /// A directory bound read-only at the same place.
    Dir(PathBuf),
    /// A symlink (`/bin -> usr/bin` on merged-/usr systems) recreated with its target.
    Link(PathBuf, PathBuf),
}

/// System directories bound read-only when they exist.
pub const BWRAP_SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/lib32",
    "/etc/alternatives",
    "/etc/ld.so.cache",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/localtime",
    "/etc/passwd",
    "/etc/group",
];

/// The layout of this machine: every [`BWRAP_SYSTEM`] entry that exists, plus the install prefix of
/// each runtime that is not under one of them (`~/.pyenv/versions/3.12` for
/// `~/.pyenv/versions/3.12/bin/python`).
pub fn host_layout(runtimes: &[&Path]) -> Vec<HostDir> {
    let mut out = Vec::new();
    for d in BWRAP_SYSTEM {
        let p = Path::new(d);
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_symlink() => {
                if let Ok(t) = std::fs::read_link(p) {
                    out.push(HostDir::Link(t, p.to_path_buf()));
                }
            }
            Ok(_) => out.push(HostDir::Dir(p.to_path_buf())),
            Err(_) => {}
        }
    }
    for r in runtimes {
        let real = r.canonicalize().unwrap_or_else(|_| r.to_path_buf());
        if let Some(prefix) = real.parent().and_then(|bin| bin.parent()) {
            let covered = BWRAP_SYSTEM.iter().any(|d| prefix.starts_with(d)) || prefix == Path::new("/");
            if !covered && !out.contains(&HostDir::Dir(prefix.to_path_buf())) {
                out.push(HostDir::Dir(prefix.to_path_buf()));
            }
        }
    }
    out
}

/// The arguments after `bwrap`: `layout` read-only, a private `/proc`, `/dev` and `/tmp`, the
/// work directory read-write at `/work`, every namespace unshared (no network), the sandbox dies
/// with Killer, and `--` before the program, so an argument is never read as a bwrap option.
pub fn bwrap_args(
    layout: &[HostDir],
    work_dir: &Path,
    env: &[(String, String)],
    program: &Path,
    args: &[String],
) -> Vec<OsString> {
    let mut v: Vec<OsString> = ["--unshare-all", "--die-with-parent", "--new-session"]
        .iter()
        .map(OsString::from)
        .collect();
    for d in layout {
        match d {
            HostDir::Dir(p) => {
                v.push("--ro-bind".into());
                v.push(p.clone().into_os_string());
                v.push(p.clone().into_os_string());
            }
            HostDir::Link(target, at) => {
                v.push("--symlink".into());
                v.push(target.clone().into_os_string());
                v.push(at.clone().into_os_string());
            }
        }
    }
    for a in ["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--bind"] {
        v.push(a.into());
    }
    v.push(work_dir.as_os_str().to_os_string());
    v.push(WORK.into());
    v.push("--chdir".into());
    v.push(WORK.into());
    let mut set = |k: &str, val: &str| {
        v.push("--setenv".into());
        v.push(k.into());
        v.push(val.into());
    };
    for k in ["HOME", "TMPDIR", "TMP", "TEMP"] {
        set(k, "/tmp");
    }
    for (k, val) in env {
        set(k, val);
    }
    v.push("--unsetenv".into());
    v.push("KILLER_CWD".into());
    v.push("--".into());
    v.push(program.as_os_str().to_os_string());
    v.extend(args.iter().map(OsString::from));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polyglot::find_runtime;
    use std::time::Duration;

    fn spaced_dir() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\Users\John Smith\AppData\Local\Temp\killer_nova_galaxy_1_2_3")
        } else {
            PathBuf::from("/tmp/with space/killer_nova_galaxy_1_2_3")
        }
    }

    fn run<'a>(
        engine: Sandbox,
        wd: &'a Path,
        env: &'a [String],
        limits: Limits,
        user: Option<(u32, u32)>,
    ) -> ContainerRun<'a> {
        ContainerRun {
            engine,
            image: "python:3-slim",
            name: "killer_9_8_7",
            work_dir: wd,
            limits,
            env_names: env,
            user,
        }
    }

    #[test]
    fn parse_sandbox_values() {
        assert_eq!(Sandbox::parse(""), Some(Sandbox::None));
        assert_eq!(Sandbox::parse("None"), Some(Sandbox::None));
        assert_eq!(Sandbox::parse(" docker "), Some(Sandbox::Docker));
        assert_eq!(Sandbox::parse("PODMAN"), Some(Sandbox::Podman));
        assert_eq!(Sandbox::parse("bwrap"), Some(Sandbox::Bwrap));
        assert_eq!(Sandbox::parse("dockr"), None);
        assert!(Sandbox::Docker.is_container() && Sandbox::Podman.is_container());
        assert!(!Sandbox::Bwrap.is_container() && !Sandbox::None.is_container());
    }

    #[test]
    fn docker_python_command_is_an_exact_argument_vector() {
        let wd = spaced_dir();
        let env = vec!["PYTHONIOENCODING".to_string(), "KILLER_ARGS".to_string()];
        let limits = Limits {
            memory_mb: Some(256),
            cpu: Some(Duration::from_secs(2)),
        };
        let rt = find_runtime("python").unwrap();
        let (file, compile, step) = plan(rt);
        assert!(compile.is_none());
        let args: Vec<String> = step.args.iter().map(sandbox_arg).collect();
        let v = container_args(
            &run(Sandbox::Docker, &wd, &env, limits, Some((1000, 1001))),
            container_program(rt),
            &args,
        )
        .unwrap();
        let w = wd.to_string_lossy();
        let expected: Vec<String> = [
            "run",
            "--rm",
            "--name",
            "killer_9_8_7",
            "--pull",
            "never",
            "--network",
            "none",
            "--read-only",
            "--tmpfs",
            "/tmp:rw,exec,nosuid,size=256m",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--pids-limit",
            "256",
            "--cpus",
            "1",
            "--memory",
            "256m",
            "--memory-swap",
            "256m",
            "--ulimit",
            "cpu=2:3",
            "--user",
            "1000:1001",
            "-e",
            "HOME=/tmp",
            "-e",
            "PYTHONIOENCODING",
            "-e",
            "KILLER_ARGS",
            "-v",
            &format!("{}:/work:rw", w),
            "-w",
            "/work",
            "python:3-slim",
            "python3",
            "/work/block.py",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(v, expected);
        assert_eq!(file, "block.py");
        // the path with a space is one argument, not split
        assert!(v.contains(&format!("{}:/work:rw", w)) && w.contains(' '));
    }

    #[test]
    fn podman_has_no_user_and_no_limits_means_no_limit_flags() {
        let wd = spaced_dir();
        let v = container_args(
            &run(Sandbox::Podman, &wd, &[], Limits::default(), None),
            "node",
            &["/work/block.js".to_string()],
        )
        .unwrap();
        for absent in ["--memory", "--memory-swap", "--ulimit", "--user"] {
            assert!(!v.iter().any(|a| a == absent), "{absent} in {v:?}");
        }
        for present in ["--network", "none", "--read-only", "--pids-limit", "--cpus", "--rm"] {
            assert!(v.iter().any(|a| a == present), "{present} missing from {v:?}");
        }
        assert_eq!(
            &v[v.len() - 3..],
            &[
                "python:3-slim".to_string(),
                "node".to_string(),
                "/work/block.js".to_string()
            ]
        );
    }

    #[test]
    fn arguments_with_shell_characters_stay_single_and_unquoted() {
        let wd = spaced_dir();
        let tricky = vec![
            "a b".to_string(),
            "it's \"q\"".to_string(),
            "$HOME `id`; rm -rf /".to_string(),
            "--network=host".to_string(),
        ];
        let v = container_args(
            &run(Sandbox::Docker, &wd, &[], Limits::default(), None),
            "python3",
            &tricky,
        )
        .unwrap();
        // the program's arguments come after the image and program, verbatim: none is read as an engine option
        let at = v.iter().position(|a| a == "python:3-slim").unwrap();
        assert_eq!(&v[at + 2..], &tricky[..]);
        assert_eq!(v.iter().filter(|a| a.as_str() == "--network").count(), 1);
        let b = bwrap_args(&[], &wd, &[], Path::new("/usr/bin/python3"), &tricky);
        let dd = b.iter().position(|a| a == "--").unwrap();
        assert_eq!(b[dd + 1], OsString::from("/usr/bin/python3"));
        assert_eq!(
            b[dd + 2..]
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            tricky
        );
    }

    #[test]
    fn a_colon_in_the_work_directory_is_refused() {
        let bad = if cfg!(windows) {
            PathBuf::from(r"C:\tmp\a:b\k")
        } else {
            PathBuf::from("/tmp/a:b/k")
        };
        let e = container_args(
            &run(Sandbox::Docker, &bad, &[], Limits::default(), None),
            "python3",
            &[],
        )
        .unwrap_err();
        assert!(e.contains("contains ':'"), "{e}");
        assert!(mount_source(Path::new("relative/dir")).is_err());
        if cfg!(windows) {
            assert!(
                mount_source(Path::new(r"D:\Temp\k")).is_ok(),
                "a drive letter is allowed"
            );
        }
    }

    #[test]
    fn compiled_languages_render_for_host_and_sandbox() {
        let java = find_runtime("java").unwrap();
        let (f, c, r) = plan(java);
        assert_eq!(f, "KillerMain.java");
        let c = c.unwrap();
        assert_eq!(c.prog, Prog::Javac);
        assert_eq!(
            c.args.iter().map(sandbox_arg).collect::<Vec<_>>(),
            ["-encoding", "UTF-8", "-d", "/work", "/work/KillerMain.java"]
        );
        assert_eq!(
            r.args.iter().map(sandbox_arg).collect::<Vec<_>>(),
            ["-Dfile.encoding=UTF-8", "-cp", "/work", "KillerMain"]
        );
        assert_eq!(container_compiler(java), "javac");
        let cpp = find_runtime("cpp").unwrap();
        let (f, c, r) = plan(cpp);
        assert_eq!(f, "block.cpp");
        assert_eq!(
            c.unwrap().args.iter().map(sandbox_arg).collect::<Vec<_>>(),
            ["/work/block.cpp", "-o", "/work/block_bin", "-std=c++17", "-Wall"]
        );
        assert_eq!(r.prog, Prog::Bin);
        assert_eq!(container_program(cpp), "g++");
        let wd = spaced_dir();
        assert_eq!(host_arg(&Arg::Bin, &wd), wd.join(host_binary_name()).into_os_string());
        assert_eq!(
            host_arg(&Arg::Work("block.c".into()), &wd),
            wd.join("block.c").into_os_string()
        );
        let rust = find_runtime("rust").unwrap();
        assert_eq!(
            plan(rust).1.unwrap().args.iter().map(sandbox_arg).collect::<Vec<_>>(),
            ["/work/block.rs", "-o", "/work/block_bin"]
        );
        let go = find_runtime("go").unwrap();
        assert_eq!(
            plan(go).2.args.iter().map(sandbox_arg).collect::<Vec<_>>(),
            ["run", "/work/block.go"]
        );
        assert_eq!(container_program(find_runtime("ps").unwrap()), "pwsh");
    }

    #[test]
    fn images_have_defaults_and_a_variable() {
        assert_eq!(default_image("python"), Some("python:3-slim"));
        assert_eq!(default_image("cpp"), Some("gcc:latest"));
        assert_eq!(default_image("zig"), None);
        assert_eq!(image_var("python"), "KILLER_POLYGLOT_IMAGE_PYTHON");
        assert_eq!(image_var("c++"), "KILLER_POLYGLOT_IMAGE_CPP");
    }

    #[test]
    fn args_file_path_is_translated_into_the_sandbox() {
        let wd = spaced_dir();
        let host = wd.join("killer_args.json").to_string_lossy().into_owned();
        assert_eq!(sandbox_value(&host, &wd), "/work/killer_args.json");
        assert_eq!(sandbox_value("{\"a\":1}", &wd), "{\"a\":1}");
    }

    #[test]
    fn bwrap_isolates_and_binds_only_what_it_needs() {
        let wd = spaced_dir();
        let layout = vec![
            HostDir::Dir(PathBuf::from("/usr")),
            HostDir::Link(PathBuf::from("usr/bin"), PathBuf::from("/bin")),
            HostDir::Dir(PathBuf::from("/opt/py 3")),
        ];
        let env = vec![("KILLER_ARGS_FILE".to_string(), "/work/killer_args.json".to_string())];
        let v: Vec<String> = bwrap_args(
            &layout,
            &wd,
            &env,
            Path::new("/opt/py 3/bin/python3"),
            &["/work/block.py".to_string()],
        )
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        let w = wd.to_string_lossy().into_owned();
        let expected: Vec<String> = [
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--ro-bind",
            "/opt/py 3",
            "/opt/py 3",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--bind",
            &w,
            "/work",
            "--chdir",
            "/work",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "TMP",
            "/tmp",
            "--setenv",
            "TEMP",
            "/tmp",
            "--setenv",
            "KILLER_ARGS_FILE",
            "/work/killer_args.json",
            "--unsetenv",
            "KILLER_CWD",
            "--",
            "/opt/py 3/bin/python3",
            "/work/block.py",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(v, expected);
        assert!(!v.iter().any(|a| a == "--share-net"), "no network");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn host_layout_adds_a_runtime_prefix_outside_the_system_dirs() {
        let l = host_layout(&[Path::new("/usr/bin/python3")]);
        assert!(l.iter().all(|d| match d {
            HostDir::Dir(p) => BWRAP_SYSTEM.iter().any(|s| p == Path::new(s)),
            HostDir::Link(_, at) => BWRAP_SYSTEM.iter().any(|s| at == Path::new(s)),
        }));
        let l = host_layout(&[Path::new("/opt/killer_no_such_runtime/bin/python3")]);
        assert!(l.contains(&HostDir::Dir(PathBuf::from("/opt/killer_no_such_runtime"))));
    }
}
