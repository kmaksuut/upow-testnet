"""Build both web modules with source path remapping. No promotion unless requested."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
TARGET = "wasm32-unknown-unknown"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--install", action="store_true", help="replace checked-in modules after tests")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--fresh", action="store_true", help="build in new disposable targets")
    args = parser.parse_args()
    env = os.environ.copy()
    home = Path.home()
    cargo = Path(env.get("CARGO_HOME", home / ".cargo"))
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    paths = [(ROOT, "/src"), (cargo, "/cargo"), (sysroot, "/rust"), (home, "/home/build")]
    # Encoding preserves Windows path spaces. Set an explicit release compilation policy.
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
        "-Clink-arg=--threads=1", "-Ccodegen-units=1",
        *(f"--remap-path-prefix={p}={name}" for p, name in reversed(paths))
    ])
    env["CARGO_INCREMENTAL"] = "0"
    targets = []
    fresh = {}
    for name, dest in [("wallet", "keys.wasm"), ("miner", "miner.wasm")]:
        app = ROOT / "apps" / ("web-" + name)
        output = app / "target"
        if args.fresh:
            import tempfile
            scratch = tempfile.TemporaryDirectory(prefix="wasm-")
            output = Path(scratch.name)
            targets.append(scratch)
        cmd = ["cargo", "build", "--jobs", "1", "--release", "--locked", "--target", TARGET,
               "--target-dir", output, "--manifest-path", app / "Cargo.toml"]
        if args.offline:
            cmd.append("--offline")
        subprocess.run(cmd, cwd=ROOT, env=env, check=True)
        path = output / TARGET / "release" / f"upow_web_{name}.wasm"
        data = path.read_bytes()
        for source, _ in paths:
            if len(str(source)) > 3 and str(source).encode().lower() in data.lower():
                raise SystemExit(f"unmapped local build path in {dest}")
        fresh[name] = path, app / dest
        print(dest, len(data), hashlib.sha256(data).hexdigest())
    subprocess.run(["node", "scripts/verify_wasm_outputs.mjs",
                    "--wallet-wasm", fresh["wallet"][0], "--miner-wasm", fresh["miner"][0]],
                   cwd=ROOT, check=True)
    if args.install:
        for source, dest in fresh.values():
            shutil.copyfile(source, dest)
    for target in targets:
        target.cleanup()


if __name__ == "__main__":
    main()
