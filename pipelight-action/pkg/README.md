# pipelight action

A GitHub Action written in Rust and compiled to WebAssembly with
[oakcask/wasm-actions](https://github.com/oakcask/wasm-actions).

The crate is standalone (it has its own workspace) and can be moved to
`meta-introspector/wasm-actions` without changes.

It builds and runs for the host architecture: Linux x86_64/aarch64,
macOS arm64/x86_64, FreeBSD and Windows x86_64 (Windows binaries use the
`.exe` suffix). The build workflow publishes native pipelight binaries per
target and runs the action on each of them.

The action selects or builds the pipelight CLI and runs a pipelight command.
It never downloads an installer script: when `pipelight-path` is empty it clones
the pipelight source with Git, builds the `pipelight` binary with Cargo, caches
it under `cache-dir`, and runs the command with the resulting binary.

## Usage

Install and build the CLI with the composite action, then run any pipelight
command (the binary is placed on `PATH`):

```yaml
- uses: ./.github/actions/setup-pipelight
  with:
    ref: master
- run: pipelight build --manifest pipelight.yml --artifact my-artifact
```

The composite action only builds the CLI and exposes it on `PATH`; the command
you run afterward can be any pipelight subcommand. `build`/`deploy` are
available in newer CLIs, while older versions use commands such as `run`.

Or use the Rust action directly with its generated metadata
(`pipelight-action/action.yaml`):

```yaml
- uses: ./pipelight-action
  with:
    command: build
    manifest: pipelight.yml
    artifact: my-artifact
```

Or call the built package directly:

```yaml
- run: node pipelight-action/index.cjs
  env:
    INPUT_COMMAND: build
    INPUT_MANIFEST: pipelight.yml
    INPUT_ARTIFACT: my-artifact
```

Inputs:

| input | default | description |
| --- | --- | --- |
| `manifest` | `pipelight.yml` | Manifest used by `build`. |
| `artifact` | `pipelight` | Artifact name passed to `build`/`deploy`. |
| `command` | `build` | Command to run (`build`, `deploy`, or any pipelight subcommand). |
| `channel` | `stable` | Channel passed to `deploy`. |
| `ref` | `master` | Git ref of the pipelight source to build. |
| `repo` | `https://github.com/meta-introspector/pipelight.git` | Pipelight source (URL or local path). |
| `pipelight-path` | empty | Existing binary to run. When empty, build from source. |
| `cache-dir` | `~/.cache/pipelight-action` | Source/binary cache. |
| `extra-args` | empty | Extra arguments (shell-style quoting). |

Outputs: `pipelight-path`, `exit-code`, `manifest`, `artifact`.

The action builds for the host architecture (via `node:os`) and caches the
binary in `<cache-dir>/bin/pipelight-<os>-<arch>`, keyed by repository, ref,
commit and toolchain. A failed pipelight command propagates its exit status and
stderr, and the action exits non-zero.

## Building the WASM action

```sh
cd pipelight-action
cargo build
wasm-pack build --target nodejs --release --no-opt
```

This regenerates `action.yaml` and `index.cjs` (through `build.rs`) and writes
the Node npm package to `pipelight-action/pkg`. The generated files are checked
in so the action can be used without a build step; CI rebuilds them and
publishes the result as an artifact.

The action uses Node built-ins (`node:child_process`, `node:fs`, `node:os`)
through wasm-bindgen, so it targets `node24` (see `action.yaml`).
