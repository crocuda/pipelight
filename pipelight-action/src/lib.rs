//! A GitHub Action written in Rust and compiled to WebAssembly with
//! [`oakcask/wasm-actions`](https://github.com/oakcask/wasm-actions).
//!
//! The action builds the pipelight CLI from source (or reuses a cached
//! binary) and runs a pipelight build/deploy command. It deliberately has
//! no dependency on `pipelight.dev/install.sh`; the CLI is always built
//! from a Git ref with Cargo.

use js_sys::{Array, Object, Reflect};
use wasm_actions::derive::{wasm_action, ActionInput, ActionOutput};
use wasm_actions::prelude::console::log;
use wasm_actions::prelude::derive::Action;
use wasm_actions::prelude::env;
use wasm_actions::prelude::Error;
use wasm_bindgen::prelude::{wasm_bindgen, JsValue};

#[wasm_action(
    name = "pipelight",
    description = "Build the pipelight CLI from source and run a pipelight command."
)]
struct PipelightAction;

impl Action<Input, Output> for PipelightAction {
    async fn main(input: Input) -> Result<Output, Error> {
        run(&input)
    }
}

#[derive(ActionOutput, serde::Serialize, serde::Deserialize)]
struct Output {
    #[output(
        name = "pipelight-path",
        description = "Path to the pipelight binary that was built or selected."
    )]
    pipelight_path: String,
    #[output(
        name = "exit-code",
        description = "Exit status of the pipelight command (0 on success)."
    )]
    exit_code: String,
    #[output(
        name = "manifest",
        description = "Absolute path of the manifest that was used."
    )]
    manifest: String,
    #[output(
        name = "artifact",
        description = "Artifact name that was passed to pipelight."
    )]
    artifact: String,
}

#[derive(ActionInput)]
struct Input {
    #[input(
        name = "manifest",
        default = "pipelight.yml",
        description = "Path to the pipelight manifest used by the build command."
    )]
    manifest: String,
    #[input(
        name = "artifact",
        default = "pipelight",
        description = "Artifact name passed to pipelight build/deploy."
    )]
    artifact: String,
    #[input(
        name = "command",
        default = "build",
        description = "Command to run: build, deploy, or any other pipelight subcommand."
    )]
    command: String,
    #[input(
        name = "channel",
        default = "stable",
        description = "Channel passed to pipelight deploy."
    )]
    channel: String,
    #[input(
        name = "ref",
        default = "master",
        description = "Git ref of the pipelight source to build when pipelight-path is empty."
    )]
    r#ref: String,
    #[input(
        name = "repo",
        default = "https://github.com/meta-introspector/pipelight.git",
        description = "Pipelight source repository (URL or local path)."
    )]
    repo: String,
    #[input(
        name = "pipelight-path",
        default = "",
        description = "Existing pipelight binary to run. When empty, the CLI is built from source."
    )]
    pipelight_path: String,
    #[input(
        name = "cache-dir",
        default = "~/.cache/pipelight-action",
        description = "Directory used to cache the pipelight source and binary."
    )]
    cache_dir: String,
    #[input(
        name = "extra-args",
        default = "",
        description = "Additional arguments appended to the pipelight command (shell-style quoting)."
    )]
    extra_args: String,
}

fn run(input: &Input) -> Result<Output, Error> {
    let workspace = env::var("GITHUB_WORKSPACE").unwrap_or_else(|| ".".to_string());
    let manifest = resolve_path(&input.manifest, &workspace)?;
    let binary = if input.pipelight_path.trim().is_empty() {
        build_pipelight(input)?
    } else {
        let path = resolve_path(&input.pipelight_path, &workspace)?;
        ensure_executable(&path)?;
        path
    };

    let args = build_args(input, &manifest);
    log!("running: {} {}", binary, args.join(" "));
    run_command(&binary, &args, Some(&workspace))?;

    Ok(Output {
        pipelight_path: binary,
        exit_code: "0".to_string(),
        manifest,
        artifact: input.artifact.clone(),
    })
}

fn build_args(input: &Input, manifest: &str) -> Vec<String> {
    let mut args = Vec::new();
    match input.command.as_str() {
        "build" => {
            args.push("build".to_string());
            args.push("--manifest".to_string());
            args.push(manifest.to_string());
            args.push("--artifact".to_string());
            args.push(input.artifact.clone());
        }
        "deploy" => {
            args.push("deploy".to_string());
            args.push("--artifact".to_string());
            args.push(input.artifact.clone());
            args.push("--channel".to_string());
            args.push(input.channel.clone());
        }
        _other => args.extend(split_args(&input.command)),
    }

    let extra = split_args(&input.extra_args);
    let mut combined: Vec<String> = args;
    combined.extend(extra);

    let subcommand = combined.first().map(String::as_str);
    if matches!(subcommand, Some("run") | Some("trigger")) {
        // `pipelight run` and `pipelight trigger` detach by default and exit
        // successfully, which would make a failing pipeline look green in CI.
        // Always attach (wait for the pipeline and propagate its status) and
        // pass the manifest explicitly unless the caller already did.
        let has_attach = combined.iter().any(|arg| arg == "--attach");
        let has_config = combined
            .iter()
            .any(|arg| arg == "--config" || arg.starts_with("--config="));
        if !has_attach {
            insert_before_raw_separator(&mut combined, &["--attach"]);
        }
        if !has_config {
            insert_before_raw_separator(&mut combined, &["--config", manifest]);
        }
    }

    combined
}

/// Insert values before a `--` separator (arguments after it belong to the
/// embedded runtime, not to pipelight). If there is no separator, append.
fn insert_before_raw_separator(args: &mut Vec<String>, values: &[&str]) {
    let at = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    for (offset, value) in values.iter().enumerate() {
        args.insert(at + offset, (*value).to_string());
    }
}

/// Split an input the way a POSIX shell would split simple arguments.
/// Quoted groups and backslash escapes are supported; variable expansion
/// and substitutions are intentionally not performed.
fn split_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some(quote_ch) => {
                if ch == '\\' && quote_ch == '"' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' || next == '\n' {
                            current.push(next);
                            chars.next();
                            continue;
                        }
                    }
                    current.push(ch);
                } else if ch == quote_ch {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '\\' => {
                    if let Some(&next) = chars.peek() {
                        current.push(next);
                        chars.next();
                    }
                }
                ch if ch.is_whitespace() => {
                    if !current.is_empty() {
                        args.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(ch),
            },
        }
    }

    if !current.is_empty() {
        args.push(current);
    }

    args
}

fn resolve_path(value: &str, workspace: &str) -> Result<String, Error> {
    let expanded = expand_tilde(value)?;
    let path = if std::path::Path::new(&expanded).is_absolute() {
        expanded
    } else {
        std::path::Path::new(workspace)
            .join(&expanded)
            .to_string_lossy()
            .to_string()
    };
    Ok(path)
}

fn expand_tilde(value: &str) -> Result<String, Error> {
    if value == "~" {
        return home_dir();
    }

    if let Some(rest) = value.strip_prefix("~/") {
        let home = home_dir()?;
        return Ok(format!("{home}/{rest}"));
    }

    Ok(value.to_string())
}

fn home_dir() -> Result<String, Error> {
    if let Some(home) = env::var("HOME") {
        if !home.is_empty() {
            return Ok(home);
        }
    }
    if let Some(temp) = env::var("RUNNER_TEMP") {
        if !temp.is_empty() {
            return Ok(format!("{temp}/.pipelight-action-home"));
        }
    }
    Err(Error::from(
        "cannot resolve '~': HOME and RUNNER_TEMP are unset",
    ))
}

fn ensure_executable(path: &str) -> Result<(), Error> {
    if !path_exists(path) {
        return Err(Error::from(format!("pipelight binary not found: {path}")));
    }
    // Be forgiving about binaries that lost their executable bit (for
    // example when they were restored from an archive or artifact).
    chmod(path, 0o755);
    Ok(())
}

fn build_pipelight(input: &Input) -> Result<String, Error> {
    let cache_dir = expand_tilde(&input.cache_dir)?;
    mkdir_p(&cache_dir, true);

    let host = host_target()?;
    let bin_dir = format!("{cache_dir}/bin");
    let binary = format!("{bin_dir}/{}", host.cache_name());
    let stamp = format!("{bin_dir}/pipelight-{}.stamp", host.key);
    let source = format!("{cache_dir}/src/pipelight");

    ensure_toolchain()?;

    // Fetch the requested ref before deciding whether the cached binary is
    // current. A shallow fetch is cheap and detects moved branches/tags.
    prepare_source(&input.repo, &input.r#ref, &source)?;
    let head = run_command(
        "git",
        &args(&["-C", source.as_str(), "rev-parse", "HEAD"]),
        None,
    )?;
    let toolchain = format!(
        "{}\n{}",
        run_command("rustc", &args(&["-Vv"]), None)?,
        run_command("cargo", &args(&["-V"]), None)?
    );
    let expected_stamp = format!(
        "repo={}\nref={}\nhead={}\ntoolchain={}\ntarget={}\n",
        input.repo,
        input.r#ref,
        head.trim(),
        toolchain.trim(),
        host.key
    );

    if path_exists(&binary)
        && path_exists(&stamp)
        && read_file(&stamp).trim() == expected_stamp.trim()
    {
        log!("using cached pipelight binary: {binary}");
        return Ok(binary);
    }

    log!(
        "building pipelight {} ({}) from {} at {head}",
        input.r#ref,
        host.key,
        input.repo
    );

    let mut cargo_args = vec!["build".to_string(), "--release".to_string()];
    if path_exists(&format!("{source}/Cargo.lock")) {
        // Reuse the committed lockfile when the project ships one.
        cargo_args.push("--locked".to_string());
    }
    cargo_args.push("--bin".to_string());
    cargo_args.push("pipelight".to_string());
    run_command("cargo", &cargo_args, Some(&source))?;

    let built = format!("{source}/target/release/{}", host.built_binary());
    if !path_exists(&built) {
        return Err(Error::from(format!(
            "pipelight build finished but {built} was not created",
        )));
    }

    mkdir_p(&bin_dir, true);
    copy_file(&built, &binary);
    chmod(&binary, 0o755);
    write_file(&stamp, &expected_stamp);

    Ok(binary)
}

#[derive(Debug)]
struct HostTarget {
    key: String,
    windows: bool,
}

impl HostTarget {
    fn cache_name(&self) -> String {
        format!(
            "pipelight-{}{}",
            self.key,
            if self.windows { ".exe" } else { "" }
        )
    }

    fn built_binary(&self) -> String {
        format!("pipelight{}", if self.windows { ".exe" } else { "" })
    }
}

fn host_target_from(platform: &str, arch: &str) -> HostTarget {
    let os = match platform {
        "linux" => "linux",
        "darwin" => "macos",
        "freebsd" => "freebsd",
        "win32" => "windows",
        other => other,
    };
    let arch = match arch {
        "x86_64" | "amd64" | "x64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        "arm" | "armv7l" | "armv6l" => "arm",
        "i386" | "i686" | "ia32" => "x86",
        "ppc64" | "ppc64le" => "ppc64",
        "s390x" => "s390x",
        other => other,
    };
    HostTarget {
        key: format!("{os}-{arch}"),
        windows: platform == "win32",
    }
}

fn host_target() -> Result<HostTarget, Error> {
    let platform = node_os_platform()
        .as_string()
        .ok_or_else(|| Error::from("node:os platform returned a non-string value"))?;
    let arch = node_os_arch()
        .as_string()
        .ok_or_else(|| Error::from("node:os arch returned a non-string value"))?;
    Ok(host_target_from(&platform, &arch))
}

fn ensure_toolchain() -> Result<(), Error> {
    for tool in ["cargo", "rustc", "git"] {
        if run_command(tool, &args(&["--version"]), None).is_err() {
            return Err(Error::from(format!(
                "{tool} was not found on PATH. Install Rust and Git, or pass the \
                 pipelight-path input to reuse an existing binary."
            )));
        }
    }
    Ok(())
}

fn prepare_source(repo: &str, reference: &str, source: &str) -> Result<(), Error> {
    if !path_exists(&format!("{source}/.git")) {
        if path_exists(source) {
            remove_dir_all(source)?;
        }
        run_command("git", &args(&["init", source]), None)?;
        run_command(
            "git",
            &args(&["-C", source, "remote", "add", "origin", repo]),
            None,
        )?;
    } else {
        run_command(
            "git",
            &args(&["-C", source, "remote", "set-url", "origin", repo]),
            None,
        )?;
    }

    match run_command(
        "git",
        &args(&["-C", source, "fetch", "--depth", "1", "origin", reference]),
        None,
    ) {
        Ok(_) => {
            run_command(
                "git",
                &args(&["-C", source, "checkout", "--force", "FETCH_HEAD"]),
                None,
            )?;
        }
        Err(_) => {
            // Some transports (notably a local path) do not allow fetching
            // an arbitrary commit with --depth. Fall back to a normal fetch
            // and check out the requested ref directly.
            run_command("git", &args(&["-C", source, "fetch", "origin"]), None)?;
            run_command(
                "git",
                &args(&["-C", source, "checkout", "--force", reference]),
                None,
            )?;
        }
    }
    Ok(())
}

fn remove_dir_all(path: &str) -> Result<(), Error> {
    let options = Object::new();
    set(&options, "recursive", JsValue::from(true));
    set(&options, "force", JsValue::from(true));
    __fs_rm(path, options.into());
    Ok(())
}

fn run_command(command: &str, args: &[String], cwd: Option<&str>) -> Result<String, Error> {
    let options = command_options(cwd);
    let result = __node_spawn_sync(command, args_array(args), options);

    let status = Reflect::get(&result, &JsValue::from_str("status"))
        .ok()
        .and_then(|value| value.as_f64())
        .map(|value| value as i32)
        .unwrap_or(-1);
    let stdout = result_string(&result, "stdout");
    let stderr = result_string(&result, "stderr");
    let launch_error = result_string(&result, "error");

    if status != 0 {
        let mut message = format!("command failed: {command}");
        if !args.is_empty() {
            message.push(' ');
            message.push_str(&args.join(" "));
        }
        message.push_str(&format!(" (exit status {status})"));
        if !stderr.trim().is_empty() {
            message.push_str("\n");
            message.push_str(stderr.trim_end());
        } else if !stdout.trim().is_empty() {
            message.push_str("\n");
            message.push_str(stdout.trim_end());
        }
        if !launch_error.is_empty() {
            message.push_str(&format!("\n{launch_error}"));
        }
        return Err(Error::from(message));
    }

    if !stdout.is_empty() {
        log!("{stdout}");
    }
    if !stderr.is_empty() {
        log!("{stderr}");
    }

    Ok(stdout)
}

fn command_options(cwd: Option<&str>) -> JsValue {
    let options = Object::new();
    set(&options, "encoding", JsValue::from_str("utf8"));
    set(&options, "maxBuffer", JsValue::from(64 * 1024 * 1024));
    set(&options, "stdio", JsValue::from_str("pipe"));
    if let Some(cwd) = cwd {
        set(&options, "cwd", JsValue::from_str(cwd));
    }
    options.into()
}

fn set(object: &JsValue, key: &str, value: JsValue) {
    let _ = Reflect::set(object, &JsValue::from_str(key), &value);
}

fn args_array(args: &[String]) -> JsValue {
    let array = Array::new();
    for arg in args {
        array.push(&JsValue::from_str(arg));
    }
    array.into()
}

fn result_string(result: &JsValue, key: &str) -> String {
    Reflect::get(result, &JsValue::from_str(key))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|value| (*value).to_string()).collect()
}

fn path_exists(path: &str) -> bool {
    __fs_exists(path)
}

fn read_file(path: &str) -> String {
    __fs_read(path, "utf8").as_string().unwrap_or_default()
}

fn write_file(path: &str, contents: &str) {
    __fs_write(path, contents)
}

fn chmod(path: &str, mode: u32) {
    __fs_chmod(path, mode)
}

fn copy_file(from: &str, to: &str) {
    __fs_copy(from, to)
}

fn mkdir_p(path: &str, recursive: bool) {
    let options = Object::new();
    set(&options, "recursive", JsValue::from(recursive));
    __fs_mkdir(path, options.into())
}

// Node built-ins used by the action. Keeping these in one small block makes
// the WASM-specific parts obvious and easy to replace with a native runner.
#[wasm_bindgen(module = "node:os")]
extern "C" {
    #[wasm_bindgen(js_name = "platform")]
    fn node_os_platform() -> JsValue;

    #[wasm_bindgen(js_name = "arch")]
    fn node_os_arch() -> JsValue;
}

#[wasm_bindgen(module = "node:child_process")]
extern "C" {
    #[wasm_bindgen(js_name = "spawnSync")]
    fn __node_spawn_sync(command: &str, args: JsValue, options: JsValue) -> JsValue;
}

#[wasm_bindgen(module = "node:fs")]
extern "C" {
    #[wasm_bindgen(js_name = "existsSync")]
    fn __fs_exists(path: &str) -> bool;

    #[wasm_bindgen(js_name = "readFileSync")]
    fn __fs_read(path: &str, encoding: &str) -> JsValue;

    #[wasm_bindgen(js_name = "writeFileSync")]
    fn __fs_write(path: &str, contents: &str);

    #[wasm_bindgen(js_name = "mkdirSync")]
    fn __fs_mkdir(path: &str, options: JsValue);

    #[wasm_bindgen(js_name = "rmSync")]
    fn __fs_rm(path: &str, options: JsValue);

    #[wasm_bindgen(js_name = "chmodSync")]
    fn __fs_chmod(path: &str, mode: u32);

    #[wasm_bindgen(js_name = "copyFileSync")]
    fn __fs_copy(from: &str, to: &str);
}

#[cfg(test)]
mod tests {
    use super::{build_args, host_target_from};

    fn input(command: &str, extra: &str) -> super::Input {
        super::Input {
            manifest: "/ws/pipelight.yml".to_string(),
            artifact: "pipelight".to_string(),
            command: command.to_string(),
            channel: "stable".to_string(),
            r#ref: "master".to_string(),
            repo: "https://github.com/meta-introspector/pipelight.git".to_string(),
            pipelight_path: String::new(),
            cache_dir: "~/.cache/pipelight-action".to_string(),
            extra_args: extra.to_string(),
        }
    }

    #[test]
    fn run_is_attached_and_gets_the_manifest() {
        assert_eq!(
            build_args(&input("run simple_example", ""), "/ws/pipelight.yml"),
            vec![
                "run",
                "simple_example",
                "--attach",
                "--config",
                "/ws/pipelight.yml"
            ]
        );
    }

    #[test]
    fn run_does_not_duplicate_attach_or_config() {
        assert_eq!(
            build_args(
                &input("run fail --attach", "--config /other.yml"),
                "/ws/pipelight.yml"
            ),
            vec!["run", "fail", "--attach", "--config", "/other.yml"]
        );
    }

    #[test]
    fn run_options_precede_the_raw_separator() {
        assert_eq!(
            build_args(&input("run fail -- --flag", ""), "/ws/pipelight.yml"),
            vec![
                "run",
                "fail",
                "--attach",
                "--config",
                "/ws/pipelight.yml",
                "--",
                "--flag"
            ]
        );
    }

    #[test]
    fn quoted_pipeline_names_survive() {
        assert_eq!(
            build_args(&input("run 'my pipeline'", ""), "/ws/pipelight.yml"),
            vec![
                "run",
                "my pipeline",
                "--attach",
                "--config",
                "/ws/pipelight.yml"
            ]
        );
    }

    #[test]
    fn build_and_deploy_are_untouched() {
        assert_eq!(
            build_args(&input("build", ""), "/ws/pipelight.yml"),
            vec![
                "build",
                "--manifest",
                "/ws/pipelight.yml",
                "--artifact",
                "pipelight"
            ]
        );
        assert_eq!(
            build_args(&input("deploy", ""), "/ws/pipelight.yml"),
            vec!["deploy", "--artifact", "pipelight", "--channel", "stable"]
        );
    }

    #[test]
    fn maps_common_host_architectures() {
        assert_eq!(host_target_from("linux", "x64").key, "linux-x86_64");
        assert_eq!(host_target_from("linux", "x86_64").key, "linux-x86_64");
        assert_eq!(host_target_from("linux", "arm64").key, "linux-aarch64");
        assert_eq!(host_target_from("darwin", "arm64").key, "macos-aarch64");
        assert_eq!(host_target_from("darwin", "x64").key, "macos-x86_64");
        assert_eq!(host_target_from("freebsd", "amd64").key, "freebsd-x86_64");
        assert_eq!(host_target_from("linux", "arm").key, "linux-arm");
        assert_eq!(host_target_from("linux", "i686").key, "linux-x86");
    }

    #[test]
    fn windows_targets_use_exe() {
        let target = host_target_from("win32", "x64");
        assert_eq!(target.key, "windows-x86_64");
        assert!(target.windows);
        assert_eq!(target.cache_name(), "pipelight-windows-x86_64.exe");
        assert_eq!(target.built_binary(), "pipelight.exe");
    }

    #[test]
    fn other_targets_have_no_exe() {
        let target = host_target_from("linux", "arm64");
        assert!(!target.windows);
        assert_eq!(target.cache_name(), "pipelight-linux-aarch64");
        assert_eq!(target.built_binary(), "pipelight");
    }
}
