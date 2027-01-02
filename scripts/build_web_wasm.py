"""Build both web modules with source path remapping. No promotion unless requested."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from contextlib import ExitStack

ROOT = Path(__file__).resolve().parents[1]
TARGET = "wasm32-unknown-unknown"


def stage_sources(root, destination, name):
    """Keep local dependency paths relative to Cargo's root, independent of checkout location."""
    app = root / "apps" / ("web-" + name)
    manifest = (app / "Cargo.toml").read_text(encoding="utf-8")
    manifest = manifest.replace("../../crates/", "crates/").replace(
        "[workspace]", '[workspace]\nexclude = ["crates"]')
    (destination / "Cargo.toml").write_text(manifest, encoding="utf-8", newline="\n")
    shutil.copyfile(app / "Cargo.lock", destination / "Cargo.lock")
    inherited = (root / "Cargo.toml").read_text(encoding="utf-8")
    inherited = inherited[inherited.index("[workspace.package]"):inherited.index("[profile.release]")]
    crates = destination / "crates"
    crates.mkdir()
    (crates / "Cargo.toml").write_text(
        '[workspace]\nresolver = "2"\nmembers = ["upow-*"]\n' + inherited,
        encoding="utf-8", newline="\n")
    sources = [(app, destination)]
    for dep in ["primitives", "crypto", "pow"] + (["consensus", "wallet"] if name == "wallet" else []):
        target = crates / ("upow-" + dep)
        target.mkdir()
        source = root / "crates" / target.name
        shutil.copyfile(source / "Cargo.toml", target / "Cargo.toml")
        sources.append((source, target))
    for src, dest in sources:
        for path in (src / "src").rglob("*.rs"):
            out = dest / path.relative_to(src)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(path.read_text(encoding="utf-8"), encoding="utf-8", newline="\n")


def main():
    parser = argparse.ArgumentParser()
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--install", action="store_true", help="replace checked-in modules after tests")
    action.add_argument("--require-match", action="store_true", help="fail on a mismatched release asset")
    action.add_argument("--check-rebuild", action="store_true",
                        help="in a clean target compare with a prior build on this toolchain")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--fresh", action="store_true", help="build in new disposable targets")
    args = parser.parse_args()
    env = os.environ.copy()
    home = Path.home()
    cargo = Path(env.get("CARGO_HOME", home / ".cargo"))
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    env["CARGO_INCREMENTAL"] = "0"
    with ExitStack() as stack:
        fresh = {}
        for name, dest in [("wallet", "keys.wasm"), ("miner", "miner.wasm")]:
            app = ROOT / "apps" / ("web-" + name)
            stage = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="upow-wasm-")))
            stage_sources(ROOT, stage, name)
            output = stage / "target" if (args.fresh or args.check_rebuild) else app / "target"
            paths = [(stage, "/src"), (cargo, "/cargo"), (sysroot, "/rust"), (home, "/home/build")]
            # Encoding preserves Windows path spaces. Compilation never changes either lock.
            env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
                "-Clink-arg=--threads=1", "-Ccodegen-units=1",
                *(f"--remap-path-prefix={p}={label}" for p, label in reversed(paths))
            ])
            cmd = ["cargo", "build", "--release", "--locked", "--target", TARGET,
                   "--target-dir", output, "--manifest-path", stage / "Cargo.toml"]
            if args.offline:
                cmd.append("--offline")
            subprocess.run(cmd, cwd=stage, env=env, check=True)
            path = output / TARGET / "release" / f"upow_web_{name}.wasm"
            data = path.read_bytes()
            for source in [ROOT, *[p for p, _ in paths]]:
                if len(str(source)) > 3 and str(source).encode().lower() in data.lower():
                    raise SystemExit(f"unmapped local build path in {dest}")
            if args.check_rebuild:
                previous = app / "target" / path.relative_to(output)
                if not previous.is_file() or previous.read_bytes() != data:
                    raise SystemExit(f"independent build does not match {dest}")
            fresh[name] = path, app / dest
            print(dest, len(data), hashlib.sha256(data).hexdigest())
        subprocess.run(["node", "scripts/verify_wasm_outputs.mjs",
                        "--wallet-wasm", fresh["wallet"][0], "--miner-wasm", fresh["miner"][0],
                        *(["--require-match"] if args.require_match else [])],
                       cwd=ROOT, check=True)
        if args.install:
            for source, dest in fresh.values():
                shutil.copyfile(source, dest)


if __name__ == "__main__":
    main()
